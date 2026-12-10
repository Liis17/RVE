//! Procedural CPU data for the renderer's terrain showcase.

use engine_render::{
    Renderer, TerrainChunkData, TerrainDesc as RenderTerrainDesc, TerrainFrame, TerrainId,
    TerrainLayerDesc, TerrainTileVariation,
};
use engine_terrain::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, DEFAULT_HEIGHT_STEP, GridRect, TERRAIN_PALETTE_SIZE,
    Terrain, TerrainDesc, TerrainLayer,
};
use std::collections::BTreeSet;

const FIRST_CHUNK: i32 = -1;
const LAST_CHUNK: i32 = 1;
const FIRST_VERTEX: i64 = FIRST_CHUNK as i64 * CHUNK_CELLS as i64;
const END_VERTEX: i64 = (LAST_CHUNK + 1) as i64 * CHUNK_CELLS as i64 + 1;
const GRID_SIDE: usize = (END_VERTEX - FIRST_VERTEX) as usize;
const TEXTURE_SIZE: u32 = 64;
const HEIGHT_BAND_VERTICES: usize = CHUNK_VERTICES + 2;
const WEIGHT_VERTEX_COUNT: usize = CHUNK_VERTICES * CHUNK_VERTICES;
const LAYER_PATCH_START: i64 = 16;
const LAYER_PATCH_SIZE: i64 = 128;
const LAYER_PATCH_FEATHER: f64 = 24.0;
#[cfg(test)]
const RENDERER_TERRAIN_CHUNK_CELLS: usize = 256;
#[cfg(test)]
const RENDERER_TERRAIN_BORDER: usize = 1;
#[cfg(test)]
const RENDERER_TERRAIN_PALETTE_SLOTS: usize = 8;
const TERRAIN_RESOURCE_CHUNK_CAPACITY: u32 = 18;
const TERRAIN_ORIGIN: [f32; 3] = [-128.0, 0.0, -128.0];
const INITIAL_REPLACEMENT_SECONDS: f32 = 3.0;
const CORNER_REMOVAL_SECONDS: f32 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainTiling {
    Plain,
    #[default]
    Voronoi,
}

impl TerrainTiling {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "plain" => Some(Self::Plain),
            "voronoi" => Some(Self::Voronoi),
            _ => None,
        }
    }
}

struct LayerPixels {
    albedo: Vec<u8>,
    normal: Vec<u8>,
    height: Option<Vec<u8>>,
    tiling: f32,
    roughness: f32,
    variation: TerrainTileVariation,
}

struct TerrainChunkUpload {
    coord: ChunkCoord,
    heights_q: Vec<i32>,
    palette: [u8; TERRAIN_PALETTE_SIZE],
    weights: [Vec<u8>; 2],
}

impl TerrainChunkUpload {
    fn renderer_data(&self) -> TerrainChunkData<'_> {
        TerrainChunkData {
            heights_q: &self.heights_q,
            palette: self.palette,
            weights: [&self.weights[0], &self.weights[1]],
        }
    }

    fn coordinate(&self) -> [i32; 2] {
        [self.coord.x, self.coord.z]
    }
}

pub struct TerrainShowcase {
    terrain: Terrain,
    layers: Vec<LayerPixels>,
    resource: Option<TerrainId>,
    replaced: bool,
    removed_corner: bool,
}

impl TerrainShowcase {
    pub fn new(tiling: TerrainTiling) -> Result<Self, String> {
        let layers = make_layers(tiling);
        let mut desc = TerrainDesc::new(
            (0..layers.len())
                .map(|id| {
                    TerrainLayer::new(
                        id as u8,
                        format!("Terrain layer {id}"),
                        format!("terrain/layer-{id}.png"),
                    )
                })
                .collect(),
        );
        desc.cell_size = 1.0;
        desc.height_step = DEFAULT_HEIGHT_STEP;
        desc.chunks = vec![ChunkCoord::new(0, 0)];
        let mut terrain = Terrain::new(desc).map_err(|error| error.to_string())?;
        for z in FIRST_CHUNK..=LAST_CHUNK {
            for x in FIRST_CHUNK..=LAST_CHUNK {
                let coord = ChunkCoord::new(x, z);
                if coord != ChunkCoord::new(0, 0) {
                    terrain
                        .add_chunk(coord)
                        .map_err(|error| error.to_string())?;
                }
            }
        }
        write_heights(&mut terrain, 0.0)?;
        write_weights(&mut terrain)?;
        Ok(Self {
            terrain,
            layers,
            resource: None,
            replaced: false,
            removed_corner: false,
        })
    }

