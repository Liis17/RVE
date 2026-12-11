//! Procedural CPU data for the renderer's terrain showcase.

use engine_render::{
    Renderer, TerrainChunkData, TerrainDesc as RenderTerrainDesc, TerrainFrame, TerrainId,
    TerrainLayerDesc, TerrainTileVariation, TerrainVariationProjections,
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
/// Worst case within one `advance` call: 9 initial + 9 replacement + 8 removal uploads = 26.
const TERRAIN_RESOURCE_CHUNK_CAPACITY: u32 = 27;
const TERRAIN_ORIGIN: [f32; 3] = [-128.0, 0.0, -128.0];
const INITIAL_REPLACEMENT_SECONDS: f32 = 3.0;
const CORNER_REMOVAL_SECONDS: f32 = 6.0;
const REPLACEMENT_REVISION: f64 = 12.0;
/// The replacement gaussian is centred on the global origin, so only these four chunks change.
const REPLACED_CHUNKS: [[i32; 2]; 4] = [[-1, -1], [0, -1], [-1, 0], [0, 0]];
/// Layer whose tiles carry a directional arrow; a 90° turn must be visible on it.
const ARROW_LAYER: usize = 3;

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

/// One atomic renderer publication: optional chunk removal plus the replaced or added chunks.
struct TerrainUpdate {
    removed: Vec<[i32; 2]>,
    uploads: Vec<TerrainChunkUpload>,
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
    variation_projections: TerrainVariationProjections,
    resource: Option<TerrainId>,
    replaced: bool,
    removed_corner: bool,
}

impl TerrainShowcase {
    pub fn new(
        tiling: TerrainTiling,
        variation_projections: TerrainVariationProjections,
    ) -> Result<Self, String> {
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
            variation_projections,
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
            variation_projections: self.variation_projections,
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

    /// Applies the scripted replacement and corner removal that are due at `elapsed`.
    ///
    /// Returns the new occlusion cube transforms when the replacement was applied in this call.
    pub fn advance(
        &mut self,
        renderer: &mut Renderer,
        elapsed: f32,
    ) -> Result<Option<Vec<glam::Mat4>>, String> {
        let id = self
            .resource
            .ok_or_else(|| "terrain resource is not initialized".to_owned())?;
        let was_replaced = self.replaced;
        for update in self.due_updates(elapsed)? {
            publish_update(renderer, id, &update)?;
        }
        Ok((!was_replaced && self.replaced).then(|| self.occlusion_cubes()))
    }

    /// Changes the terrain state and returns the publications it needs, without touching the renderer.
    fn due_updates(&mut self, elapsed: f32) -> Result<Vec<TerrainUpdate>, String> {
        let mut updates = Vec::new();
        if !self.replaced && elapsed >= INITIAL_REPLACEMENT_SECONDS {
            write_heights(&mut self.terrain, REPLACEMENT_REVISION)?;
            let changed = REPLACED_CHUNKS.map(|[x, z]| ChunkCoord::new(x, z));
            let coordinates = replacement_group(&self.terrain, &changed);
            updates.push(TerrainUpdate {
                removed: Vec::new(),
                uploads: self.build_uploads(&coordinates)?,
            });
            self.replaced = true;
        }
        if self.replaced && !self.removed_corner && elapsed >= CORNER_REMOVAL_SECONDS {
            let corner = ChunkCoord::new(FIRST_CHUNK, FIRST_CHUNK);
            self.terrain
                .remove_chunk(corner)
                .map_err(|error| error.to_string())?;
            let coordinates = all_chunk_coordinates(&self.terrain);
            updates.push(TerrainUpdate {
                removed: vec![[corner.x, corner.z]],
                uploads: self.build_uploads(&coordinates)?,
            });
            self.removed_corner = true;
        }
        Ok(updates)
    }

    /// Cube transforms standing on the ground of the current revision.
    pub fn occlusion_cubes(&self) -> Vec<glam::Mat4> {
        cube_transforms(if self.replaced {
            REPLACEMENT_REVISION
        } else {
            0.0
        })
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

    fn build_uploads(&self, coordinates: &[ChunkCoord]) -> Result<Vec<TerrainChunkUpload>, String> {
        coordinates
            .iter()
            .map(|coord| convert_chunk(&self.terrain, *coord))
            .collect()
    }
}

fn publish_update(
    renderer: &mut Renderer,
    id: TerrainId,
    update: &TerrainUpdate,
) -> Result<(), String> {
    let group = update
        .uploads
        .iter()
        .map(|upload| (upload.coordinate(), upload.renderer_data()))
        .collect::<Vec<_>>();
    if update.removed.is_empty() {
        renderer
            .set_terrain_chunks(id, &group)
            .map_err(|error| format!("terrain replacement failed: {error}"))
    } else {
        renderer
            .remove_terrain_chunks(id, &update.removed, &group)
            .map_err(|error| format!("terrain corner removal failed: {error}"))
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
    let regions = [
        (1, -256, -256, 128, 128),
        (2, -96, -96, 353, 449),
        (3, 128, -256, 513, 128),
        (4, -96, -96, 353, 449),
    ];
    for (layer_id, min_x, min_z, max_x, max_z) in regions {
        let rect = GridRect::new(min_x, min_z, max_x, max_z);
        let mut values = Vec::with_capacity(((max_x - min_x) * (max_z - min_z)) as usize);
        for z in min_z..max_z {
            for x in min_x..max_x {
                values.push(layer_weight(x, z, layer_id));
            }
        }
        terrain
            .write_layer_weights(rect, layer_id, &values)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn layer_weight(x: i64, z: i64, layer_id: u8) -> u8 {
    let world_x = x as f64 - 128.0;
    let world_z = z as f64 - 128.0;
    let height = height_meters(x as f64, z as f64, 0.0);
    let slope_x = (height_meters(x as f64 + 1.0, z as f64, 0.0)
        - height_meters(x as f64 - 1.0, z as f64, 0.0))
        * 0.5;
    let slope_z = (height_meters(x as f64, z as f64 + 1.0, 0.0)
        - height_meters(x as f64, z as f64 - 1.0, 0.0))
        * 0.5;
    let slope = (slope_x * slope_x + slope_z * slope_z).sqrt();
    let coverage = match layer_id {
        1 => {
            let dx = (world_x + 225.0) / 176.0;
            let dz = (world_z + 190.0) / 165.0;
            1.0 - smoothstep(0.76, 1.08, (dx * dx + dz * dz).sqrt())
        }
        2 => smoothstep(0.24, 0.95, slope),
        3 => {
            let dx = (world_x - 225.0) / 178.0;
            let dz = (world_z + 190.0) / 165.0;
            1.0 - smoothstep(0.76, 1.08, (dx * dx + dz * dz).sqrt())
        }
        4 => smoothstep(58.0, 82.0, height),
        _ => 0.0,
    };
    (coverage * 225.0).round() as u8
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
    let seam_peak = gaussian(world_x + 128.0, world_z + 128.0, 44.0) * 110.0;
    let rear_hill = gaussian(world_x + 128.0, world_z + 350.0, 42.0) * 72.0;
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

fn smoothstep_f32(start: f32, end: f32, value: f32) -> f32 {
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
            let (patch_distance, patch_seed) = layer_blob(id, x, y);
            let patch = 1.0 - smoothstep_f32(0.82, 1.12, patch_distance);
            let core = 1.0 - smoothstep_f32(0.16, 0.76, patch_distance);
            let grain = texture_random(id, x, y, 9) - 0.5;
            let shade = 0.78 + patch * 0.30 + core * 0.16 + (patch_seed - 0.5) * 0.10;
            let arrow_tint = if id == ARROW_LAYER && arrow_texel(x, y) {
                1.6
            } else {
                1.0
            };
            let height_value = layer_height(id, x, y);
            for base in COLORS[id] {
                albedo.push(
                    (f32::from(base) * (shade * arrow_tint + grain * 0.10))
                        .round()
                        .clamp(0.0, 255.0) as u8,
                );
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

/// Arrow pointing along +x in the middle of the tile. Rotating the tile by 90° changes the image.
fn arrow_texel(x: i32, y: i32) -> bool {
    let u = (x as f32 + 0.5) / TEXTURE_SIZE as f32;
    let v = (y as f32 + 0.5) / TEXTURE_SIZE as f32;
    let shaft = (v - 0.5).abs() < 0.09 && (0.12..0.6).contains(&u);
    let head = (0.5..0.88).contains(&u) && (v - 0.5).abs() < (0.88 - u) * 0.6;
    shaft || head
}

fn layer_height(id: usize, x: i32, y: i32) -> u8 {
    if id == ARROW_LAYER {
        return if arrow_texel(x, y) { 200 } else { 90 };
    }
    let (distance, seed) = layer_blob(id, x, y);
    let center = 1.0 - smoothstep_f32(0.24, 0.88, distance);
    let rim = 1.0 - smoothstep_f32(0.82, 1.18, distance);
    let amplitude = [18.0, 28.0, 42.0, 34.0, 24.0][id];
    (128.0 + center * amplitude - rim * amplitude * 0.35 + (seed - 0.5) * 10.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn layer_blob(id: usize, x: i32, y: i32) -> (f32, f32) {
    const CELL_SIZE: i32 = 16;
    let cell_x = x.div_euclid(CELL_SIZE);
    let cell_y = y.div_euclid(CELL_SIZE);
    let mut nearest = f32::INFINITY;
    let mut nearest_seed = 0.5;
    for offset_y in -1..=1 {
        for offset_x in -1..=1 {
            let cx = cell_x + offset_x;
            let cy = cell_y + offset_y;
            let center_x = cx * CELL_SIZE + 3 + (texture_random(id, cx, cy, 0) * 10.0) as i32;
            let center_y = cy * CELL_SIZE + 3 + (texture_random(id, cx, cy, 1) * 10.0) as i32;
            let radius_x = 4.3 + texture_random(id, cx, cy, 2) * 2.2;
            let radius_y = 3.7 + texture_random(id, cx, cy, 3) * 2.3;
            let dx = (x - center_x) as f32 / radius_x;
            let dy = (y - center_y) as f32 / radius_y;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance < nearest {
                nearest = distance;
                nearest_seed = texture_random(id, cx, cy, 4);
            }
        }
    }
    (nearest, nearest_seed)
}

fn texture_random(id: usize, x: i32, y: i32, lane: u32) -> f32 {
    let mut value = (x.rem_euclid(4) as u32).wrapping_mul(0x9e37_79b9)
        ^ (y.rem_euclid(4) as u32).wrapping_mul(0x85eb_ca6b)
        ^ (id as u32).wrapping_mul(0xc2b2_ae35)
        ^ lane.wrapping_mul(0x27d4_eb2d);
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846c_a68b);
    value ^= value >> 16;
    (value >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Cubes of the initial revision; `TerrainShowcase::occlusion_cubes` follows the replacement.
pub fn occlusion_cubes() -> Vec<glam::Mat4> {
    cube_transforms(0.0)
}

fn cube_transforms(revision: f64) -> Vec<glam::Mat4> {
    let mut cubes = Vec::with_capacity(96);
    for row in 0..8 {
        for column in 0..12 {
            let global_x = -44.0 + column as f64 * 8.0;
            let global_z = 40.0 + row as f64 * 10.0;
            let world_x = global_x - 128.0;
            let world_z = global_z - 128.0;
            let y = height_meters(global_x, global_z, revision) + 1.8;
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
        ARROW_LAYER, CORNER_REMOVAL_SECONDS, HEIGHT_BAND_VERTICES, INITIAL_REPLACEMENT_SECONDS,
        REPLACED_CHUNKS, REPLACEMENT_REVISION, TERRAIN_RESOURCE_CHUNK_CAPACITY, TEXTURE_SIZE,
        TerrainShowcase, TerrainTiling, TerrainVariationProjections, all_chunk_coordinates,
        convert_chunk, height_meters, make_layers, replacement_group,
    };
    use engine_render::TerrainTileVariation;
    use engine_terrain::{
        CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, GridRect, MAX_TERRAIN_LAYERS,
        TERRAIN_PALETTE_SIZE, Terrain, TerrainDesc, TerrainLayer,
    };

    fn descriptor(coords: &[ChunkCoord]) -> TerrainDesc {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "terrain/grass.png")]);
        desc.chunks = coords.to_vec();
        desc
    }

    fn layer_weight_at(terrain: &Terrain, x: i64, z: i64, layer_id: u8) -> u8 {
        let coord = ChunkCoord::new(
            x.div_euclid(CHUNK_CELLS as i64) as i32,
            z.div_euclid(CHUNK_CELLS as i64) as i32,
        );
        terrain
            .chunk(coord)
            .and_then(|chunk| {
                chunk.layer_weight(
                    x.rem_euclid(CHUNK_CELLS as i64) as usize,
                    z.rem_euclid(CHUNK_CELLS as i64) as usize,
                    layer_id,
                )
            })
            .unwrap_or(0)
    }

    #[test]
    fn renderer_terrain_format_constants_match_engine_terrain() {
        assert_eq!(engine_render::TERRAIN_CHUNK_CELLS, CHUNK_CELLS);
        assert_eq!(engine_render::TERRAIN_PALETTE_SLOTS, TERRAIN_PALETTE_SIZE);
        assert_eq!(engine_render::MAX_TERRAIN_LAYERS, MAX_TERRAIN_LAYERS);
        assert_eq!(
            engine_render::TERRAIN_BORDERED_VERTICES,
            HEIGHT_BAND_VERTICES
        );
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
        let replacement_heights = vec![512_i64; CHUNK_VERTICES * CHUNK_VERTICES];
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
    fn procedural_terrain_paints_five_large_regions_and_steep_slopes() {
        let at_seam = height_meters(0.0, 0.0, 0.0);
        assert!(at_seam > height_meters(64.0, 64.0, 0.0));
        let showcase =
            TerrainShowcase::new(TerrainTiling::Voronoi, TerrainVariationProjections::All).unwrap();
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
        let terrain = &showcase.terrain;
        assert!(layer_weight_at(terrain, 480, 400, 0) > 200);
        assert!(layer_weight_at(terrain, -97, -62, 1) > 200);
        let rock_weight = layer_weight_at(terrain, 70, 0, 2);
        assert!(rock_weight > 200, "rock weight at (70, 0) = {rock_weight}");
        assert!(layer_weight_at(terrain, 353, -62, 3) > 200);
        assert!(layer_weight_at(terrain, 0, 0, 4) > 200);
        let soil_edge = layer_weight_at(terrain, 60, -62, 1);
        assert!((20..180).contains(&soil_edge));
        assert_eq!(layer_weight_at(terrain, 110, -62, 1), 0);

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

    #[test]
    fn procedural_textures_have_medium_scale_patches() {
        for layer in make_layers(TerrainTiling::Plain) {
            let mut block_means = Vec::new();
            for block_y in (0..TEXTURE_SIZE as usize).step_by(8) {
                for block_x in (0..TEXTURE_SIZE as usize).step_by(8) {
                    let mut luminance = 0.0;
                    for y in block_y..block_y + 8 {
                        for x in block_x..block_x + 8 {
                            let offset = (y * TEXTURE_SIZE as usize + x) * 4;
                            luminance += (f32::from(layer.albedo[offset])
                                + f32::from(layer.albedo[offset + 1])
                                + f32::from(layer.albedo[offset + 2]))
                                / 3.0;
                        }
                    }
                    block_means.push(luminance / 64.0);
                }
            }
            let min = block_means.iter().copied().fold(f32::INFINITY, f32::min);
            let max = block_means
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(
                max - min > 12.0,
                "patch contrast was too low: {max} - {min}"
            );
        }
    }

    fn changed_by_replacement(chunk: [i32; 2]) -> bool {
        let first_x = i64::from(chunk[0]) * CHUNK_CELLS as i64;
        let first_z = i64::from(chunk[1]) * CHUNK_CELLS as i64;
        (0..=CHUNK_CELLS as i64).any(|dz| {
            (0..=CHUNK_CELLS as i64).any(|dx| {
                let (x, z) = ((first_x + dx) as f64, (first_z + dz) as f64);
                (height_meters(x, z, 0.0) - height_meters(x, z, REPLACEMENT_REVISION)).abs() > 1e-6
            })
        })
    }

    #[test]
    fn replacement_seeds_are_exactly_the_chunks_whose_heights_change() {
        let changed = (-1..=1)
            .flat_map(|z| (-1..=1).map(move |x| [x, z]))
            .filter(|chunk| changed_by_replacement(*chunk))
            .collect::<Vec<_>>();
        assert_eq!(changed, REPLACED_CHUNKS.to_vec());
    }

    #[test]
    fn replacement_group_holds_every_changed_chunk_and_its_neighbors() {
        let mut showcase =
            TerrainShowcase::new(TerrainTiling::Voronoi, TerrainVariationProjections::All).unwrap();
        let updates = showcase.due_updates(INITIAL_REPLACEMENT_SECONDS).unwrap();
        let [replacement] = updates.as_slice() else {
            panic!("expected one replacement publication");
        };
        let group = replacement
            .uploads
            .iter()
            .map(|upload| [upload.coord.x, upload.coord.z])
            .collect::<Vec<_>>();
        assert_eq!(group.len(), 9);
        for [x, z] in REPLACED_CHUNKS {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let neighbor = [x + dx, z + dz];
                    let in_grid = neighbor.iter().all(|c| (-1..=1).contains(c));
                    assert!(
                        !in_grid || group.contains(&neighbor),
                        "missing {neighbor:?} for changed chunk [{x}, {z}]"
                    );
                }
            }
        }
    }

    #[test]
    fn replacement_and_corner_removal_in_one_advance_fit_the_chunk_capacity() {
        let mut showcase =
            TerrainShowcase::new(TerrainTiling::Voronoi, TerrainVariationProjections::All).unwrap();
        let initial = all_chunk_coordinates(&showcase.terrain).len();
        // A slow frame or a minimised window can make both steps due in the same call.
        let updates = showcase.due_updates(CORNER_REMOVAL_SECONDS + 1.0).unwrap();
        assert_eq!(updates.len(), 2);
        let uploads = updates
            .iter()
            .map(|update| update.uploads.len())
            .sum::<usize>();
        let needed = initial + uploads;
        assert!(
            needed <= TERRAIN_RESOURCE_CHUNK_CAPACITY as usize,
            "{needed} layers needed without reclaiming, capacity {TERRAIN_RESOURCE_CHUNK_CAPACITY}"
        );
    }

    #[test]
    fn occlusion_cubes_stay_on_the_ground_after_the_replacement() {
        let mut showcase =
            TerrainShowcase::new(TerrainTiling::Voronoi, TerrainVariationProjections::All).unwrap();
        let before = showcase.occlusion_cubes();
        showcase.due_updates(INITIAL_REPLACEMENT_SECONDS).unwrap();
        let after = showcase.occlusion_cubes();
        assert_eq!(before.len(), after.len());
        assert!(
            before
                .iter()
                .zip(&after)
                .any(|(old, new)| new.w_axis.y > old.w_axis.y + 1.0),
            "replacement must raise some cube"
        );
        for cube in &after {
            let position = cube.w_axis.truncate();
            let ground = height_meters(
                f64::from(position.x) + 128.0,
                f64::from(position.z) + 128.0,
                REPLACEMENT_REVISION,
            ) as f32;
            assert!((position.y - (ground + 1.8)).abs() < 1e-4);
        }
    }

    #[test]
    fn arrow_layer_looks_different_after_a_quarter_turn() {
        let layers = make_layers(TerrainTiling::Voronoi);
        assert_eq!(
            layers[ARROW_LAYER].variation,
            TerrainTileVariation::QuarterTurns
        );
        let size = TEXTURE_SIZE as usize;
        let albedo = &layers[ARROW_LAYER].albedo;
        let mut difference = 0.0_f32;
        for y in 0..size {
            for x in 0..size {
                let original = (y * size + x) * 4;
                let rotated = (x * size + (size - 1 - y)) * 4;
                for channel in 0..3 {
                    difference += (f32::from(albedo[original + channel])
                        - f32::from(albedo[rotated + channel]))
                    .abs();
                }
            }
        }
        let mean = difference / (size * size * 3) as f32;
        assert!(
            mean > 5.0,
            "quarter turn barely changes the arrow tile: {mean}"
        );
    }
}
