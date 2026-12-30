//! Геометрия статических коллайдеров по плиткам: в памяти лежат ссылки на блоки исходных данных, а
//! не их треугольники.

use engine_nav::{BakeError, NavConfig, TILE_CELLS, TileBlock, TryTileSource, triangle_tiles};
use engine_physics::{
    ExactPose, Hull, ModelMesh, PhysicsSceneError, object_world_transform, primitive_collider_shape,
};
use engine_scene::{ColliderShape, SceneNavigation, WorldObject};
use engine_terrain::{CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, TerrainChunk};
use glam::{DVec2, DVec3, Mat3, Quat, Vec3};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::{
    ModelGeometry, NavInputs, NavSceneError, TerrainReadError, TerrainSource, collider_error,
    find_model, find_terrain, invalid_model, shapes, sources,
};

/// Наибольшее число пар «плитка — блок».
const MAX_BLOCKS: usize = 8 * 1024 * 1024;
/// Треугольников сетки в блоке.
const MESH_BLOCK: usize = 64;
/// Сторона блока тирейна в клетках.
const TERRAIN_BLOCK: usize = 32;

/// All workers of one bake share this budget. Only 257² offsets and the
/// base survive a read. A pin is released before visiting the next chunk.
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const OFFSET_BYTES: usize = CHUNK_VERTICES * CHUNK_VERTICES * size_of::<u16>();

struct Heights {
    base: i32,
    offsets: Box<[u16]>,
}

struct HeightCache<'a> {
    source: &'a dyn TerrainSource,
    entries: Mutex<VecDeque<(&'a str, ChunkCoord, Arc<Heights>)>>,
}

impl<'a> HeightCache<'a> {
    fn read(
        &self,
        path: &'a str,
        coord: ChunkCoord,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Arc<Heights>, NavSceneError> {
        // Serialize misses to avoid keeping a full decoded chunk per worker
        // or reading the same chunk twice at a tile boundary.
        let mut entries = self.entries.lock().unwrap();
        if cancelled() {
            return Err(BakeError::Cancelled.into());
        }
        if let Some(i) = entries
            .iter()
            .position(|(p, c, _)| *p == path && *c == coord)
        {
            let entry = entries.remove(i).unwrap();
            let heights = Arc::clone(&entry.2);
            entries.push_back(entry);
            return Ok(heights);
        }
        if entries.len() == CACHE_BYTES / OFFSET_BYTES {
            let index = entries
                .iter()
                .position(|(_, _, data)| Arc::strong_count(data) == 1)
                .expect("the height cache holds more chunks than there are workers");
            entries.remove(index);
        }
        let fail = |error| NavSceneError::Terrain {
            path: path.to_owned(),
            coord,
            error,
        };
        let chunk = self.source.read(path, coord).map_err(fail)?;
        if chunk.coord() != coord {
            return Err(fail(TerrainReadError::Input(format!(
                "unexpected chunk {:?}",
                chunk.coord()
            ))));
        }
        let heights = Arc::new(Heights {
            base: chunk.base(),
            offsets: chunk.height_offsets().into(),
        });
        entries.push_back((path, coord, Arc::clone(&heights)));
        Ok(heights)
    }
}

enum Samples<'a> {
    Resident(&'a TerrainChunk),
    Projected(&'a str, ChunkCoord),
}

enum Item<'a> {
    Chunk {
        samples: Samples<'a>,
        origin: DVec3,
        cell: f64,
        height_step: f64,
    },
    Mesh {
        mesh: &'a ModelMesh,
        place: Placement,
        scale: Vec3,
    },
    Solid(Vec<[DVec3; 3]>),
}

impl Item<'_> {
    fn blocks(&self) -> usize {
        match self {
            Self::Mesh { mesh, .. } => (mesh.indices.len() / 3).div_ceil(MESH_BLOCK),
            Self::Chunk { .. } | Self::Solid(_) => 1,
        }
    }