    pub fn upload(&mut self, renderer: &mut Renderer) -> Result<(), String> {
        let layer_descs = self
            .layers
            .iter()
            .map(|layer| TerrainLayerDesc {
                size: [TEXTURE_SIZE, TEXTURE_SIZE],
                albedo: &layer.albedo,
                normal: Some(&layer.normal),
                height: layer.height.as_deref(),
                tiling: layer.tiling,
                roughness: layer.roughness,
                variation: layer.variation,
            })
            .collect::<Vec<_>>();
        let desc = RenderTerrainDesc {
            cell_size: self.terrain.desc().cell_size as f32,
            height_step: self.terrain.desc().height_step,
            chunk_capacity: TERRAIN_RESOURCE_CHUNK_CAPACITY,
            lod_base_distance: 60.0,
            height_blend_depth: 0.2,
            triplanar_threshold: 0.68,
            layers: &layer_descs,
        };
        let id = renderer
            .create_terrain(&desc)
            .map_err(|error| format!("terrain resource creation failed: {error}"))?;
        self.resource = Some(id);
        let coordinates = all_chunk_coordinates(&self.terrain);
        let uploads = self.build_uploads(&coordinates)?;
        let group = uploads
            .iter()
            .map(|upload| (upload.coordinate(), upload.renderer_data()))
            .collect::<Vec<_>>();
        renderer
            .set_terrain_chunks(id, &group)
            .map_err(|error| format!("initial terrain upload failed: {error}"))
    }

    pub fn advance(&mut self, renderer: &mut Renderer, elapsed: f32) -> Result<(), String> {
        let id = self
            .resource
            .ok_or_else(|| "terrain resource is not initialized".to_owned())?;
        if !self.replaced && elapsed >= INITIAL_REPLACEMENT_SECONDS {
            write_heights(&mut self.terrain, 12.0)?;
            let center = ChunkCoord::new(0, 0);
            let coordinates = replacement_group(&self.terrain, &[center]);
            self.upload_replacements(renderer, id, &coordinates)?;
            self.replaced = true;
        }
        if self.replaced && !self.removed_corner && elapsed >= CORNER_REMOVAL_SECONDS {
            let corner = ChunkCoord::new(FIRST_CHUNK, FIRST_CHUNK);
            self.terrain
                .remove_chunk(corner)
                .map_err(|error| error.to_string())?;
            let coordinates = all_chunk_coordinates(&self.terrain);
            let uploads = self.build_uploads(&coordinates)?;
            let group = uploads
                .iter()
                .map(|upload| (upload.coordinate(), upload.renderer_data()))
                .collect::<Vec<_>>();
            renderer
                .remove_terrain_chunks(id, &[[corner.x, corner.z]], &group)
                .map_err(|error| format!("terrain corner removal failed: {error}"))?;
            self.removed_corner = true;
        }
        Ok(())
    }

    pub fn frame(&self) -> Option<TerrainFrame> {
        Some(TerrainFrame {
            id: self.resource?,
            origin: TERRAIN_ORIGIN,
            casts_shadow: true,
        })
    }

    pub fn destroy(&mut self, renderer: &mut Renderer) -> Result<(), String> {
        if let Some(id) = self.resource.take() {
            renderer
                .destroy_terrain(id)
                .map_err(|error| format!("terrain destruction failed: {error}"))?;
        }
        Ok(())
    }

