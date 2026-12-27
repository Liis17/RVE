//! Геометрия статических коллайдеров по плиткам: в памяти лежат ссылки на блоки исходных данных, а
//! не их треугольники.

use engine_nav::{BakeError, NavConfig, TILE_CELLS, TileGeometry, TileSource, triangle_tiles};
use engine_physics::{
    ExactPose, Hull, ModelMesh, PhysicsSceneError, object_world_transform, primitive_collider_shape,
};
use engine_scene::{ColliderShape, SceneNavigation, WorldObject};
use engine_terrain::{CHUNK_CELLS, ChunkCoord, Terrain, TerrainChunk};
use glam::{DVec2, DVec3, Mat3, Quat, Vec3};
use std::collections::HashMap;

use crate::{
    ModelGeometry, NavInputs, NavSceneError, collider_error, find_model, find_terrain,
    invalid_model, shapes, sources,
};

/// Наибольшее число пар «плитка — блок».
const MAX_BLOCKS: usize = 8 * 1024 * 1024;
/// Треугольников сетки в блоке.
const MESH_BLOCK: usize = 64;
/// Сторона блока тирейна в клетках.
const TERRAIN_BLOCK: usize = 32;

enum Item<'a> {
    Chunk {
        chunk: &'a TerrainChunk,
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
            Self::Chunk { .. } => (CHUNK_CELLS / TERRAIN_BLOCK).pow(2),
            Self::Mesh { mesh, .. } => (mesh.indices.len() / 3).div_ceil(MESH_BLOCK),
            Self::Solid(_) => 1,
        }
    }

    /// Обходит треугольники, проекция которых занимает те же плитки, что и блок.
    fn outline(&self, block: usize, visit: &mut dyn FnMut([DVec3; 3])) {
        let Self::Chunk { origin, cell, .. } = self else {
            return self.visit(block, DVec2::ZERO, DVec2::ZERO, visit);
        };
        // Блок рельефа закрывает весь свой прямоугольник.
        let blocks = CHUNK_CELLS / TERRAIN_BLOCK;
        let size = TERRAIN_BLOCK as f64 * cell;
        let corner = |x: usize, z: usize| {
            let (x, z) = (block % blocks + x, block / blocks + z);
            *origin + DVec3::new(x as f64 * size, 0.0, z as f64 * size)
        };
        visit([corner(0, 0), corner(1, 1), corner(1, 0)]);
        visit([corner(0, 0), corner(0, 1), corner(1, 1)]);
    }

    /// Обходит треугольники блока; `min..max` отсекает только клетки тирейна.
    fn visit(&self, block: usize, min: DVec2, max: DVec2, visit: &mut dyn FnMut([DVec3; 3])) {
        match self {
            Self::Chunk {
                chunk,
                origin,
                cell,
                height_step,
            } => {
                let blocks = CHUNK_CELLS / TERRAIN_BLOCK;
                let cells = |block: usize, origin: f64, min: f64, max: f64| {
                    let first = block * TERRAIN_BLOCK;
                    let last = (first + TERRAIN_BLOCK) as f64;
                    // Клетка запаса с каждой стороны: на краю решает точная проверка.
                    let low = ((min - origin) / cell - 1.0).clamp(first as f64, last);
                    let high = ((max - origin) / cell + 2.0).clamp(first as f64, last);
                    low as usize..high as usize
                };
                let vertex = |x: usize, z: usize| {
                    let height = chunk
                        .height_q(x, z)
                        .expect("terrain blocks stay inside their chunk");
                    *origin
                        + DVec3::new(
                            x as f64 * cell,
                            height as f64 * height_step,
                            z as f64 * cell,
                        )
                };
                for z in cells(block / blocks, origin.z, min.y, max.y) {
                    for x in cells(block % blocks, origin.x, min.x, max.x) {
                        let corner = vertex(x, z);
                        let opposite = vertex(x + 1, z + 1);
                        visit([corner, opposite, vertex(x + 1, z)]);
                        visit([corner, vertex(x, z + 1), opposite]);
                    }
                }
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
    /// По возрастанию плитки.
    blocks: Vec<Block>,
    tile_size: f64,
}

impl<'a> SceneGeometry<'a> {
    pub fn collect(
        inputs: NavInputs<'a>,
        settings: SceneNavigation,
        config: NavConfig,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, NavSceneError> {
        let models = crate::model_index(inputs.models);
        let mut geometry = Self {
            items: Vec::new(),
            blocks: Vec::new(),
            tile_size: TILE_CELLS as f64 * f64::from(config.cell_size),
        };
        for object in sources(inputs.world, settings) {
            let first = geometry.items.len();
            add_object(inputs, &models, object, &mut geometry.items)?;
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

    /// Записывает плитки, которых касается каждый блок геометрии.
    fn index_item(&mut self, item: usize, config: NavConfig) -> Result<(), BakeError> {
        for block in 0..self.items[item].blocks() {
            let limit = MAX_BLOCKS - self.blocks.len();
            let mut tiles: Vec<[i64; 2]> = Vec::new();
            let mut fits = true;
            let mut finite = true;
            self.items[item].outline(block, &mut |triangle| {
                finite &= triangle.iter().all(|point| point.is_finite());
                if !fits || !finite {
                    return;
                }
                match triangle_tiles(&triangle, config, limit) {
                    Some(touched) => {
                        for tile in touched {
                            // Соседние треугольники чаще всего лежат в той же плитке.
                            if tiles.last() != Some(&tile) {
                                tiles.push(tile);
                            }
                        }
                        fits = tiles.len() <= MAX_BLOCKS;
                    }
                    None => fits = false,
                }
            });
            if !finite {
                return Err(BakeError::InvalidGeometry);
            }
            tiles.sort_unstable();
            tiles.dedup();
            if !fits || tiles.len() > limit {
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

impl TileSource for SceneGeometry<'_> {
    fn tiles(&self) -> Vec<[i64; 2]> {
        let mut tiles: Vec<_> = self.blocks.iter().map(|block| block.tile).collect();
        tiles.dedup();
        tiles
    }

    fn collect(&self, min: DVec2, max: DVec2, output: &mut TileGeometry) {
        let range = |min: f64, max: f64| {
            (min / self.tile_size).floor() as i64..=(max / self.tile_size).floor() as i64
        };
        let mut blocks = Vec::new();
        for x in range(min.x, max.x) {
            for z in range(min.y, max.y) {
                let start = self.blocks.partition_point(|block| block.tile < [x, z]);
                blocks.extend(
                    self.blocks[start..]
                        .iter()
                        .take_while(|block| block.tile == [x, z])
                        .map(|block| (block.item, block.block)),
                );
            }
        }
        blocks.sort_unstable();
        blocks.dedup();
        for (item, block) in blocks {
            let item = &self.items[item as usize];
            let mut near = Vec::new();
            item.visit(block as usize, min, max, &mut |triangle| {
                let low = triangle[0].min(triangle[1]).min(triangle[2]);
                let high = triangle[0].max(triangle[1]).max(triangle[2]);
                // Нечисловые координаты не отбрасываются: запекание сообщает о них.
                let outside = low.x > max.x || high.x < min.x || low.z > max.y || high.z < min.y;
                if !outside {
                    near.push(triangle);
                }
            });
            if matches!(item, Item::Solid(_)) {
                output.solids.push(near);
            } else {
                output.surfaces.append(&mut near);
            }
        }
    }
}

fn add_object<'a>(
    inputs: NavInputs<'a>,
    models: &HashMap<&str, &'a ModelGeometry>,
    object: &'a WorldObject,
    items: &mut Vec<Item<'a>>,
) -> Result<(), NavSceneError> {
    let fail = |error: PhysicsSceneError| collider_error(object, error);
    let transform = object_world_transform(inputs.world, object.handle).map_err(fail)?;
    if let Some(component) = &object.terrain {
        let terrain = find_terrain(inputs, object, component.terrain.as_str())?;
        items.extend(chunks(terrain, transform.pose.position.to_meters()));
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

fn chunks(terrain: &Terrain, position: DVec3) -> impl Iterator<Item = Item<'_>> {
    let desc = terrain.desc();
    let size = CHUNK_CELLS as f64 * desc.cell_size;
    terrain
        .chunks()
        .map(move |(ChunkCoord { x, z }, chunk)| Item::Chunk {
            chunk,
            origin: position + DVec3::new(f64::from(*x) * size, 0.0, f64::from(*z) * size),
            cell: desc.cell_size,
            height_step: desc.height_step,
        })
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