    /// The whole chunk rectangle can be indexed without touching its heights.
    fn outline(&self, block: usize, visit: &mut dyn FnMut([DVec3; 3])) {
        match self {
            Self::Chunk { origin, cell, .. } => {
                let size = CHUNK_CELLS as f64 * cell;
                let corner = |x: usize, z: usize| {
                    *origin + DVec3::new(x as f64 * size, 0.0, z as f64 * size)
                };
                visit([corner(0, 0), corner(1, 1), corner(1, 0)]);
                visit([corner(0, 0), corner(0, 1), corner(1, 1)]);
            }
            Self::Mesh { mesh, place, scale } => {
                let (indices, _) = mesh.indices.as_chunks::<3>();
                let start = block * MESH_BLOCK;
                for triangle in &indices[start..indices.len().min(start + MESH_BLOCK)] {
                    visit(
                        triangle.map(|index| place.point(mesh.positions[index as usize] * *scale)),
                    );
                }
            }
            Self::Solid(triangles) => triangles.iter().copied().for_each(visit),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Block {
    tile: [i64; 2],
    item: u32,
    block: u32,
}

/// Геометрия сцены, разложенная по занятым плиткам.
pub(crate) struct SceneGeometry<'a> {
    items: Vec<Item<'a>>,
    cache: Option<HeightCache<'a>>,
    /// По возрастанию плитки.
    blocks: Vec<Block>,
    tile_size: f64,
}

impl<'a> SceneGeometry<'a> {
    pub fn collect(
        inputs: NavInputs<'a>,
        source: Option<&'a dyn TerrainSource>,
        settings: SceneNavigation,
        config: NavConfig,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, NavSceneError> {
        let models = crate::model_index(inputs.models);
        let mut geometry = Self {
            items: Vec::new(),
            cache: source.map(|source| HeightCache {
                source,
                entries: Mutex::default(),
            }),
            blocks: Vec::new(),
            tile_size: TILE_CELLS as f64 * f64::from(config.cell_size),
        };
        let mut objects = sources(inputs.world, settings).peekable();
        while let Some(object) = objects.next() {
            let first = geometry.items.len();
            add_object(inputs, source, &models, object, &mut geometry.items)?;
            if first == 0 && objects.peek().is_none() {
                geometry.check_single_plane(config, cancelled)?;
            }
            for item in first..geometry.items.len() {
                if cancelled() {
                    return Err(NavSceneError::Bake(BakeError::Cancelled));
                }
                geometry
                    .index_item(item, config)
                    .map_err(NavSceneError::Bake)?;
            }
        }
        geometry.blocks.sort_unstable();
        Ok(geometry)
    }

    /// A bounding box is not evidence of a solid surface. Prove uniqueness,
    /// coverage and a common height before rejecting a large flat input.
    fn check_single_plane(
        &self,
        config: NavConfig,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), NavSceneError> {
        let Some(Item::Chunk { cell, .. }) = self.items.first() else {
            return Ok(());
        };
        let mut lo = [i32::MAX; 2];
        let mut hi = [i32::MIN; 2];
        let mut previous = None;
        for item in &self.items {
            let Item::Chunk { samples, .. } = item else {
                return Ok(());
            };
            let c = match samples {
                Samples::Resident(t) => t.coord(),
                Samples::Projected(_, c) => *c,
            };
            if previous == Some(c) {
                return Ok(());
            }
            previous = Some(c); // add_object sorts the chunk list
            for (axis, n) in [c.x, c.z].into_iter().enumerate() {
                lo[axis] = lo[axis].min(n);
                hi[axis] = hi[axis].max(n);
            }
        }
        let size = [0, 1].map(|i| u64::from(hi[i].abs_diff(lo[i])) + 1);
        if size[0].checked_mul(size[1]) != Some(self.items.len() as u64) {
            return Ok(());
        }
        let extent = size.map(|n| n as f64 * CHUNK_CELLS as f64 * cell);
        let Err(BakeError::IndexTooLarge) = engine_nav::check_flat_tile_index(config, extent)
        else {
            return Ok(());
        };
        let mut plane = None;
        for item in &self.items {
            if cancelled() {
                return Err(BakeError::Cancelled.into());
            }
            let Item::Chunk { samples, .. } = item else {
                unreachable!()
            };
            let pin;
            let (base, offsets) = match samples {
                Samples::Resident(t) => (t.base(), t.height_offsets()),
                Samples::Projected(path, c) => {
                    pin = self.cache.as_ref().unwrap().read(path, *c, cancelled)?;
                    (pin.base, pin.offsets.as_ref())
                }
            };
            let height = i64::from(base) + i64::from(offsets[0]);
            if plane.is_some_and(|h| h != height) || offsets.iter().any(|&v| v != offsets[0]) {
                return Ok(());
            }
            plane = Some(height);
        }
        Err(BakeError::IndexTooLarge.into())
    }

    /// Записывает плитки, которых касается каждый блок геометрии.
    fn index_item(&mut self, item: usize, config: NavConfig) -> Result<(), BakeError> {
        for block in 0..self.items[item].blocks() {
            let limit = MAX_BLOCKS - self.blocks.len();
            let mut tiles: Vec<[i64; 2]> = Vec::new();
            let mut result = Ok(());
            self.items[item].outline(block, &mut |triangle| {
                if result.is_err() {
                    return;
                }
                match triangle_tiles(&triangle, config, limit) {
                    Ok(touched) => {
                        for tile in touched {
                            // Соседние треугольники чаще всего лежат в той же плитке.
                            if tiles.last() != Some(&tile) {
                                tiles.push(tile);
                            }
                        }
                        if tiles.len() > MAX_BLOCKS {
                            result = Err(BakeError::IndexTooLarge);
                        }
                    }
                    Err(error) => result = Err(error),
                }
            });
            result?;
            tiles.sort_unstable();
            tiles.dedup();
            if tiles.len() > limit {
                return Err(BakeError::IndexTooLarge);
            }
            self.blocks.extend(tiles.into_iter().map(|tile| Block {
                tile,
                item: item as u32,
                block: block as u32,
            }));
        }
        Ok(())
    }
}

impl TryTileSource for SceneGeometry<'_> {
    type Error = NavSceneError;

    fn tiles(&self) -> Result<Vec<[i64; 2]>, NavSceneError> {
        Ok(self
            .blocks
            .chunk_by(|a, b| a.tile == b.tile)
            .map(|blocks| blocks[0].tile)
            .collect())
    }

    fn visit(
        &self,
        min: DVec2,
        max: DVec2,
        cancelled: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(TileBlock<'_>) -> Result<(), BakeError>,
    ) -> Result<(), NavSceneError> {
        let range = |min: f64, max: f64| {
            (min / self.tile_size).floor() as i64..=(max / self.tile_size).floor() as i64
        };
        // Merge the sorted slices for the tile and its margin in item/block
        // order. A block intersecting several slices is emitted only once.
        let mut slices = Vec::new();
        for x in range(min.x, max.x) {
            for z in range(min.y, max.y) {
                let start = self.blocks.partition_point(|block| block.tile < [x, z]);
                let end = self.blocks.partition_point(|block| block.tile <= [x, z]);
                if start != end {
                    slices.push(&self.blocks[start..end]);
                }
            }
        }
        let mut near = Vec::new();
        let intersects = |triangle: &[DVec3; 3]| {
            let low = triangle[0].min(triangle[1]).min(triangle[2]);
            let high = triangle[0].max(triangle[1]).max(triangle[2]);
            !(low.x > max.x || high.x < min.x || low.z > max.y || high.z < min.y)
        };
        for solids in [false, true] {
            let mut pending = slices.clone();
            let key = |b: &Block| (b.item, b.block);
            while let Some((item, block)) = pending.iter().filter_map(|s| s.first().map(key)).min()
            {
                if cancelled() {
                    return Err(BakeError::Cancelled.into());
                }
                for slice in &mut pending {
                    if slice.first().map(key) == Some((item, block)) {
                        *slice = &slice[1..];
                    }
                }
                let item = &self.items[item as usize];
                if matches!(item, Item::Solid(_)) != solids {
                    continue;
                }
                let Item::Chunk {
                    samples,
                    origin,
                    cell,
                    height_step,
                } = item
                else {
                    near.clear();
                    item.outline(block as usize, &mut |triangle| {
                        if intersects(&triangle) {
                            near.push(triangle);
                        }
                    });
                    emit(if solids {
                        TileBlock::Solid(&near)
                    } else {
                        TileBlock::Surfaces(&near)
                    })?;
                    continue;
                };
                let size = CHUNK_CELLS as f64 * cell;
                if origin.x > max.x
                    || origin.x + size < min.x
                    || origin.z > max.y
                    || origin.z + size < min.y
                {
                    continue;
                }
                let pin;
                let (base, offsets) = match samples {
                    Samples::Resident(chunk) => (chunk.base(), chunk.height_offsets()),
                    Samples::Projected(path, coord) => {
                        pin = self.cache.as_ref().unwrap().read(path, *coord, cancelled)?;
                        (pin.base, &*pin.offsets)
                    }
                };
                let vertex = |x: usize, z: usize| {
                    let height = i64::from(base) + i64::from(offsets[z * CHUNK_VERTICES + x]);
                    *origin
                        + DVec3::new(
                            x as f64 * cell,
                            height as f64 * height_step,
                            z as f64 * cell,
                        )
                };
                let cells = |block: usize, origin: f64, min: f64, max: f64| {
                    let first = block * TERRAIN_BLOCK;
                    let last = (first + TERRAIN_BLOCK) as f64;
                    let low = ((min - origin) / cell - 1.0).clamp(first as f64, last);
                    let high = ((max - origin) / cell + 2.0).clamp(first as f64, last);
                    low as usize..high as usize
                };
                let blocks = CHUNK_CELLS / TERRAIN_BLOCK;
                for block in 0..blocks * blocks {
                    if cancelled() {
                        return Err(BakeError::Cancelled.into());
                    }
                    near.clear();
                    for z in cells(block / blocks, origin.z, min.y, max.y) {
                        for x in cells(block % blocks, origin.x, min.x, max.x) {
                            let corner = vertex(x, z);
                            let opposite = vertex(x + 1, z + 1);
                            if intersects(&[corner, corner, opposite]) {
                                near.push([corner, opposite, vertex(x + 1, z)]);
                                near.push([corner, vertex(x, z + 1), opposite]);
                            }
                        }
                    }
                    if !near.is_empty() {
                        emit(TileBlock::Surfaces(&near))?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn add_object<'a>(
    inputs: NavInputs<'a>,
    source: Option<&'a dyn TerrainSource>,
    models: &HashMap<&str, &'a ModelGeometry>,
    object: &'a WorldObject,
    items: &mut Vec<Item<'a>>,
) -> Result<(), NavSceneError> {
    let fail = |error: PhysicsSceneError| collider_error(object, error);
    let transform = object_world_transform(inputs.world, object.handle).map_err(fail)?;
    if let Some(component) = &object.terrain {
        let path = component.terrain.as_str();
        let position = transform.pose.position.to_meters();
        let resident = if source.is_none() {
            Some(find_terrain(inputs, object, path)?)
        } else {
            None
        };
        let desc = match source {
            Some(source) => source
                .description(path)
                .ok_or_else(|| fail(PhysicsSceneError::MissingTerrain(path.to_owned())))?,
            None => resident.unwrap().desc(),
        };
        let size = CHUNK_CELLS as f64 * desc.cell_size;
        let mut coords = desc.chunks.clone();
        coords.sort_unstable();
        for coord in coords {
            let samples = if let Some(terrain) = resident {
                Samples::Resident(
                    terrain
                        .chunk(coord)
                        .expect("a terrain owns its declared chunks"),
                )
            } else {
                Samples::Projected(path, coord)
            };
            items.push(Item::Chunk {
                samples,
                origin: position
                    + DVec3::new(f64::from(coord.x) * size, 0.0, f64::from(coord.z) * size),
                cell: desc.cell_size,
                height_step: desc.height_step,
            });
        }
        return Ok(());
    }
    let Some(collider) = &object.collider else {
        return Ok(());
    };
    let scale = transform.scale;
    let place = Placement::new(transform.pose, Vec3::from_array(collider.offset) * scale);
    match collider.shape {
        ColliderShape::Box | ColliderShape::Sphere | ColliderShape::Capsule => {
            let shape = primitive_collider_shape(collider.clone(), scale)
                .map_err(|error| fail(error.into()))?;
            items.push(Item::Solid(place.all(shapes::primitive(&shape))));
        }
        ColliderShape::ConvexMesh => {
            let model = find_model(models, object)?;
            let points = model
                .meshes
                .iter()
                .flat_map(|mesh| mesh.positions.iter().map(|&position| position * scale))
                .collect::<Vec<_>>();
            let hull = Hull::from_points(&points).map_err(|error| fail(error.into()))?;
            let vertices = hull.vertices();
            items.push(Item::Solid(
                place.all(
                    hull.triangles()
                        .iter()
                        .map(|triangle| triangle.map(|index| vertices[index as usize])),
                ),
            ));
        }
        ColliderShape::TriangleMesh => {
            let model = find_model(models, object)?;
            for mesh in &model.meshes {
                let valid = mesh.indices.len().is_multiple_of(3)
                    && mesh
                        .indices
                        .iter()
                        .all(|&index| (index as usize) < mesh.positions.len());
                if !valid {
                    return Err(invalid_model(object, model));
                }
                items.push(Item::Mesh { mesh, place, scale });
            }
        }
    }
    Ok(())
}

/// Перевод точек коллайдера в мир так же, как это делает физика: поворот и сдвиг тела поверх
/// размеров, в которые уже запечён масштаб.
#[derive(Clone, Copy)]
struct Placement {
    rotation: Mat3,
    position: DVec3,
    offset: Vec3,
}

impl Placement {
    fn new(pose: ExactPose, offset: Vec3) -> Self {
        Self {
            rotation: Mat3::from_quat(Quat::normalize(pose.rotation)),
            position: pose.position.to_meters(),
            offset,
        }
    }

    fn point(self, point: Vec3) -> DVec3 {
        self.position + (self.rotation * (point + self.offset)).as_dvec3()
    }

    fn all(self, triangles: impl IntoIterator<Item = [Vec3; 3]>) -> Vec<[DVec3; 3]> {
        triangles
            .into_iter()
            .map(|points| points.map(|point| self.point(point)))
            .collect()
    }
}