    fn upload_replacements(
        &self,
        renderer: &mut Renderer,
        id: TerrainId,
        coordinates: &[ChunkCoord],
    ) -> Result<(), String> {
        let uploads = self.build_uploads(coordinates)?;
        let group = uploads
            .iter()
            .map(|upload| (upload.coordinate(), upload.renderer_data()))
            .collect::<Vec<_>>();
        renderer
            .set_terrain_chunks(id, &group)
            .map_err(|error| format!("terrain replacement failed: {error}"))
    }

    fn build_uploads(&self, coordinates: &[ChunkCoord]) -> Result<Vec<TerrainChunkUpload>, String> {
        coordinates
            .iter()
            .map(|coord| convert_chunk(&self.terrain, *coord))
            .collect()
    }
}

fn all_chunk_coordinates(terrain: &Terrain) -> Vec<ChunkCoord> {
    terrain.chunks().map(|(coord, _)| *coord).collect()
}

fn replacement_group(terrain: &Terrain, changed: &[ChunkCoord]) -> Vec<ChunkCoord> {
    let mut group = BTreeSet::new();
    for coord in changed {
        if terrain.chunk(*coord).is_some() {
            group.insert(*coord);
        }
        for z in -1..=1 {
            for x in -1..=1 {
                if let (Some(x), Some(z)) = (coord.x.checked_add(x), coord.z.checked_add(z)) {
                    let neighbor = ChunkCoord::new(x, z);
                    if terrain.chunk(neighbor).is_some() {
                        group.insert(neighbor);
                    }
                }
            }
        }
    }
    group.into_iter().collect()
}

fn write_heights(terrain: &mut Terrain, revision: f64) -> Result<(), String> {
    let mut values = Vec::with_capacity(GRID_SIDE * GRID_SIDE);
    for z in FIRST_VERTEX..END_VERTEX {
        for x in FIRST_VERTEX..END_VERTEX {
            values.push(height_meters(x as f64, z as f64, revision));
        }
    }
    terrain
        .write_heights_meters(
            GridRect::new(FIRST_VERTEX, FIRST_VERTEX, END_VERTEX, END_VERTEX),
            &values,
        )
        .map_err(|error| error.to_string())
}

fn write_weights(terrain: &mut Terrain) -> Result<(), String> {
    for coord in all_chunk_coordinates(terrain) {
        let layer_id = showcase_layer_id(coord);
        let min_x = i64::from(coord.x) * CHUNK_CELLS as i64 + LAYER_PATCH_START;
        let min_z = i64::from(coord.z) * CHUNK_CELLS as i64 + LAYER_PATCH_START;
        let mut values = Vec::with_capacity((LAYER_PATCH_SIZE * LAYER_PATCH_SIZE) as usize);
        for z in min_z..min_z + LAYER_PATCH_SIZE {
            for x in min_x..min_x + LAYER_PATCH_SIZE {
                values.push(layer_weight(x, z, layer_id));
            }
        }
        terrain
            .write_layer_weights(
                GridRect::new(
                    min_x,
                    min_z,
                    min_x + LAYER_PATCH_SIZE,
                    min_z + LAYER_PATCH_SIZE,
                ),
                layer_id,
                &values,
            )
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn layer_weight(x: i64, z: i64, layer_id: u8) -> u8 {
    let world_x = x as f64 - 128.0;
    let world_z = z as f64 - 128.0;
    let local_x = x.rem_euclid(CHUNK_CELLS as i64);
    let local_z = z.rem_euclid(CHUNK_CELLS as i64);
    let edge_distance = (local_x - LAYER_PATCH_START)
        .min(local_z - LAYER_PATCH_START)
        .min(LAYER_PATCH_START + LAYER_PATCH_SIZE - 1 - local_x)
        .min(LAYER_PATCH_START + LAYER_PATCH_SIZE - 1 - local_z);
    let feather = smoothstep(0.0, LAYER_PATCH_FEATHER, edge_distance as f64);
    let height = height_meters(x as f64, z as f64, 0.0);
    let slope_x = (height_meters(x as f64 + 1.0, z as f64, 0.0)
        - height_meters(x as f64 - 1.0, z as f64, 0.0))
        * 0.5;
    let slope_z = (height_meters(x as f64, z as f64 + 1.0, 0.0)
        - height_meters(x as f64, z as f64 - 1.0, 0.0))
        * 0.5;
    let slope = (slope_x * slope_x + slope_z * slope_z).sqrt();
    let chunk_x = x.div_euclid(CHUNK_CELLS as i64) as i32;
    let chunk_z = z.div_euclid(CHUNK_CELLS as i64) as i32;
    let special = showcase_layer_id(ChunkCoord::new(chunk_x, chunk_z));
    let special_weight: f64 = if special == layer_id { 0.28 } else { 0.0 };
    let feature_weight = match layer_id {
        1 => 0.0,
        2 => smoothstep(0.24, 0.72, slope) * 0.72,
        3 => {
            let arrow_path = (world_z - (world_x * 0.22 + 16.0)).abs();
            (1.0 - smoothstep(24.0, 54.0, arrow_path)) * 0.78
        }
        4 => smoothstep(44.0, 74.0, height) * 0.82,
        _ => 0.0,
    };
    (special_weight.max(feature_weight) * feather * 205.0).round() as u8
}

fn showcase_layer_id(coord: ChunkCoord) -> u8 {
    1 + (2 + coord.x * 3 + coord.z * 5).rem_euclid(4) as u8
}

pub(super) fn height_meters(global_x: f64, global_z: f64, revision: f64) -> f64 {
    let world_x = global_x - 128.0;
    let world_z = global_z - 128.0;
    let plateau_mix = smoothstep(-200.0, -100.0, global_x.max(global_z));
    let tilt = 10.0
        + world_x * 0.04
        + world_z * 0.03
        + 1.6 * (world_x / 58.0).sin() * (world_z / 63.0).cos();
    let base = 9.0 + (tilt - 9.0) * plateau_mix;
    let seam_peak = gaussian(world_x + 128.0, world_z + 128.0, 58.0) * 64.0;
    let rear_hill = gaussian(world_x + 128.0, world_z + 350.0, 44.0) * 48.0;
    let replacement = gaussian(world_x + 128.0, world_z + 128.0, 38.0) * revision;
    base + seam_peak + rear_hill + replacement
}

fn gaussian(x: f64, z: f64, radius: f64) -> f64 {
    (-0.5 * (x * x + z * z) / (radius * radius)).exp()
}

fn smoothstep(start: f64, end: f64, value: f64) -> f64 {
    let t = ((value - start) / (end - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn convert_chunk(terrain: &Terrain, coord: ChunkCoord) -> Result<TerrainChunkUpload, String> {
    let chunk = terrain
        .chunk(coord)
        .ok_or_else(|| format!("terrain chunk {coord} is missing"))?;
    let mut heights_q = Vec::with_capacity(HEIGHT_BAND_VERTICES * HEIGHT_BAND_VERTICES);
    for z in -1_i64..=CHUNK_CELLS as i64 + 1 {
        for x in -1_i64..=CHUNK_CELLS as i64 + 1 {
            let global_x = i64::from(coord.x) * CHUNK_CELLS as i64 + x;
            let global_z = i64::from(coord.z) * CHUNK_CELLS as i64 + z;
            let local_x = x.clamp(0, CHUNK_CELLS as i64) as usize;
            let local_z = z.clamp(0, CHUNK_CELLS as i64) as usize;
            let height = terrain
                .height_q_at(global_x, global_z)
                .or_else(|| chunk.height_q(local_x, local_z))
                .ok_or_else(|| format!("terrain chunk {coord} has no height at ({x}, {z})"))?;
            heights_q.push(
                i32::try_from(height)
                    .map_err(|_| format!("terrain height {height} exceeds i32"))?,
            );
        }
    }

    let palette = std::array::from_fn(|slot| {
        let layer_id = chunk.palette()[slot];
        if layer_id == u8::MAX {
            u8::MAX
        } else {
            terrain
                .desc()
                .layers
                .iter()
                .position(|layer| layer.id == layer_id)
                .expect("chunk palette references a declared layer") as u8
        }
    });
    let mut weights = [
        vec![0_u8; WEIGHT_VERTEX_COUNT * 4],
        vec![0_u8; WEIGHT_VERTEX_COUNT * 4],
    ];
    for z in 0..CHUNK_VERTICES {
        for x in 0..CHUNK_VERTICES {
            let vertex = z * CHUNK_VERTICES + x;
            for slot in 0..TERRAIN_PALETTE_SIZE {
                let layer_id = chunk.palette()[slot];
                let value = if layer_id == u8::MAX {
                    0
                } else {
                    chunk.layer_weight(x, z, layer_id).unwrap_or(0)
                };
                let map = slot / 4;
                let channel = slot % 4;
                weights[map][vertex * 4 + channel] = value;
            }
        }
    }
    Ok(TerrainChunkUpload {
        coord,
        heights_q,
        palette,
        weights,
    })
}

fn make_layers(tiling: TerrainTiling) -> Vec<LayerPixels> {
    let variations = if tiling == TerrainTiling::Plain {
        [TerrainTileVariation::Off; 5]
    } else {
        [
            TerrainTileVariation::Free,
            TerrainTileVariation::Free,
            TerrainTileVariation::Offset,
            TerrainTileVariation::QuarterTurns,
            TerrainTileVariation::Off,
        ]
    };
    (0..5).map(|id| make_layer(id, variations[id])).collect()
}

fn make_layer(id: usize, variation: TerrainTileVariation) -> LayerPixels {
    const COLORS: [[u8; 3]; 5] = [
        [54, 113, 56],
        [137, 99, 58],
        [112, 119, 124],
        [22, 75, 91],
        [194, 218, 224],
    ];
    let mut albedo = Vec::with_capacity(TEXTURE_SIZE as usize * TEXTURE_SIZE as usize * 4);
    let mut normal = Vec::with_capacity(albedo.capacity());
    let mut height = Vec::with_capacity(TEXTURE_SIZE as usize * TEXTURE_SIZE as usize);
    for y in 0..TEXTURE_SIZE as i32 {
        for x in 0..TEXTURE_SIZE as i32 {
            let height_value = layer_height(id, x, y);
            let grain = ((x * 37 + y * 71 + id as i32 * 23).rem_euclid(19) - 9) as i16;
            let arrow = id == 3 && arrow_pixel(x, y);
            let color = if arrow { [236, 177, 48] } else { COLORS[id] };
            for base in color {
                albedo.push((i16::from(base) + grain).clamp(0, 255) as u8);
            }
            albedo.push(255);
            height.push(height_value);
            let dx = (f32::from(layer_height(id, x + 1, y))
                - f32::from(layer_height(id, x - 1, y)))
                / 255.0;
            let dy = (f32::from(layer_height(id, x, y + 1))
                - f32::from(layer_height(id, x, y - 1)))
                / 255.0;
            let nx = (-dx * 2.0).clamp(-0.95, 0.95);
            let ny = (-dy * 2.0).clamp(-0.95, 0.95);
            let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
            normal.extend([
                ((nx * 0.5 + 0.5) * 255.0).round() as u8,
                ((ny * 0.5 + 0.5) * 255.0).round() as u8,
                ((nz * 0.5 + 0.5) * 255.0).round() as u8,
                255,
            ]);
        }
    }
    LayerPixels {
        albedo,
        normal,
        height: (id != 0).then_some(height),
        tiling: [18.0, 24.0, 15.0, 32.0, 20.0][id],
        roughness: [0.82, 0.9, 0.78, 0.66, 0.72][id],
        variation,
    }
}

fn layer_height(id: usize, x: i32, y: i32) -> u8 {
    let wave = match id {
        0 => ((x as f32 * 0.61).sin() * (y as f32 * 0.39).cos() * 13.0) as i32,
        1 => ((x / 8 + y / 8).rem_euclid(2) * 24) - 12,
        2 => ((x * 7 + y * 11).rem_euclid(29) - 14) * 2,
        3 => {
            if arrow_pixel(
                x.rem_euclid(TEXTURE_SIZE as i32),
                y.rem_euclid(TEXTURE_SIZE as i32),
            ) {
                110
            } else {
                -24
            }
        }
        _ => ((x as f32 * 0.27).sin() * 9.0) as i32,
    };
    (128 + wave).clamp(0, 255) as u8
}

fn arrow_pixel(x: i32, y: i32) -> bool {
    let dx = (x - TEXTURE_SIZE as i32 / 2).abs();
    ((20..=53).contains(&y) && dx <= 3) || ((8..25).contains(&y) && dx <= (24 - y) / 2)
}

pub fn occlusion_cubes() -> Vec<glam::Mat4> {
    let mut cubes = Vec::with_capacity(96);
    for row in 0..8 {
        for column in 0..12 {
            let global_x = -44.0 + column as f64 * 8.0;
            let global_z = 40.0 + row as f64 * 10.0;
            let world_x = global_x - 128.0;
            let world_z = global_z - 128.0;
            let y = height_meters(global_x, global_z, 0.0) + 1.8;
            cubes.push(glam::Mat4::from_scale_rotation_translation(
                glam::Vec3::splat(3.6),
                glam::Quat::IDENTITY,
                glam::Vec3::new(world_x as f32, y as f32, world_z as f32),
            ));
        }
    }
    cubes
}

#[cfg(test)]
mod tests {
    use super::{
        GRID_SIDE, HEIGHT_BAND_VERTICES, RENDERER_TERRAIN_BORDER, RENDERER_TERRAIN_CHUNK_CELLS,
        RENDERER_TERRAIN_PALETTE_SLOTS, TerrainShowcase, TerrainTiling, all_chunk_coordinates,
        convert_chunk, height_meters, make_layers, replacement_group,
    };
    use engine_render::{TerrainChunkData, TerrainTileVariation};
    use engine_terrain::{
        CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, GridRect, MAX_TERRAIN_LAYERS,
        TERRAIN_PALETTE_SIZE, Terrain, TerrainDesc, TerrainLayer,
    };

    fn descriptor(coords: &[ChunkCoord]) -> TerrainDesc {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "terrain/grass.png")]);
        desc.chunks = coords.to_vec();
        desc
    }

    #[test]
    fn renderer_terrain_format_constants_match_engine_terrain() {
        assert_eq!(RENDERER_TERRAIN_CHUNK_CELLS, CHUNK_CELLS);
        assert_eq!(RENDERER_TERRAIN_BORDER, 1);
        assert_eq!(RENDERER_TERRAIN_PALETTE_SLOTS, TERRAIN_PALETTE_SIZE);
        assert_eq!(MAX_TERRAIN_LAYERS, 32);
        assert_eq!(HEIGHT_BAND_VERTICES, CHUNK_VERTICES + 2);

        // TerrainChunkData's public palette type encodes the renderer's fixed slot count.
        let palette: [u8; TERRAIN_PALETTE_SIZE] = [u8::MAX; TERRAIN_PALETTE_SIZE];
        let _data = TerrainChunkData {
            heights_q: &[],
            palette,
            weights: [&[], &[]],
        };
        assert_eq!(CHUNK_VERTICES, CHUNK_CELLS + 1);
    }

    #[test]
    fn height_border_repeats_edge_without_neighbor_and_uses_neighbor_when_present() {
        let coord = ChunkCoord::new(0, 0);
        let mut alone = Terrain::new(descriptor(&[coord])).unwrap();
        let heights = (0..=CHUNK_CELLS)
            .flat_map(|z| (0..=CHUNK_CELLS).map(move |x| (x + z * 3) as i64))
            .collect::<Vec<_>>();
        alone
            .write_heights_q(
                GridRect::new(0, 0, CHUNK_CELLS as i64 + 1, CHUNK_CELLS as i64 + 1),
                &heights,
            )
            .unwrap();
        let alone_upload = convert_chunk(&alone, coord).unwrap();
        let row = 40;
        let border_left = row * (CHUNK_VERTICES + 2);
        let interior_left = row * (CHUNK_VERTICES + 2) + 1;
        assert_eq!(
            alone_upload.heights_q[border_left],
            alone_upload.heights_q[interior_left]
        );

        let left = ChunkCoord::new(-1, 0);
        let mut adjacent = Terrain::new(descriptor(&[left, coord])).unwrap();
        adjacent.set_height_q(-1, 40, 777).unwrap();
        let adjacent_upload = convert_chunk(&adjacent, coord).unwrap();
        let bordered_index = (40 + 1) * (CHUNK_VERTICES + 2);
        assert_eq!(adjacent_upload.heights_q[bordered_index], 777);
    }

    #[test]
    fn adding_chunk_publishes_it_with_all_neighbors_whose_borders_changed() {
        let center = ChunkCoord::new(0, 0);
        let neighbors = (-1..=1)
            .flat_map(|z| (-1..=1).map(move |x| ChunkCoord::new(x, z)))
            .filter(|coord| *coord != center)
            .collect::<Vec<_>>();
        let mut terrain = Terrain::new(descriptor(&neighbors)).unwrap();
        terrain.add_chunk(center).unwrap();
        let replacement_heights =
            vec![512_i64; GRID_SIDE.min(CHUNK_VERTICES) * GRID_SIDE.min(CHUNK_VERTICES)];
        terrain
            .write_heights_q(
                GridRect::new(0, 0, CHUNK_CELLS as i64 + 1, CHUNK_CELLS as i64 + 1),
                &replacement_heights,
            )
            .unwrap();
        let group = replacement_group(&terrain, &[center]);
        let expected = all_chunk_coordinates(&terrain);
        for coord in expected {
            assert!(group.contains(&coord), "missing replacement for {coord}");
        }
        for coord in neighbors {
            let chunk = terrain.chunk(coord).unwrap();
            let shared = match (coord.x, coord.z) {
                (-1, -1) => chunk.height_q(CHUNK_CELLS, CHUNK_CELLS),
                (0, -1) => chunk.height_q(0, CHUNK_CELLS),
                (1, -1) => chunk.height_q(0, CHUNK_CELLS),
                (-1, 0) => chunk.height_q(CHUNK_CELLS, 0),
                (1, 0) => chunk.height_q(0, 0),
                (-1, 1) => chunk.height_q(CHUNK_CELLS, 0),
                (0, 1) => chunk.height_q(0, 0),
                (1, 1) => chunk.height_q(0, 0),
                _ => unreachable!(),
            };
            assert_eq!(
                shared,
                Some(512),
                "neighbor border was not updated: {coord}"
            );
        }
    }

    #[test]
    fn procedural_heights_peak_at_a_seam_and_change_neighboring_chunk_bases() {
        let at_seam = height_meters(0.0, 0.0, 0.0);
        assert!(at_seam > height_meters(64.0, 64.0, 0.0));
        let showcase = TerrainShowcase::new(TerrainTiling::Voronoi).unwrap();
        assert_eq!(showcase.layers.len(), 5);
        assert!(showcase.layers[0].height.is_none());
        assert!(
            showcase.layers[1..]
                .iter()
                .all(|layer| layer.height.is_some())
        );
        assert_eq!(
            showcase
                .layers
                .iter()
                .map(|layer| layer.variation)
                .collect::<Vec<_>>(),
            [
                TerrainTileVariation::Free,
                TerrainTileVariation::Free,
                TerrainTileVariation::Offset,
                TerrainTileVariation::QuarterTurns,
                TerrainTileVariation::Off,
            ]
        );
        assert!(
            make_layers(TerrainTiling::Plain)
                .iter()
                .all(|layer| layer.variation == TerrainTileVariation::Off)
        );
        assert_eq!(super::layer_weight(16, 80, 3), 0);
        assert!(super::layer_weight(80, 80, 3) > 0);

        let left = showcase.terrain.chunk(ChunkCoord::new(-1, 0)).unwrap();
        let right = showcase.terrain.chunk(ChunkCoord::new(0, 0)).unwrap();
        assert_ne!(left.palette(), right.palette());
        assert_ne!(left.base(), right.base());
        assert!(right.palette().contains(&3));

        let cubes = super::occlusion_cubes();
        assert_eq!(cubes.len(), 96);
        assert!(cubes.iter().all(|cube| {
            let position = cube.w_axis.truncate();
            position.z > -128.0 && (position.x + 128.0).abs() < 48.0
        }));
    }
}
