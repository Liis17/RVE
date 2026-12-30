//! CPU-side terrain validation, CDLOD selection, and material math.
//!
//! This module has no Vulkan or engine-terrain dependency. The renderer's GPU path consumes
//! these checked inputs; unit tests mirror the shader calculations below.
pub(crate) mod hierarchy;

use crate::resources::{upload_batch_capacity, upload_data_layout, upload_flush_required};
use crate::{DEFAULT_UPLOAD_BATCH_CAPACITY, Frustum, LocalBounds, RenderError};
use engine_core::position::{ViewOrigin, WorldPoint};
use std::collections::BTreeMap;

/// Side of a terrain chunk in cells.
pub const TERRAIN_CHUNK_CELLS: usize = 256;
/// Number of stored vertices on one side of a chunk.
pub const TERRAIN_CHUNK_VERTICES: usize = TERRAIN_CHUNK_CELLS + 1;
/// Height vertices include one border vertex on every side.
pub const TERRAIN_BORDERED_VERTICES: usize = TERRAIN_CHUNK_VERTICES + 2;
/// Number of terrain layer slots stored per chunk vertex.
pub const TERRAIN_PALETTE_SLOTS: usize = 8;
/// Maximum number of terrain layers in a description.
pub const MAX_TERRAIN_LAYERS: usize = 32;
/// Maximum number of chunk image-array layers allocated by one terrain.
pub const MAX_TERRAIN_CHUNKS: u32 = 1024;
/// Base jitter used by the 3×3 Voronoi search.
#[cfg(test)]
pub const TERRAIN_VORONOI_JITTER: f32 = 0.45;
/// Width of the Voronoi cell blend band, in cell units.
#[cfg(test)]
pub const TERRAIN_VORONOI_BLEND_WIDTH: f32 = 0.2;
/// Period of the terrain cell hash.
pub const TERRAIN_VORONOI_PERIOD: i32 = 256;
/// Cells between neighbouring vertices of a far chunk: the grid of CDLOD level 2.
pub const TERRAIN_FAR_STEP: usize = 4;
/// Number of far-chunk vertices on one side.
pub const TERRAIN_FAR_VERTICES: usize = TERRAIN_CHUNK_CELLS / TERRAIN_FAR_STEP + 1;
/// Finest level whose vertices a far chunk contains.
const FAR_MIN_LOD: u8 = TERRAIN_FAR_STEP.trailing_zeros() as u8;
/// Finest level of a full-chunk patch that shares an edge with a far chunk.
const FAR_EDGE_MIN_LOD: u8 = FAR_MIN_LOD - 1;
/// Default height-blend depth.
pub const DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH: f32 = 0.2;
/// Default slope threshold for triplanar sampling.
pub const DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD: f32 = 0.7;

const PATCH_CELLS: i32 = 16;
const MAX_LOD: u8 = 4;
const HEIGHT_VERTEX_COUNT: usize = TERRAIN_BORDERED_VERTICES * TERRAIN_BORDERED_VERTICES;
const WEIGHT_VERTEX_COUNT: usize = TERRAIN_CHUNK_VERTICES * TERRAIN_CHUNK_VERTICES;
const SRGB_DECODE_THRESHOLD: f32 = 0.04045;
#[cfg(test)]
const VORONOI_HASH_MASK: u32 = 255;

/// Identifier for a terrain resource owned by a renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerrainId(pub(crate) usize);

/// CPU description used to create a terrain resource.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainDesc<'a> {
    /// Horizontal distance between adjacent terrain vertices, in metres. Kept in `f64`: a distant
    /// index multiplies the rounding of a decimal step.
    pub cell_size: f64,
    /// Height represented by one stored quantum, in metres.
    pub height_step: f64,
    /// Fixed number of full chunk-array layers allocated for this terrain.
    pub chunk_capacity: u32,
    /// CDLOD distance for level zero, in metres.
    pub lod_base_distance: f32,
    /// Height-blend transition depth in normalized height units.
    pub height_blend_depth: f32,
    /// Start of the smooth transition to top-only triplanar sampling.
    pub triplanar_threshold: f32,
    /// Projections that apply Voronoi variation to layers with variation enabled.
    pub variation_projections: TerrainVariationProjections,
    /// Texture dimensions and layer maps. Every layer uses the same dimensions.
    pub layers: &'a [TerrainLayerDesc<'a>],
    /// Stable-id foliage schema; resource bindings are resolved separately.
    pub foliage_types: Vec<crate::terrain_foliage::FoliageType>,
    /// Coarse data of every chunk, drawn while the full chunk is not published. An empty list
    /// draws only published chunks; otherwise every published chunk must have a far record.
    pub far_chunks: &'a [TerrainFarChunkData<'a>],
}

impl Default for TerrainDesc<'_> {
    fn default() -> Self {
        Self {
            cell_size: 1.0,
            height_step: 1.0 / 64.0,
            chunk_capacity: 16,
            lod_base_distance: 2.5 * std::f32::consts::SQRT_2 * PATCH_CELLS as f32,
            height_blend_depth: DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH,
            triplanar_threshold: DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD,
            variation_projections: TerrainVariationProjections::All,
            layers: &[],
            foliage_types: Vec::new(),
            far_chunks: &[],
        }
    }
}

/// Complete chains for the three terrain arrays. A missing BC5 chain selects raw normals.
#[derive(Clone, Debug, PartialEq)]
pub struct CookedLayer {
    pub albedo: engine_assets::lit::LitTexture,
    pub normal: Option<engine_assets::lit::LitTexture>,
    pub height: engine_assets::lit::LitTexture,
    pub has_height: bool,
    pub mean: [f32; 4],
}

/// Index order matches the three material arrays in a terrain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainArrayRole {
    Albedo,
    Normal,
    Height,
}
impl TerrainArrayRole {
    pub(crate) const ALL: [Self; 3] = [Self::Albedo, Self::Normal, Self::Height];
}

/// A fallback request leaves the preview cursor on the same slice until its worker replies.
#[derive(Debug, PartialEq, Eq)]
pub enum TerrainPreviewStep {
    Uploaded,
    Complete,
    DecodeLayer {
        layer: usize,
        role: TerrainArrayRole,
    },
    DecodeCard(usize),
}

impl CookedLayer {
    pub(crate) fn chain(&self, role: TerrainArrayRole) -> Option<&engine_assets::lit::LitTexture> {
        [Some(&self.albedo), self.normal.as_ref(), Some(&self.height)][role as usize]
    }

    /// Build the same fallback chain for runtime uploads and background preview jobs.
    pub fn decode_slice(
        &self,
        role: TerrainArrayRole,
        normal: Option<&[u8]>,
    ) -> Result<Vec<u8>, crate::RenderError> {
        match role {
            TerrainArrayRole::Albedo => Ok(self.albedo.rgba()),
            TerrainArrayRole::Normal => {
                if let Some(t) = &self.normal {
                    return Ok(t.rgba());
                }
                let (w, h) = (self.albedo.width(), self.albedo.height());
                let neutral;
                let pixels = if let Some(pixels) = normal {
                    pixels
                } else {
                    neutral = [128, 128, 255, 255].repeat(w as usize * h as usize);
                    &neutral
                };
                Ok(crate::NormalMipChain::build(w, h, pixels)?.into_data())
            }
            TerrainArrayRole::Height => self
                .height
                .red()
                .ok_or_else(|| invalid_terrain("expected BC4 height chain")),
        }
    }
}

/// Texture maps and sampling parameters for one terrain layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainLayerDesc<'a> {
    pub cooked: Option<&'a CookedLayer>,
    /// Common width and height of this layer's maps.
    pub size: [u32; 2],
    /// sRGB RGBA8 albedo pixels, row-major from the top-left.
    pub albedo: &'a [u8],
    /// Optional linear RGBA8 tangent-space normal pixels.
    pub normal: Option<&'a [u8]>,
    /// Optional linear R8 height map.
    pub height: Option<&'a [u8]>,
    /// World metres covered by one texture repeat.
    pub tiling: f32,
    /// PBR roughness in [0, 1].
    pub roughness: f32,
    /// Per-cell offset and rotation policy.
    pub variation: TerrainTileVariation,
}

/// Per-layer variation applied to repeated terrain textures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainTileVariation {
    /// Ordinary texture repeat without cell hashing.
    Off,
    /// Random cell offset with no rotation.
    Offset,
    /// Random offset and an exact quarter-turn rotation.
    QuarterTurns,
    /// Random offset and a free rotation.
    #[default]
    Free,
}

/// Projections that apply Voronoi variation to terrain layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainVariationProjections {
    /// Voronoi variation in all three triplanar projections.
    #[default]
    All,
    /// Voronoi variation only in the top (xz) projection; side projections tile plainly.
    TopOnly,
}

/// Chunk heights and eight-slot weight maps supplied to the renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainChunkData<'a> {
    /// Absolute height quanta in a 259×259 row-major grid, including the border.
    pub heights_q: &'a [i32],
    /// Layer indices for weight slots; unused slots contain u8::MAX.
    pub palette: [u8; TERRAIN_PALETTE_SLOTS],
    /// Two RGBA8 maps, one texel per 257×257 chunk vertex.
    pub weights: [&'a [u8]; 2],
    /// Row-major RG8 [stable type id, density], 256 squared cells.
    pub foliage: &'a [[u8; 2]],
}

/// Coarse 65×65 data of one chunk: every fourth vertex of the full chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainFarChunkData<'a> {
    /// Chunk coordinate.
    pub coord: [i32; 2],
    /// Height quantum added to every stored height.
    pub base: i32,
    /// Row-major height quanta above `base`.
    pub heights: &'a [u16],
    /// Signed normalized x and z of the full-resolution vertex normals.
    pub normals: &'a [[i8; 2]],
    /// Layer indices for weight slots; unused slots contain u8::MAX.
    pub palette: [u8; TERRAIN_PALETTE_SLOTS],
    /// Eight layer weights per vertex, summing to 255.
    pub weights: &'a [[u8; TERRAIN_PALETTE_SLOTS]],
}

/// A terrain instance submitted with a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainFrame {
    /// Receiver layer index (0..32).
    pub layer: u8,
    pub compressed_preview: bool,
    /// Renderer-owned terrain identifier.
    pub id: TerrainId,
    /// Exact world translation of the terrain grid.
    pub origin: WorldPoint,
    /// Whether the terrain participates in shadow passes.
    pub casts_shadow: bool,
}

pub(crate) fn validate_terrain_frames(
    frames: &[TerrainFrame],
    mut is_valid_id: impl FnMut(TerrainId) -> bool,
) -> Result<(), RenderError> {
    for frame in frames {
        if !frame.origin.to_meters().into_iter().all(f64::is_finite) {
            return Err(RenderError::InvalidConfig("terrain origin must be finite"));
        }
        if !is_valid_id(frame.id) {
            return Err(RenderError::InvalidConfig(
                "TerrainId does not belong to renderer",
            ));
        }
    }
    Ok(())
}

/// Validates the CPU-visible terrain descriptor before resource allocation.
pub(crate) fn validate_terrain_desc(desc: &TerrainDesc<'_>) -> Result<(), RenderError> {
    let cell_size = desc.cell_size as f32;
    if !cell_size.is_finite() || cell_size <= 0.0 {
        return Err(invalid_terrain("cell_size must be finite and positive"));
    }
    if !desc.height_step.is_finite()
        || desc.height_step <= 0.0
        || !(desc.height_step as f32).is_finite()
        || desc.height_step as f32 <= 0.0
    {
        return Err(invalid_terrain(
            "height_step must be finite and positive in f32",
        ));
    }
    if desc.chunk_capacity == 0 || desc.chunk_capacity > MAX_TERRAIN_CHUNKS {
        return Err(invalid_terrain("chunk_capacity must be in 1..=1024"));
    }
    let min_distance = 2.5 * std::f32::consts::SQRT_2 * PATCH_CELLS as f32 * cell_size;
    if !desc.lod_base_distance.is_finite()
        || desc.lod_base_distance < min_distance
        || !(desc.lod_base_distance * (1_u32 << MAX_LOD) as f32).is_finite()
    {
        return Err(invalid_terrain(
            "lod_base_distance is below the crack-free CDLOD minimum or overflows",
        ));
    }
    if !desc.height_blend_depth.is_finite()
        || !(0.0..=1.0).contains(&desc.height_blend_depth)
        || desc.height_blend_depth == 0.0
    {
        return Err(invalid_terrain("height_blend_depth must be in (0, 1]"));
    }
    if !desc.triplanar_threshold.is_finite() || !(0.0..=1.0).contains(&desc.triplanar_threshold) {
        return Err(invalid_terrain("triplanar_threshold must be in [0, 1]"));
    }
    if !(1..=MAX_TERRAIN_LAYERS).contains(&desc.layers.len()) {
        return Err(invalid_terrain("terrain must contain 1..=32 layers"));
    }

    let mut ids = [false; 255];
    for t in &desc.foliage_types {
        if t.id == 255 || ids[t.id as usize] {
            return Err(invalid_terrain("invalid or duplicate foliage id"));
        }
        ids[t.id as usize] = true;
        crate::terrain_foliage::validate_type(t)?;
    }
    let mut common_size = None;
    for layer in desc.layers {
        if layer.size.contains(&0) {
            return Err(invalid_terrain("layer texture dimensions must be positive"));
        }
        if common_size.is_some_and(|size| size != layer.size) {
            return Err(invalid_terrain(
                "all terrain layer maps must have the same size",
            ));
        }
        common_size = Some(layer.size);
        let pixels = (layer.size[0] as usize)
            .checked_mul(layer.size[1] as usize)
            .ok_or_else(|| invalid_terrain("layer texture dimensions overflow"))?;
        let rgba_bytes = pixels
            .checked_mul(4)
            .ok_or_else(|| invalid_terrain("layer RGBA byte count overflows"))?;
        if layer.cooked.map(|m| m.normal.is_some())
            != desc.layers[0].cooked.map(|m| m.normal.is_some())
        {
            return Err(invalid_terrain("inconsistent terrain array encoding"));
        }
        if let Some(c) = layer.cooked {
            use engine_assets::lit::LitMap;
            for (map, t) in [
                (LitMap::Base, Some(&c.albedo)),
                (LitMap::Normal, c.normal.as_ref()),
                (LitMap::Occlusion, Some(&c.height)),
            ] {
                if t.is_some_and(|t| {
                    [t.width(), t.height()] != layer.size || t.map().vk_format() != map.vk_format()
                }) {
                    return Err(invalid_terrain("invalid cooked terrain layer"));
                }
            }
        } else if layer.albedo.len() != rgba_bytes {
            return Err(invalid_terrain(
                "albedo must contain size.width * size.height RGBA8 bytes",
            ));
        }
        if layer
            .normal
            .is_some_and(|pixels| pixels.len() != rgba_bytes)
        {
            return Err(invalid_terrain(
                "normal map must contain the layer's RGBA8 size",
            ));
        }
        if layer
            .height
            .is_some_and(|pixels| pixels.len() != pixels_len(layer.size))
        {
            return Err(invalid_terrain(
                "height map must contain one R8 value per texel",
            ));
        }
        if !layer.tiling.is_finite() || layer.tiling <= 0.0 {
            return Err(invalid_terrain("layer tiling must be finite and positive"));
        }
        if !layer.roughness.is_finite() || !(0.0..=1.0).contains(&layer.roughness) {
            return Err(invalid_terrain("layer roughness must be in [0, 1]"));
        }
    }
    validate_far_chunks(desc)
}

fn validate_far_chunks(desc: &TerrainDesc<'_>) -> Result<(), RenderError> {
    const VERTICES: usize = TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES;
    if desc.far_chunks.len() > MAX_TERRAIN_CHUNKS as usize {
        return Err(invalid_terrain(
            "terrain must contain at most 1024 far chunks",
        ));
    }
    let mut coordinates = std::collections::BTreeSet::new();
    for chunk in desc.far_chunks {
        validate_chunk_coord(chunk.coord)?;
        if !coordinates.insert(chunk.coord) {
            return Err(invalid_terrain("far chunk coordinate is repeated"));
        }
        if chunk.heights.len() != VERTICES
            || chunk.normals.len() != VERTICES
            || chunk.weights.len() != VERTICES
        {
            return Err(invalid_terrain("far chunk must contain 65 * 65 vertices"));
        }
        validate_palette(desc.layers.len(), &chunk.palette)?;
        validate_far_height(chunk.base, desc.height_step as f32)?;
        for weights in chunk.weights {
            validate_weights(&chunk.palette, weights.iter().copied())?;
        }
    }
    Ok(())
}

/// Device-independent upload checks. Legacy chunks include the one-vertex halo
/// in their range and have an additional base for the decimated grid.
pub fn validate_terrain_chunk_bounds(
    coord: [i32; 2],
    height_step: f32,
    range: [i32; 2],
    legacy_far_base: Option<i32>,
) -> Result<(), RenderError> {
    validate_chunk_coord(coord)?;
    if let Some(base) = legacy_far_base {
        validate_far_height(base, height_step)?;
    }
    validate_full_height(range, height_step)
}

fn validate_far_height(base: i32, height_step: f32) -> Result<(), RenderError> {
    let max_q = i64::from(base) + i64::from(u16::MAX);
    if i32::try_from(max_q).is_err()
        || !(base as f32 * height_step).is_finite()
        || !(max_q as f32 * height_step).is_finite()
    {
        return Err(invalid_terrain(
            "quantized far chunk height is not finite in f32",
        ));
    }
    Ok(())
}

fn validate_full_height([min_q, max_q]: [i32; 2], height_step: f32) -> Result<(), RenderError> {
    if min_q > max_q || i64::from(max_q) - i64::from(min_q) > u16::MAX as i64 {
        return Err(invalid_terrain("chunk height span exceeds 65535 quanta"));
    }
    if !(min_q as f32 * height_step).is_finite() || !(max_q as f32 * height_step).is_finite() {
        return Err(invalid_terrain(
            "quantized chunk height is not finite in f32",
        ));
    }

    Ok(())
}

fn validate_chunk_coord(coord: [i32; 2]) -> Result<(), RenderError> {
    if coord.into_iter().any(|value| value.unsigned_abs() > 32_767) {
        return Err(invalid_terrain(
            "chunk coordinate exceeds the exact 24-bit vertex range",
        ));
    }
    Ok(())
}

pub(crate) fn validate_palette(
    layer_count: usize,
    palette: &[u8; TERRAIN_PALETTE_SLOTS],
) -> Result<(), RenderError> {
    let mut used = [false; MAX_TERRAIN_LAYERS];
    for layer in palette.iter().copied().filter(|layer| *layer != u8::MAX) {
        let layer = layer as usize;
        if layer >= layer_count {
            return Err(invalid_terrain(
                "palette references a layer outside the description",
            ));
        }
        if used[layer] {
            return Err(invalid_terrain("palette contains a repeated layer"));
        }
        used[layer] = true;
    }
    Ok(())
}

pub(crate) fn validate_weights(
    palette: &[u8; TERRAIN_PALETTE_SLOTS],
    weights: impl Iterator<Item = u8>,
) -> Result<(), RenderError> {
    let mut sum = 0_u16;
    for (slot, value) in weights.enumerate() {
        if palette[slot] == u8::MAX && value != 0 {
            return Err(invalid_terrain("empty palette slots must have zero weight"));
        }
        sum += u16::from(value);
    }
    if sum != 255 {
        return Err(invalid_terrain(
            "weights at every chunk vertex must sum to 255",
        ));
    }
    Ok(())
}

fn pixels_len(size: [u32; 2]) -> usize {
    (size[0] as usize).saturating_mul(size[1] as usize)
}

fn invalid_terrain(message: impl Into<String>) -> RenderError {
    RenderError::InvalidTerrain(message.into())
}

pub(crate) fn validate_chunk_group_parts(
    layer_count: usize,
    height_step: f32,
    hierarchy: bool,
    chunks: &[([i32; 2], TerrainChunkData<'_>)],
) -> Result<(), RenderError> {
    let mut coordinates = std::collections::BTreeSet::new();
    for (coord, chunk) in chunks {
        if !coordinates.insert(*coord) {
            return Err(invalid_terrain(
                "chunk group contains a duplicate coordinate",
            ));
        }

        validate_chunk_parts(layer_count, height_step, hierarchy, *coord, chunk)?;
    }
    Ok(())
}

fn validate_chunk_parts(
    layer_count: usize,
    height_step: f32,
    hierarchy: bool,
    coord: [i32; 2],
    chunk: &TerrainChunkData<'_>,
) -> Result<(), RenderError> {
    validate_chunk_coord(coord)?;
    if chunk.heights_q.len() != HEIGHT_VERTEX_COUNT {
        return Err(invalid_terrain("heights_q must contain 259 * 259 values"));
    }
    if chunk.foliage.len() != TERRAIN_CHUNK_CELLS * TERRAIN_CHUNK_CELLS {
        return Err(invalid_terrain(
            "foliage must contain 256 squared RG8 cells",
        ));
    }
    let expected_weights = WEIGHT_VERTEX_COUNT * 4;
    if chunk
        .weights
        .iter()
        .any(|map| map.len() != expected_weights)
    {
        return Err(invalid_terrain(
            "each weight map must contain 257 * 257 RGBA8 values",
        ));
    }
    validate_palette(layer_count, &chunk.palette)?;
    let [min_q, max_q] = chunk_height_span(chunk.heights_q, hierarchy);
    validate_full_height([min_q, max_q], height_step)?;

    for (first, second) in chunk.weights[0]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(chunk.weights[1].as_chunks::<4>().0.iter())
    {
        validate_weights(&chunk.palette, first.iter().chain(second).copied())?;
    }
    Ok(())
}

#[cfg(test)]
fn validate_chunk_parts_reference(
    layer_count: usize,
    height_step: f32,
    coord: [i32; 2],
    chunk: &TerrainChunkData<'_>,
) -> Result<(), RenderError> {
    if coord.into_iter().any(|value| value.unsigned_abs() > 32_767) {
        return Err(invalid_terrain(
            "chunk coordinate exceeds the exact 24-bit vertex range",
        ));
    }
    if chunk.heights_q.len() != HEIGHT_VERTEX_COUNT {
        return Err(invalid_terrain("heights_q must contain 259 * 259 values"));
    }
    let expected_weights = WEIGHT_VERTEX_COUNT * 4;
    if chunk
        .weights
        .iter()
        .any(|map| map.len() != expected_weights)
    {
        return Err(invalid_terrain(
            "each weight map must contain 257 * 257 RGBA8 values",
        ));
    }
    let mut used = [false; MAX_TERRAIN_LAYERS];
    for layer in chunk
        .palette
        .iter()
        .copied()
        .filter(|layer| *layer != u8::MAX)
    {
        let layer = layer as usize;
        if layer >= layer_count {
            return Err(invalid_terrain(
                "palette references a layer outside the description",
            ));
        }
        if used[layer] {
            return Err(invalid_terrain("palette contains a repeated layer"));
        }
        used[layer] = true;
    }
    let min_q = *chunk.heights_q.iter().min().expect("length checked");
    let max_q = *chunk.heights_q.iter().max().expect("length checked");
    if i64::from(max_q) - i64::from(min_q) > u16::MAX as i64 {
        return Err(invalid_terrain("chunk height span exceeds 65535 quanta"));
    }
    if !(min_q as f32 * height_step).is_finite() || !(max_q as f32 * height_step).is_finite() {
        return Err(invalid_terrain(
            "quantized chunk height is not finite in f32",
        ));
    }

    for vertex in 0..WEIGHT_VERTEX_COUNT {
        let mut sum = 0_u16;
        for slot in 0..TERRAIN_PALETTE_SLOTS {
            let value = chunk.weights[slot / 4][vertex * 4 + slot % 4];
            if chunk.palette[slot] == u8::MAX && value != 0 {
                return Err(invalid_terrain("empty palette slots must have zero weight"));
            }
            sum += u16::from(value);
        }
        if sum != 255 {
            return Err(invalid_terrain(
                "weights at every chunk vertex must sum to 255",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
fn validate_chunk(
    desc: &TerrainDesc<'_>,
    coord: [i32; 2],
    chunk: &TerrainChunkData<'_>,
) -> Result<(), RenderError> {
    validate_chunk_parts(
        desc.layers.len(),
        desc.height_step as f32,
        false,
        coord,
        chunk,
    )
}

/// Hierarchy halos are i32 inputs to normal generation only. Legacy
/// resources retain their original base and span over the entire border.
pub(crate) fn chunk_height_span(q: &[i32], hierarchy: bool) -> [i32; 2] {
    let border = usize::from(hierarchy);
    let side = TERRAIN_BORDERED_VERTICES;
    q[border * side..q.len() - border * side]
        .chunks_exact(side)
        .flat_map(|row| &row[border..side - border])
        .fold([i32::MAX, i32::MIN], |[lo, hi], &v| [lo.min(v), hi.max(v)])
}

#[cfg(test)]
/// Returns the minimum height quantum, used as the per-chunk base.
pub(crate) fn chunk_base(heights_q: &[i32]) -> Option<i32> {
    heights_q.iter().copied().min()
}

/// Minimum and maximum absolute height quanta for a rectangular chunk node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerrainHeightRange {
    pub min_q: i32,
    pub max_q: i32,
}

/// Height extrema for every patch footprint that CDLOD can select in one chunk.
#[derive(Clone, Debug)]
pub(crate) struct TerrainHeightPyramid {
    levels: [Vec<TerrainHeightRange>; 6],
}

pub(crate) fn terrain_height_pyramid(heights_q: &[i32]) -> Option<TerrainHeightPyramid> {
    if heights_q.len() != HEIGHT_VERTEX_COUNT {
        return None;
    }
    let mut levels: [Vec<TerrainHeightRange>; 6] = std::array::from_fn(|_| Vec::new());
    for z in 0..32 {
        for x in 0..32 {
            let mut min_q = i32::MAX;
            let mut max_q = i32::MIN;
            for local_z in z * 8..=z * 8 + 8 {
                let row = (local_z + 1) * TERRAIN_BORDERED_VERTICES;
                for local_x in x * 8..=x * 8 + 8 {
                    let q = heights_q[row + local_x + 1];
                    min_q = min_q.min(q);
                    max_q = max_q.max(q);
                }
            }
            levels[0].push(TerrainHeightRange { min_q, max_q });
        }
    }
    fill_height_pyramid(&mut levels, 0);
    Some(TerrainHeightPyramid { levels })
}

/// Pyramid of a far chunk: only the footprints of CDLOD levels 2 and above, which are the only
/// ones a far chunk is drawn with.
pub(crate) fn terrain_far_height_pyramid(
    base: i32,
    heights: &[u16],
) -> Option<TerrainHeightPyramid> {
    if heights.len() != TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES {
        return None;
    }
    // Quarter of a level-2 patch: 32 cells, 8 far cells.
    const FIRST: usize = 2;
    let mut levels: [Vec<TerrainHeightRange>; 6] = std::array::from_fn(|_| Vec::new());
    for z in 0..8 {
        for x in 0..8 {
            let (mut min, mut max) = (u16::MAX, u16::MIN);
            for row in z * 8..=z * 8 + 8 {
                let start = row * TERRAIN_FAR_VERTICES + x * 8;
                for &value in &heights[start..=start + 8] {
                    min = min.min(value);
                    max = max.max(value);
                }
            }
            levels[FIRST].push(TerrainHeightRange {
                min_q: base + i32::from(min),
                max_q: base + i32::from(max),
            });
        }
    }
    fill_height_pyramid(&mut levels, FIRST);
    Some(TerrainHeightPyramid { levels })
}

/// Fills the levels above `first` from its complete tile grid.
fn fill_height_pyramid(levels: &mut [Vec<TerrainHeightRange>; 6], first: usize) {
    for level in first + 1..levels.len() {
        let child_width = 32 >> (level - 1);
        let width = child_width / 2;
        for z in 0..width {
            for x in 0..width {
                let children = [
                    levels[level - 1][z * 2 * child_width + x * 2],
                    levels[level - 1][z * 2 * child_width + x * 2 + 1],
                    levels[level - 1][(z * 2 + 1) * child_width + x * 2],
                    levels[level - 1][(z * 2 + 1) * child_width + x * 2 + 1],
                ];
                levels[level].push(children[1..].iter().fold(children[0], |range, child| {
                    TerrainHeightRange {
                        min_q: range.min_q.min(child.min_q),
                        max_q: range.max_q.max(child.max_q),
                    }
                }));
            }
        }
    }
}

impl TerrainHeightPyramid {
    pub(crate) fn memory_bytes(&self) -> usize {
        self.levels.iter().fold(0usize, |bytes, level| {
            bytes.saturating_add(
                level
                    .capacity()
                    .saturating_mul(size_of::<TerrainHeightRange>()),
            )
        })
    }

    /// Row-major ranges of the 8x8 tiles of 32 cells, shared edges included.
    pub(crate) fn tile_ranges(&self) -> &[TerrainHeightRange] {
        &self.levels[2]
    }

    fn node_range(&self, coord: [i32; 2], patch: TerrainPatch) -> Option<TerrainHeightRange> {
        if patch.side < 8
            || patch.side > TERRAIN_CHUNK_CELLS as u32
            || !patch.side.is_power_of_two()
        {
            return None;
        }
        let level = usize::try_from(patch.side.trailing_zeros().checked_sub(3)?).ok()?;
        let width = (TERRAIN_CHUNK_CELLS as u32 / patch.side) as usize;
        let chunk_x = coord[0].checked_mul(TERRAIN_CHUNK_CELLS as i32)?;
        let chunk_z = coord[1].checked_mul(TERRAIN_CHUNK_CELLS as i32)?;
        let x = usize::try_from(patch.x0.checked_sub(chunk_x)?).ok()?;
        let z = usize::try_from(patch.z0.checked_sub(chunk_z)?).ok()?;
        if x % patch.side as usize != 0 || z % patch.side as usize != 0 {
            return None;
        }
        let x = x / patch.side as usize;
        let z = z / patch.side as usize;
        if x >= width || z >= width {
            return None;
        }
        self.levels.get(level)?.get(z * width + x).copied()
    }
}

/// Finds the source height range for a patch footprint, including all source vertices.
#[cfg(test)]
fn node_height_range(
    heights_q: &[i32],
    chunk_coord: [i32; 2],
    patch: TerrainPatch,
) -> Option<TerrainHeightRange> {
    if heights_q.len() != HEIGHT_VERTEX_COUNT {
        return None;
    }
    let chunk_x = chunk_coord[0].checked_mul(TERRAIN_CHUNK_CELLS as i32)?;
    let chunk_z = chunk_coord[1].checked_mul(TERRAIN_CHUNK_CELLS as i32)?;
    let x0 = usize::try_from(patch.x0.checked_sub(chunk_x)?).ok()?;
    let z0 = usize::try_from(patch.z0.checked_sub(chunk_z)?).ok()?;
    let x1 = x0.checked_add(patch.side as usize)?;
    let z1 = z0.checked_add(patch.side as usize)?;
    if x1 > TERRAIN_CHUNK_CELLS || z1 > TERRAIN_CHUNK_CELLS {
        return None;
    }
    let mut min_q = i32::MAX;
    let mut max_q = i32::MIN;
    for z in z0..=z1 {
        let row = (z + 1) * TERRAIN_BORDERED_VERTICES;
        for x in x0..=x1 {
            let q = heights_q[row + x + 1];
            min_q = min_q.min(q);
            max_q = max_q.max(q);
        }
    }
    Some(TerrainHeightRange { min_q, max_q })
}

/// Computes central-difference normals for the 257×257 interior vertices.
pub(crate) fn terrain_normals(
    heights_q: &[i32],
    cell_size: f32,
    height_step: f64,
) -> Result<Vec<[f32; 3]>, RenderError> {
    if heights_q.len() != HEIGHT_VERTEX_COUNT {
        return Err(invalid_terrain(
            "normal input must contain 259 * 259 heights",
        ));
    }
    if !cell_size.is_finite()
        || cell_size <= 0.0
        || !height_step.is_finite()
        || height_step <= 0.0
        || !(height_step as f32).is_finite()
        || height_step as f32 <= 0.0
    {
        return Err(invalid_terrain(
            "normal spacing must be finite and positive",
        ));
    }
    let scale = height_step / (2.0 * cell_size as f64);
    let mut normals = Vec::with_capacity(WEIGHT_VERTEX_COUNT);
    for z in 0..TERRAIN_CHUNK_VERTICES {
        for x in 0..TERRAIN_CHUNK_VERTICES {
            let source_x = x + 1;
            let source_z = z + 1;
            let row = source_z * TERRAIN_BORDERED_VERTICES;
            let dx = (i64::from(heights_q[row + source_x + 1])
                - i64::from(heights_q[row + source_x - 1])) as f64
                * scale;
            let dz = (i64::from(heights_q[row + TERRAIN_BORDERED_VERTICES + source_x])
                - i64::from(heights_q[row - TERRAIN_BORDERED_VERTICES + source_x]))
                as f64
                * scale;
            let length = (dx * dx + 1.0 + dz * dz).sqrt();
            normals.push([
                (-dx / length) as f32,
                (1.0 / length) as f32,
                (-dz / length) as f32,
            ]);
        }
    }
    Ok(normals)
}

/// A selected full patch or one quarter of a patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TerrainPatchKind {
    Full,
    Quarter(u8),
}

/// One CDLOD leaf in global cell coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TerrainPatch {
    pub coord: [i32; 2],
    pub level: u8,
    pub kind: TerrainPatchKind,
    pub x0: i32,
    pub z0: i32,
    pub side: u32,
    pub edge_modes: u32,
}

impl TerrainPatch {
    pub fn x1(self) -> i32 {
        self.x0 + self.side as i32
    }

    pub fn z1(self) -> i32 {
        self.z0 + self.side as i32
    }

    #[cfg(test)]
    fn grid_width(self) -> u8 {
        match self.kind {
            TerrainPatchKind::Full => 16,
            TerrainPatchKind::Quarter(_) => 8,
        }
    }

    fn edge_segment_count(self) -> u8 {
        match self.kind {
            TerrainPatchKind::Full => 4,
            TerrainPatchKind::Quarter(_) => 2,
        }
    }
}

/// Terrain grid placed in one view. `base` is the view position of the grid node `anchor`: cell x,
/// height step, cell z. Every index is reduced to the anchor as an integer, so distant indices and
/// a distant grid origin never cancel each other in `f32`. The GPU repeats the same formula.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainOrigin {
    pub base: [f32; 3],
    pub anchor: [i32; 3],
}

impl From<[f32; 3]> for TerrainOrigin {
    fn from(base: [f32; 3]) -> Self {
        Self {
            base,
            anchor: [0; 3],
        }
    }
}

impl TerrainOrigin {
    /// Anchors the grid near `eye`. The anchor moves in whole chunks and depends on nothing but the
    /// instance and the view, so all patches, passes and foliage of the view share it. `None` means
    /// that the grid has no exact position and the view skips it.
    pub(crate) fn new(
        position: WorldPoint,
        view: ViewOrigin,
        eye: [f32; 3],
        cell_size: f64,
        height_step: f64,
    ) -> Option<Self> {
        if view == ViewOrigin::Absolute {
            return position.in_view(view).map(Self::from);
        }
        let origin = position.relative_to(view)?;
        let steps = [cell_size, height_step, cell_size];
        let grain = [
            TERRAIN_CHUNK_CELLS as f64,
            1024.0,
            TERRAIN_CHUNK_CELLS as f64,
        ];
        // Horizontally far beyond any terrain index, and the difference with an index still fits
        // i32. Heights take every i32; their difference is split in `steps` and in the shaders.
        const LIMIT: f64 = (1 << 29) as f64;
        const HEIGHT: [f64; 2] = [i32::MIN as f64, i32::MAX as f64 - 1023.0];
        let limits = [[-LIMIT, LIMIT], HEIGHT, [-LIMIT, LIMIT]];
        let anchor: [i32; 3] = std::array::from_fn(|axis| {
            let node = (f64::from(eye[axis]) - origin[axis]) / steps[axis];
            let [low, high] = limits[axis];
            ((node / grain[axis]).round() * grain[axis]).clamp(low, high) as i32
        });
        Some(Self {
            base: std::array::from_fn(|axis| {
                (origin[axis] + f64::from(anchor[axis]) * steps[axis]) as f32
            }),
            anchor,
        })
    }

    /// Coordinate of the grid node `index` along `axis`.
    pub(crate) fn at(self, axis: usize, index: i32, step: f32) -> f32 {
        self.base[axis] + self.steps(axis, index) * step
    }

    /// Whole steps from the anchor to `index`.
    pub(crate) fn steps(self, axis: usize, index: i32) -> f32 {
        (i64::from(index) - i64::from(self.anchor[axis])) as f32
    }
}

/// Camera and terrain coordinates needed by CDLOD selection and morph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainView {
    pub camera: [f32; 3],
    pub origin: TerrainOrigin,
    pub cell_size: f32,
    pub lod_base_distance: f32,
    pub height_step: f32,
    pub height_above_terrain: f32,
}

/// A chunk to select and the finest CDLOD levels its data and neighbours allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerrainChunkLod {
    coord: [i32; 2],
    far: bool,
    /// Far neighbours of a full chunk: west, east, north, south.
    far_edges: [bool; 4],
}

impl From<[i32; 2]> for TerrainChunkLod {
    fn from(coord: [i32; 2]) -> Self {
        Self {
            coord,
            far: false,
            far_edges: [false; 4],
        }
    }
}

impl TerrainChunkLod {
    /// `is_far` reports chunks that exist but are drawn from far data.
    pub(crate) fn new(coord: [i32; 2], is_far: impl Fn([i32; 2]) -> bool) -> Self {
        let far = is_far(coord);
        let [x, z] = coord;
        let far_edges = [[x - 1, z], [x + 1, z], [x, z - 1], [x, z + 1]]
            .map(|neighbour| !far && is_far(neighbour));
        Self {
            coord,
            far,
            far_edges,
        }
    }

    /// Finest level of a node. Far patches need vertices on the 4-cell grid, and a full patch on a
    /// far edge stays within one level of it, so the ordinary edge morph closes the seam.
    fn min_level(&self, origin: [i32; 2], side: u32) -> u8 {
        if self.far {
            return FAR_MIN_LOD;
        }
        let cells = TERRAIN_CHUNK_CELLS as i32;
        let local = [
            origin[0] - self.coord[0] * cells,
            origin[1] - self.coord[1] * cells,
        ];
        let side = side as i32;
        let touches = [
            local[0] == 0,
            local[0] + side == cells,
            local[1] == 0,
            local[1] + side == cells,
        ];
        if (0..4).any(|edge| touches[edge] && self.far_edges[edge]) {
            FAR_EDGE_MIN_LOD
        } else {
            0
        }
    }
}

fn select_terrain_patches_for_coordinates(
    chunks: impl IntoIterator<Item = impl Into<TerrainChunkLod>>,
    view: TerrainView,
    leaves: &mut Vec<TerrainPatch>,
) {
    if !view.camera.into_iter().all(f32::is_finite)
        || !view.origin.base.into_iter().all(f32::is_finite)
        || !view.cell_size.is_finite()
        || view.cell_size <= 0.0
        || !view.lod_base_distance.is_finite()
        || view.lod_base_distance <= 0.0
        || !view.height_above_terrain.is_finite()
    {
        leaves.clear();
        return;
    }
    let h_cam = view.height_above_terrain.max(0.0);
    leaves.clear();
    for chunk in chunks {
        let chunk: TerrainChunkLod = chunk.into();
        let x0 = chunk.coord[0] * TERRAIN_CHUNK_CELLS as i32;
        let z0 = chunk.coord[1] * TERRAIN_CHUNK_CELLS as i32;
        select_node(
            &chunk,
            [x0, z0],
            TERRAIN_CHUNK_CELLS as u32,
            MAX_LOD,
            view,
            h_cam,
            leaves,
        );
    }
    leaves.sort();
}

fn select_node(
    chunk: &TerrainChunkLod,
    origin: [i32; 2],
    side: u32,
    level: u8,
    view: TerrainView,
    h_cam: f32,
    leaves: &mut Vec<TerrainPatch>,
) {
    let coord = chunk.coord;
    if level <= chunk.min_level(origin, side)
        || node_min_distance(origin[0], origin[1], side, view, h_cam)
            >= view.lod_base_distance * (1_u32 << (level - 1)) as f32
    {
        leaves.push(TerrainPatch {
            coord,
            level,
            kind: TerrainPatchKind::Full,
            x0: origin[0],
            z0: origin[1],
            side,
            edge_modes: 0,
        });
        return;
    }

    let child_side = side / 2;
    for quadrant in 0..4_u8 {
        let child_x = origin[0] + i32::from(quadrant & 1) * child_side as i32;
        let child_z = origin[1] + i32::from(quadrant >> 1) * child_side as i32;
        if node_min_distance(child_x, child_z, child_side, view, h_cam)
            >= view.lod_base_distance * (1_u32 << (level - 1)) as f32
        {
            leaves.push(TerrainPatch {
                coord,
                level,
                kind: TerrainPatchKind::Quarter(quadrant),
                x0: child_x,
                z0: child_z,
                side: child_side,
                edge_modes: 0,
            });
        } else {
            select_node(
                chunk,
                [child_x, child_z],
                child_side,
                level - 1,
                view,
                h_cam,
                leaves,
            );
        }
    }
}

fn node_min_distance(x0_cell: i32, z0_cell: i32, side: u32, view: TerrainView, h_cam: f32) -> f32 {
    let x0 = view.origin.at(0, x0_cell, view.cell_size);
    let x1 = view.origin.at(0, x0_cell + side as i32, view.cell_size);
    let z0 = view.origin.at(2, z0_cell, view.cell_size);
    let z1 = view.origin.at(2, z0_cell + side as i32, view.cell_size);
    let dx = if view.camera[0] < x0 {
        x0 - view.camera[0]
    } else if view.camera[0] > x1 {
        view.camera[0] - x1
    } else {
        0.0
    };
    let dz = if view.camera[2] < z0 {
        z0 - view.camera[2]
    } else if view.camera[2] > z1 {
        view.camera[2] - z1
    } else {
        0.0
    };
    (dx * dx + dz * dz + h_cam * h_cam).sqrt()
}

/// Refines leaves until edge-neighbours differ by no more than one LOD level.
pub(crate) fn balance_terrain_patches(leaves: &mut Vec<TerrainPatch>) {
    loop {
        leaves.sort();
        let mut split = None;
        'pairs: for left in 0..leaves.len() {
            for right in left + 1..leaves.len() {
                if !patches_share_edge(leaves[left], leaves[right]) {
                    continue;
                }
                if leaves[left].level.abs_diff(leaves[right].level) > 1 {
                    split = Some(if leaves[left].level > leaves[right].level {
                        left
                    } else {
                        right
                    });
                    break 'pairs;
                }
            }
        }
        let Some(index) = split else { break };
        let coarse = leaves.remove(index);
        if coarse.level == 0 {
            leaves.push(coarse);
            break;
        }
        let child_level = coarse.level - 1;
        let child_side = coarse.side / 2;
        for quadrant in 0..4_u8 {
            let x0 = coarse.x0 + i32::from(quadrant & 1) * child_side as i32;
            let z0 = coarse.z0 + i32::from(quadrant >> 1) * child_side as i32;
            let kind = match coarse.kind {
                TerrainPatchKind::Full => TerrainPatchKind::Full,
                TerrainPatchKind::Quarter(_) => TerrainPatchKind::Quarter(quadrant),
            };
            leaves.push(TerrainPatch {
                coord: coarse.coord,
                level: child_level,
                kind,
                x0,
                z0,
                side: child_side,
                edge_modes: 0,
            });
        }
    }
    leaves.sort();
}

/// Assigns the symmetric 2-bit-per-segment edge modes after selection and balancing.
pub(crate) fn assign_terrain_edge_modes(leaves: &mut [TerrainPatch]) {
    for patch in leaves.iter_mut() {
        patch.edge_modes = 0;
    }
    for left in 0..leaves.len() {
        for right in left + 1..leaves.len() {
            let Some((left_edge, right_edge, start, end)) =
                edge_overlap(leaves[left], leaves[right])
            else {
                continue;
            };
            let left_mode = mode_for_levels(leaves[left].level, leaves[right].level);
            let right_mode = mode_for_levels(leaves[right].level, leaves[left].level);
            for segment in 0..leaves[left].edge_segment_count() {
                if segment_overlaps(leaves[left], left_edge, segment, start, end) {
                    set_edge_mode(&mut leaves[left], left_edge, segment, left_mode);
                }
            }
            for segment in 0..leaves[right].edge_segment_count() {
                if segment_overlaps(leaves[right], right_edge, segment, start, end) {
                    set_edge_mode(&mut leaves[right], right_edge, segment, right_mode);
                }
            }
        }
    }
}

/// Selects, balances, and assigns edge modes using the production chunk coordinates.
pub(crate) fn prepare_terrain_patches(
    chunks: impl IntoIterator<Item = impl Into<TerrainChunkLod>>,
    view: TerrainView,
    leaves: &mut Vec<TerrainPatch>,
) {
    select_terrain_patches_for_coordinates(chunks, view, leaves);
    balance_terrain_patches(leaves);
    assign_terrain_edge_modes(leaves);
}

/// Heights of a drawn chunk, addressed by its own vertex grid.
#[derive(Clone, Copy)]
pub(crate) enum TerrainHeights<'a> {
    /// 259×259 absolute quanta with the border.
    Full(&'a [i32]),
    /// 65×65 quanta above `base`.
    Far { base: i32, heights: &'a [u16] },
}

impl<'a> From<&'a [i32]> for TerrainHeights<'a> {
    fn from(heights_q: &'a [i32]) -> Self {
        Self::Full(heights_q)
    }
}

#[cfg(test)]
impl<'a> From<&'a Vec<i32>> for TerrainHeights<'a> {
    fn from(heights_q: &'a Vec<i32>) -> Self {
        Self::Full(heights_q)
    }
}

impl TerrainHeights<'_> {
    fn is_complete(&self) -> bool {
        match self {
            Self::Full(heights) => heights.len() == HEIGHT_VERTEX_COUNT,
            Self::Far { heights, .. } => {
                heights.len() == TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES
            }
        }
    }

    /// Chunk cells between neighbouring vertices.
    fn step(&self) -> usize {
        match self {
            Self::Full(_) => 1,
            Self::Far { .. } => TERRAIN_FAR_STEP,
        }
    }

    fn q(&self, x: usize, z: usize) -> i32 {
        match self {
            Self::Full(heights) => heights[(z + 1) * TERRAIN_BORDERED_VERTICES + x + 1],
            Self::Far { base, heights } => base + i32::from(heights[z * TERRAIN_FAR_VERTICES + x]),
        }
    }
}

/// Interpolates terrain below the camera or uses the nearest loaded vertex outside the terrain.
pub(crate) fn terrain_height_under_camera<'a, H: Into<TerrainHeights<'a>>>(
    chunks: impl Iterator<Item = ([i32; 2], H)>,
    camera: [f32; 3],
    origin: impl Into<TerrainOrigin>,
    cell_size: f32,
    height_step: f32,
) -> Option<f32> {
    let origin = origin.into();
    if !camera.into_iter().all(f32::is_finite)
        || !origin.base.into_iter().all(f32::is_finite)
        || !cell_size.is_finite()
        || cell_size <= 0.0
        || !height_step.is_finite()
        || height_step <= 0.0
    {
        return None;
    }
    let grid_x = (camera[0] - origin.base[0]) / cell_size;
    let grid_z = (camera[2] - origin.base[2]) / cell_size;
    let mut nearest = None;
    for (coord, heights) in chunks {
        let heights: TerrainHeights<'_> = heights.into();
        if !heights.is_complete() {
            continue;
        }
        let step = heights.step();
        let cells = TERRAIN_CHUNK_CELLS / step;
        let chunk_x = coord[0] * TERRAIN_CHUNK_CELLS as i32;
        let chunk_z = coord[1] * TERRAIN_CHUNK_CELLS as i32;
        let local_x = grid_x - origin.steps(0, chunk_x);
        let local_z = grid_z - origin.steps(2, chunk_z);
        if (0.0..=TERRAIN_CHUNK_CELLS as f32).contains(&local_x)
            && (0.0..=TERRAIN_CHUNK_CELLS as f32).contains(&local_z)
        {
            let (local_x, local_z) = (local_x / step as f32, local_z / step as f32);
            let cell_x = (local_x.floor() as usize).min(cells - 1);
            let cell_z = (local_z.floor() as usize).min(cells - 1);
            let fx = local_x - cell_x as f32;
            let fz = local_z - cell_z as f32;
            let q_at = |x: usize, z: usize| origin.steps(1, heights.q(x, z));
            let q00 = q_at(cell_x, cell_z);
            let q10 = q_at(cell_x + 1, cell_z);
            let q01 = q_at(cell_x, cell_z + 1);
            let q11 = q_at(cell_x + 1, cell_z + 1);
            let q = if fx >= fz {
                q00 * (1.0 - fx) + q10 * (fx - fz) + q11 * fz
            } else {
                q00 * (1.0 - fz) + q01 * (fz - fx) + q11 * fx
            };
            return Some(origin.base[1] + q * height_step);
        }

        let vertex_x = ((local_x / step as f32).round() as i32).clamp(0, cells as i32);
        let vertex_z = ((local_z / step as f32).round() as i32).clamp(0, cells as i32);
        let gx = chunk_x + vertex_x * step as i32;
        let gz = chunk_z + vertex_z * step as i32;
        let x = origin.at(0, gx, cell_size);
        let z = origin.at(2, gz, cell_size);
        let dx = x - camera[0];
        let dz = z - camera[2];
        let distance_sq = dx * dx + dz * dz;
        let q = heights.q(vertex_x as usize, vertex_z as usize);
        let candidate = (distance_sq, coord, q);
        if nearest.is_none_or(|current: (f32, [i32; 2], i32)| {
            distance_sq.total_cmp(&current.0).is_lt()
                || (distance_sq == current.0 && coord < current.1)
        }) {
            nearest = Some(candidate);
        }
    }
    nearest.map(|(_, _, q)| origin.at(1, q, height_step))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerrainEdge {
    West,
    East,
    North,
    South,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerrainEdgeMode {
    Same,
    Larger,
    Smaller,
}

fn mode_for_levels(level: u8, neighbor: u8) -> TerrainEdgeMode {
    match neighbor.cmp(&level) {
        std::cmp::Ordering::Less => TerrainEdgeMode::Smaller,
        std::cmp::Ordering::Equal => TerrainEdgeMode::Same,
        std::cmp::Ordering::Greater => TerrainEdgeMode::Larger,
    }
}

fn edge_overlap(
    left: TerrainPatch,
    right: TerrainPatch,
) -> Option<(TerrainEdge, TerrainEdge, i32, i32)> {
    if left.x1() == right.x0 {
        let start = left.z0.max(right.z0);
        let end = left.z1().min(right.z1());
        return (start < end).then_some((TerrainEdge::East, TerrainEdge::West, start, end));
    }
    if right.x1() == left.x0 {
        let start = left.z0.max(right.z0);
        let end = left.z1().min(right.z1());
        return (start < end).then_some((TerrainEdge::West, TerrainEdge::East, start, end));
    }
    if left.z1() == right.z0 {
        let start = left.x0.max(right.x0);
        let end = left.x1().min(right.x1());
        return (start < end).then_some((TerrainEdge::South, TerrainEdge::North, start, end));
    }
    if right.z1() == left.z0 {
        let start = left.x0.max(right.x0);
        let end = left.x1().min(right.x1());
        return (start < end).then_some((TerrainEdge::North, TerrainEdge::South, start, end));
    }
    None
}

fn patches_share_edge(left: TerrainPatch, right: TerrainPatch) -> bool {
    edge_overlap(left, right).is_some()
}

fn segment_overlaps(
    patch: TerrainPatch,
    edge: TerrainEdge,
    segment: u8,
    overlap_start: i32,
    overlap_end: i32,
) -> bool {
    let segment_size = 4_i32 << patch.level;
    let edge_start = match edge {
        TerrainEdge::West | TerrainEdge::East => patch.z0,
        TerrainEdge::North | TerrainEdge::South => patch.x0,
    } + i32::from(segment) * segment_size;
    overlap_start < edge_start + segment_size && edge_start < overlap_end
}

fn set_edge_mode(patch: &mut TerrainPatch, edge: TerrainEdge, segment: u8, mode: TerrainEdgeMode) {
    let edge_index = match edge {
        TerrainEdge::West => 0,
        TerrainEdge::East => 1,
        TerrainEdge::North => 2,
        TerrainEdge::South => 3,
    };
    let shift = edge_index * 8 + usize::from(segment) * 2;
    let bits = match mode {
        TerrainEdgeMode::Same => 0,
        TerrainEdgeMode::Larger => 1,
        TerrainEdgeMode::Smaller => 2,
    };
    patch.edge_modes = (patch.edge_modes & !(0b11 << shift)) | (bits << shift);
}

#[cfg(test)]
fn edge_mode(patch: TerrainPatch, edge: TerrainEdge, segment: u8) -> TerrainEdgeMode {
    let edge_index = match edge {
        TerrainEdge::West => 0,
        TerrainEdge::East => 1,
        TerrainEdge::North => 2,
        TerrainEdge::South => 3,
    };
    let shift = edge_index * 8 + usize::from(segment) * 2;
    match (patch.edge_modes >> shift) & 0b11 {
        1 => TerrainEdgeMode::Larger,
        2 => TerrainEdgeMode::Smaller,
        _ => TerrainEdgeMode::Same,
    }
}

/// World-space terrain AABB computed from a patch's integer footprint and source heights.
pub(crate) fn terrain_patch_bounds(
    height_ranges: &TerrainHeightPyramid,
    coord: [i32; 2],
    patch: TerrainPatch,
    view: TerrainView,
) -> Option<LocalBounds> {
    let range = height_ranges.node_range(coord, patch)?;
    let min = [
        view.origin.at(0, patch.x0, view.cell_size),
        view.origin.at(1, range.min_q, view.height_step),
        view.origin.at(2, patch.z0, view.cell_size),
    ];
    let max = [
        view.origin.at(0, patch.x1(), view.cell_size),
        view.origin.at(1, range.max_q, view.height_step),
        view.origin.at(2, patch.z1(), view.cell_size),
    ];
    Some(LocalBounds { min, max })
}

/// Conservatively culls by cached chunk bounds first and cached leaf bounds second.
pub(crate) fn cull_terrain_patches(
    chunk_coordinates: impl IntoIterator<Item = [i32; 2]>,
    patches: &[TerrainPatch],
    frustum: Frustum,
    visible_chunks: &mut Vec<[i32; 2]>,
    visible_patches: &mut Vec<TerrainPatch>,
    mut bounds_for: impl FnMut([i32; 2], TerrainPatch) -> Option<LocalBounds>,
) {
    visible_chunks.clear();
    visible_patches.clear();
    let matrix = identity_matrix();
    for coord in chunk_coordinates {
        let root = TerrainPatch {
            coord,
            level: MAX_LOD,
            kind: TerrainPatchKind::Full,
            x0: coord[0] * TERRAIN_CHUNK_CELLS as i32,
            z0: coord[1] * TERRAIN_CHUNK_CELLS as i32,
            side: TERRAIN_CHUNK_CELLS as u32,
            edge_modes: 0,
        };
        if bounds_for(coord, root).is_some_and(|bounds| frustum.intersects(matrix, bounds)) {
            visible_chunks.push(coord);
        }
    }
    for patch in patches.iter().copied() {
        if visible_chunks.binary_search(&patch.coord).is_ok()
            && bounds_for(patch.coord, patch)
                .is_some_and(|bounds| frustum.intersects(matrix, bounds))
        {
            visible_patches.push(patch);
        }
    }
}

fn identity_matrix() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Computes a canonical world-space vertex using the same f32 operation order as the shader.
#[cfg(test)]
pub(crate) fn canonical_terrain_vertex(
    chunk_coord: [i32; 2],
    local_cell: [i32; 2],
    q: i32,
    origin: impl Into<TerrainOrigin>,
    cell_size: f32,
    height_step: f32,
) -> [f32; 3] {
    let origin = origin.into();
    let gx = chunk_coord[0] * TERRAIN_CHUNK_CELLS as i32 + local_cell[0];
    let gz = chunk_coord[1] * TERRAIN_CHUNK_CELLS as i32 + local_cell[1];
    [
        origin.at(0, gx, cell_size),
        origin.at(1, q, height_step),
        origin.at(2, gz, cell_size),
    ]
}

/// Computes a morphed patch vertex from integer source heights and edge modes.
#[cfg(test)]
pub(crate) fn morphed_terrain_vertex<'a>(
    heights: impl Into<TerrainHeights<'a>>,
    patch: TerrainPatch,
    grid: [u8; 2],
    view: TerrainView,
) -> Option<[f32; 3]> {
    let heights = heights.into();
    if !heights.is_complete() || grid.into_iter().any(|v| v > patch.grid_width()) {
        return None;
    }
    let step = 1_i32 << patch.level;
    let local_x =
        patch.x0 - patch.coord[0] * TERRAIN_CHUNK_CELLS as i32 + i32::from(grid[0]) * step;
    let local_z =
        patch.z0 - patch.coord[1] * TERRAIN_CHUNK_CELLS as i32 + i32::from(grid[1]) * step;
    let q_at = |x: i32, z: i32| -> Option<i32> {
        if !(0..=TERRAIN_CHUNK_CELLS as i32).contains(&x)
            || !(0..=TERRAIN_CHUNK_CELLS as i32).contains(&z)
        {
            return None;
        }
        let step = heights.step() as i32;
        assert!(
            x % step == 0 && z % step == 0,
            "patch reads a missing far vertex"
        );
        Some(heights.q((x / step) as usize, (z / step) as usize))
    };
    let q = q_at(local_x, local_z)?;
    let target_grid = [grid[0] & !1, grid[1] & !1];
    if target_grid == grid {
        return Some(canonical_terrain_vertex(
            patch.coord,
            [local_x, local_z],
            q,
            view.origin,
            view.cell_size,
            view.height_step,
        ));
    }

    let edge = patch_vertex_edge(patch, grid).map(|(edge, _)| edge);
    let edge_mode = edge.map_or(TerrainEdgeMode::Same, |edge| {
        let (_, segment) = patch_vertex_edge(patch, grid).expect("edge was found");
        edge_mode(patch, edge, segment)
    });
    let target_x =
        patch.x0 - patch.coord[0] * TERRAIN_CHUNK_CELLS as i32 + i32::from(target_grid[0]) * step;
    let target_z =
        patch.z0 - patch.coord[1] * TERRAIN_CHUNK_CELLS as i32 + i32::from(target_grid[1]) * step;
    let target_q = q_at(target_x, target_z)?;
    let current = canonical_terrain_vertex(
        patch.coord,
        [local_x, local_z],
        q,
        view.origin,
        view.cell_size,
        view.height_step,
    );
    let target = canonical_terrain_vertex(
        patch.coord,
        [target_x, target_z],
        target_q,
        view.origin,
        view.cell_size,
        view.height_step,
    );
    if patch.level == MAX_LOD || edge_mode == TerrainEdgeMode::Smaller {
        return Some(current);
    }
    let k = if edge_mode == TerrainEdgeMode::Larger {
        1.0
    } else {
        let dx = current[0] - view.camera[0];
        let dz = current[2] - view.camera[2];
        let distance = (dx * dx + dz * dz + view.height_above_terrain.max(0.0).powi(2)).sqrt();
        let range = view.lod_base_distance * (1_u32 << patch.level) as f32;
        ((distance - 0.7 * range) / (0.3 * range)).clamp(0.0, 1.0)
    };
    if k >= 1.0 {
        return Some(target);
    }
    if k <= 0.0 {
        return Some(current);
    }
    Some(std::array::from_fn(|axis| {
        current[axis] + (target[axis] - current[axis]) * k
    }))
}

#[cfg(test)]
fn patch_vertex_edge(patch: TerrainPatch, grid: [u8; 2]) -> Option<(TerrainEdge, u8)> {
    let width = patch.grid_width();
    let segment_count = patch.edge_segment_count();
    if grid[0] == 0 {
        return Some((TerrainEdge::West, (grid[1] / 4).min(segment_count - 1)));
    }
    if grid[0] == width {
        return Some((TerrainEdge::East, (grid[1] / 4).min(segment_count - 1)));
    }
    if grid[1] == 0 {
        return Some((TerrainEdge::North, (grid[0] / 4).min(segment_count - 1)));
    }
    if grid[1] == width {
        return Some((TerrainEdge::South, (grid[0] / 4).min(segment_count - 1)));
    }
    None
}

/// Integer/fractional texture-cell origin for one chunk and one terrain layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainTileOrigin {
    /// Cell origin modulo the 256-cell hash period: x, y, z.
    pub cell: [u8; 3],
    /// Fractional part of the x, y, z cell origin.
    pub fraction: [f32; 3],
}

/// Splits large chunk offsets in f64 before narrowing the fractions to f32.
pub(crate) fn terrain_tile_origin(
    coord: [i32; 2],
    base: i32,
    cell_size: f32,
    height_step: f64,
    tiling: f32,
) -> Option<TerrainTileOrigin> {
    if !cell_size.is_finite()
        || cell_size <= 0.0
        || !height_step.is_finite()
        || height_step <= 0.0
        || !tiling.is_finite()
        || tiling <= 0.0
    {
        return None;
    }
    let x =
        f64::from(coord[0]) * TERRAIN_CHUNK_CELLS as f64 * f64::from(cell_size) / f64::from(tiling);
    let y = f64::from(base) * height_step / f64::from(tiling);
    let z =
        f64::from(coord[1]) * TERRAIN_CHUNK_CELLS as f64 * f64::from(cell_size) / f64::from(tiling);
    let values = [x, y, z];
    let mut cell = [0_u8; 3];
    let mut fraction = [0.0_f32; 3];
    for axis in 0..3 {
        if !values[axis].is_finite() || values[axis].abs() > i64::MAX as f64 {
            return None;
        }
        let whole = values[axis].floor();
        cell[axis] = (whole as i64).rem_euclid(i64::from(TERRAIN_VORONOI_PERIOD)) as u8;
        fraction[axis] = (values[axis] - whole) as f32;
    }
    Some(TerrainTileOrigin { cell, fraction })
}

/// Cell coordinate, split into a period-limited integer hash and a fractional texture coordinate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainTileCoordinate {
    pub cell: [i32; 3],
    pub fraction: [f32; 3],
}

/// Adds a local post-morph position to a split chunk origin using the shader's f32 path.
pub(crate) fn terrain_tile_coordinate(
    origin: TerrainTileOrigin,
    local: [f32; 3],
    tiling: f32,
) -> Option<TerrainTileCoordinate> {
    if !local.into_iter().all(f32::is_finite) || !tiling.is_finite() || tiling <= 0.0 {
        return None;
    }
    let mut cell = [0_i32; 3];
    let mut fraction = [0.0_f32; 3];
    for axis in 0..3 {
        let coordinate = origin.fraction[axis] + local[axis] / tiling;
        if !coordinate.is_finite() || coordinate.abs() > i32::MAX as f32 {
            return None;
        }
        let whole = coordinate.floor() as i32;
        cell[axis] = (i32::from(origin.cell[axis]) + whole).rem_euclid(TERRAIN_VORONOI_PERIOD);
        fraction[axis] = coordinate - whole as f32;
    }
    Some(TerrainTileCoordinate { cell, fraction })
}

/// Planar axes used by the three terrain triplanar projections.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TerrainProjection {
    Xy,
    Yz,
    Xz,
}

/// Smooth top/side projection weights in the order Xy, Yz, Xz.
#[cfg(test)]
pub(crate) fn triplanar_weights(normal: [f32; 3], threshold: f32) -> [f32; 3] {
    if !normal.into_iter().all(f32::is_finite) || !threshold.is_finite() {
        return [0.0, 0.0, 1.0];
    }
    let mut weights = [
        normal[2].abs().powi(4),
        normal[0].abs().powi(4),
        normal[1].abs().powi(4),
    ];
    let side = 1.0 - smoothstep(threshold - 0.1, threshold, normal[1]);
    weights[0] *= side;
    weights[1] *= side;
    let sum = weights.iter().sum::<f32>();
    if sum <= f32::EPSILON || !sum.is_finite() {
        [0.0, 0.0, 1.0]
    } else {
        weights.map(|weight| weight / sum)
    }
}

/// Projects local terrain position into one orientation-corrected plane.
#[cfg(test)]
pub(crate) fn triplanar_uv(
    position: [f32; 3],
    normal: [f32; 3],
    projection: TerrainProjection,
) -> [f32; 2] {
    let sign = |value: f32| if value < 0.0 { -1.0 } else { 1.0 };
    match projection {
        TerrainProjection::Xy => [position[0] * -sign(normal[2]), position[1]],
        TerrainProjection::Yz => [position[2] * sign(normal[0]), position[1]],
        TerrainProjection::Xz => [position[0] * sign(normal[1]), position[2]],
    }
}

/// Applies the same signed chunk origin and local projection as the terrain shader.
#[cfg(test)]
pub(crate) fn terrain_projected_tile_coordinate(
    origin: TerrainTileOrigin,
    position: [f32; 3],
    normal: [f32; 3],
    projection: TerrainProjection,
    tiling: f32,
) -> Option<([i32; 2], [f32; 2])> {
    if !normal.into_iter().all(f32::is_finite) || !tiling.is_finite() || tiling <= 0.0 {
        return None;
    }
    let (axes, reflection) = match projection {
        TerrainProjection::Xy => ([0, 1], if normal[2] < 0.0 { 1 } else { -1 }),
        TerrainProjection::Yz => ([2, 1], if normal[0] < 0.0 { -1 } else { 1 }),
        TerrainProjection::Xz => ([0, 2], if normal[1] < 0.0 { -1 } else { 1 }),
    };
    let projected = triplanar_uv(position, normal, projection);
    let signs = [reflection, 1];
    let mut cell = [0; 2];
    let mut fraction = [0.0; 2];
    for component in 0..2 {
        let sign = signs[component];
        let coordinate =
            origin.fraction[axes[component]] * sign as f32 + projected[component] / tiling;
        if !coordinate.is_finite() || coordinate.abs() > i32::MAX as f32 {
            return None;
        }
        let whole = coordinate.floor() as i32;
        cell[component] = (i32::from(origin.cell[axes[component]]) * sign + whole)
            .rem_euclid(TERRAIN_VORONOI_PERIOD);
        fraction[component] = coordinate - whole as f32;
    }
    Some((cell, fraction))
}

/// Cell transform generated by the integer Voronoi hash.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainCellTransform {
    pub point: [f32; 2],
    pub offset: [f32; 2],
    /// Row-major 2×2 rotation matrix.
    pub rotation: [[f32; 2]; 2],
}

/// One Voronoi cell and its normalized blend weight.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainCellWeight {
    pub cell: [i32; 2],
    pub point: [f32; 2],
    pub offset: [f32; 2],
    pub rotation: [[f32; 2]; 2],
    pub distance: f32,
    pub weight: f32,
}

#[cfg(test)]
fn pcg_hash(mut value: u32) -> u32 {
    value = value.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let shift = (value >> 28) + 4;
    let word = ((value >> shift) ^ value).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

#[cfg(test)]
fn cell_random(cell: [i32; 2], layer: u32, projection: TerrainProjection, lane: u32) -> f32 {
    let projection = match projection {
        TerrainProjection::Xy => 0x51ed_270b,
        TerrainProjection::Yz => 0x68bc_21eb,
        TerrainProjection::Xz => 0x02e5_be93,
    };
    let mut hash = (cell[0] as u32 & VORONOI_HASH_MASK).wrapping_mul(0x9e37_79b9)
        ^ (cell[1] as u32 & VORONOI_HASH_MASK).wrapping_mul(0x85eb_ca6b)
        ^ layer.wrapping_mul(0xc2b2_ae35)
        ^ projection
        ^ lane.wrapping_mul(0x27d4_eb2d);
    hash = pcg_hash(hash);
    ((hash >> 8) as f32) * (1.0 / 16_777_216.0)
}

/// Returns a deterministic jittered cell transform with a period of 256 cells.
#[cfg(test)]
pub(crate) fn terrain_cell_transform(
    cell: [i32; 2],
    layer: u32,
    projection: TerrainProjection,
    variation: TerrainTileVariation,
    jitter: f32,
) -> TerrainCellTransform {
    let random = |lane| cell_random(cell, layer, projection, lane);
    let j = if variation == TerrainTileVariation::Off {
        0.0
    } else {
        jitter
    };
    let point = [
        cell[0] as f32 + 0.5 + (random(0) - 0.5) * j,
        cell[1] as f32 + 0.5 + (random(1) - 0.5) * j,
    ];
    let offset = if variation == TerrainTileVariation::Off {
        [0.0, 0.0]
    } else {
        [random(2), random(3)]
    };
    let rotation = match variation {
        TerrainTileVariation::Off | TerrainTileVariation::Offset => [[1.0, 0.0], [0.0, 1.0]],
        TerrainTileVariation::QuarterTurns => match (random(4) * 4.0) as u8 {
            0 => [[1.0, 0.0], [0.0, 1.0]],
            1 => [[0.0, -1.0], [1.0, 0.0]],
            2 => [[-1.0, 0.0], [0.0, -1.0]],
            _ => [[0.0, 1.0], [-1.0, 0.0]],
        },
        TerrainTileVariation::Free => {
            let angle = random(4) * std::f32::consts::TAU;
            let (sin, cos) = angle.sin_cos();
            [[cos, -sin], [sin, cos]]
        }
    };
    TerrainCellTransform {
        point,
        offset,
        rotation,
    }
}

/// Finds and weights the 3×3 neighboring cells for one projected coordinate.
#[cfg(test)]
pub(crate) fn terrain_voronoi_weights(
    coordinate: [f32; 2],
    integer_origin: [i32; 2],
    layer: u32,
    projection: TerrainProjection,
    variation: TerrainTileVariation,
) -> Vec<TerrainCellWeight> {
    if variation == TerrainTileVariation::Off {
        // Plain sampling reads the coordinate itself: uv = R·(c − p) + o with p = 0, o = 0, R = I.
        let base = [coordinate[0].floor() as i32, coordinate[1].floor() as i32];
        let point = [0.0; 2];
        let delta = coordinate;
        return vec![TerrainCellWeight {
            cell: [
                (integer_origin[0] + base[0]).rem_euclid(TERRAIN_VORONOI_PERIOD),
                (integer_origin[1] + base[1]).rem_euclid(TERRAIN_VORONOI_PERIOD),
            ],
            point,
            offset: [0.0; 2],
            rotation: [[1.0, 0.0], [0.0, 1.0]],
            distance: (delta[0] * delta[0] + delta[1] * delta[1]).sqrt(),
            weight: 1.0,
        }];
    }
    search_voronoi_cells(
        coordinate,
        integer_origin,
        layer,
        projection,
        variation,
        TERRAIN_VORONOI_JITTER,
        |cell| {
            let hash_cell = [
                (cell[0] + integer_origin[0]).rem_euclid(TERRAIN_VORONOI_PERIOD),
                (cell[1] + integer_origin[1]).rem_euclid(TERRAIN_VORONOI_PERIOD),
            ];
            let transform = terrain_cell_transform(
                hash_cell,
                layer,
                projection,
                variation,
                TERRAIN_VORONOI_JITTER,
            );
            [
                cell[0] as f32 + transform.point[0] - hash_cell[0] as f32,
                cell[1] as f32 + transform.point[1] - hash_cell[1] as f32,
            ]
        },
    )
}

#[cfg(test)]
fn search_voronoi_cells(
    coordinate: [f32; 2],
    integer_origin: [i32; 2],
    layer: u32,
    projection: TerrainProjection,
    variation: TerrainTileVariation,
    jitter: f32,
    mut point_for_cell: impl FnMut([i32; 2]) -> [f32; 2],
) -> Vec<TerrainCellWeight> {
    let base = [coordinate[0].floor() as i32, coordinate[1].floor() as i32];
    let mut candidates = Vec::with_capacity(9);
    let mut minimum = f32::INFINITY;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let cell = [base[0] + dx, base[1] + dz];
            let point = point_for_cell(cell);
            let delta = [coordinate[0] - point[0], coordinate[1] - point[1]];
            let distance = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            minimum = minimum.min(distance);
            let hash_cell = [
                (cell[0] + integer_origin[0]).rem_euclid(TERRAIN_VORONOI_PERIOD),
                (cell[1] + integer_origin[1]).rem_euclid(TERRAIN_VORONOI_PERIOD),
            ];
            let transform = terrain_cell_transform(hash_cell, layer, projection, variation, jitter);
            candidates.push(TerrainCellWeight {
                cell: hash_cell,
                point,
                offset: transform.offset,
                rotation: transform.rotation,
                distance,
                weight: 0.0,
            });
        }
    }
    let mut sum = 0.0;
    for candidate in &mut candidates {
        let delta = candidate.distance - minimum;
        candidate.weight = 1.0 - smoothstep(0.0, TERRAIN_VORONOI_BLEND_WIDTH, delta);
        sum += candidate.weight;
    }
    if sum > 0.0 {
        for candidate in &mut candidates {
            candidate.weight /= sum;
        }
    }
    candidates.retain(|candidate| candidate.weight > 0.0);
    candidates.sort_by(|left, right| {
        left.distance
            .total_cmp(&right.distance)
            .then_with(|| left.cell.cmp(&right.cell))
    });
    candidates
}

/// Rotates a texture coordinate by a 2×2 matrix.
#[cfg(test)]
pub(crate) fn rotate_uv(rotation: [[f32; 2]; 2], uv: [f32; 2]) -> [f32; 2] {
    [
        rotation[0][0] * uv[0] + rotation[0][1] * uv[1],
        rotation[1][0] * uv[0] + rotation[1][1] * uv[1],
    ]
}

/// Rotates a tangent-space normal by the inverse transpose of the sampling rotation.
#[cfg(test)]
pub(crate) fn rotate_tangent_normal(rotation: [[f32; 2]; 2], normal: [f32; 3]) -> [f32; 3] {
    let x = rotation[0][0] * normal[0] + rotation[1][0] * normal[1];
    let y = rotation[0][1] * normal[0] + rotation[1][1] * normal[1];
    normalize3([x, y, normal[2]])
}

/// Chooses the four strongest palette entries, breaking ties by layer index.
#[cfg(test)]
pub(crate) fn select_top_terrain_layers(
    palette: [u8; TERRAIN_PALETTE_SLOTS],
    weights: [f32; TERRAIN_PALETTE_SLOTS],
) -> [TerrainLayerWeight; 4] {
    let mut entries = (0..TERRAIN_PALETTE_SLOTS)
        .filter_map(|slot| {
            (palette[slot] != u8::MAX && weights[slot] != 0.0)
                .then_some((palette[slot], weights[slot]))
        })
        .collect::<Vec<_>>();
    entries.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.cmp(&right.0))
    });
    let fifth = entries.get(4).map_or(0.0, |entry| entry.1);
    let mut selected = std::array::from_fn(|index| {
        entries
            .get(index)
            .map_or(TerrainLayerWeight::EMPTY, |entry| TerrainLayerWeight {
                layer: entry.0,
                weight: (entry.1 - fifth).max(0.0),
            })
    });
    let mut sum = selected.iter().map(|entry| entry.weight).sum::<f32>();
    if sum <= f32::EPSILON {
        for (index, entry) in selected.iter_mut().enumerate() {
            entry.weight = entries.get(index).map_or(0.0, |entry| entry.1);
        }
        sum = selected.iter().map(|entry| entry.weight).sum();
    }
    if sum > 0.0 {
        for entry in &mut selected {
            entry.weight /= sum;
        }
    }
    selected
}

/// Bilinearly samples the two RGBA8 weight maps at a local 257×257 vertex coordinate.
#[cfg(test)]
pub(crate) fn sample_terrain_weights(
    maps: [&[u8]; 2],
    local: [f32; 2],
) -> Option<[f32; TERRAIN_PALETTE_SLOTS]> {
    if !local.into_iter().all(f32::is_finite)
        || maps.iter().any(|map| map.len() != WEIGHT_VERTEX_COUNT * 4)
    {
        return None;
    }
    let x = local[0].clamp(0.0, TERRAIN_CHUNK_CELLS as f32);
    let z = local[1].clamp(0.0, TERRAIN_CHUNK_CELLS as f32);
    let x0 = x.floor() as usize;
    let z0 = z.floor() as usize;
    let x1 = (x0 + 1).min(TERRAIN_CHUNK_CELLS);
    let z1 = (z0 + 1).min(TERRAIN_CHUNK_CELLS);
    let tx = x - x0 as f32;
    let tz = z - z0 as f32;
    Some(std::array::from_fn(|slot| {
        let map = maps[slot / 4];
        let channel = slot % 4;
        let sample = |sample_x: usize, sample_z: usize| {
            f32::from(map[(sample_z * TERRAIN_CHUNK_VERTICES + sample_x) * 4 + channel]) / 255.0
        };
        let top = sample(x0, z0) + (sample(x1, z0) - sample(x0, z0)) * tx;
        let bottom = sample(x0, z1) + (sample(x1, z1) - sample(x0, z1)) * tx;
        top + (bottom - top) * tz
    }))
}

/// One selected terrain layer and its normalized splat weight.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TerrainLayerWeight {
    pub layer: u8,
    pub weight: f32,
}

#[cfg(test)]
impl TerrainLayerWeight {
    const EMPTY: Self = Self {
        layer: u8::MAX,
        weight: 0.0,
    };
}

/// Normalizes the weighted average of tangent-space layer normals.
#[cfg(test)]
pub(crate) fn blend_layer_normals(samples: &[([f32; 3], f32)]) -> [f32; 3] {
    let mut normal = [0.0; 3];
    for (sample, weight) in samples.iter().filter(|(_, weight)| *weight > 0.0) {
        for axis in 0..3 {
            normal[axis] += sample[axis] * weight;
        }
    }
    normalize3(normal)
}

/// Whiteout blend for two tangent-space detail normals.
#[cfg(test)]
pub(crate) fn whiteout_blend_normals(base: [f32; 3], detail: [f32; 3]) -> [f32; 3] {
    normalize3([
        base[0] + detail[0],
        base[1] + detail[1],
        base[2] * detail[2],
    ])
}

/// Height-blends four already selected layers. Missing height maps use a constant 0.5 height.
#[cfg(test)]
pub(crate) fn height_blend_weights(
    weights: [f32; 4],
    heights: [Option<f32>; 4],
    depth: f32,
) -> Result<[f32; 4], RenderError> {
    if !depth.is_finite() || depth <= 0.0 || depth > 1.0 {
        return Err(invalid_terrain("height_blend_depth must be in (0, 1]"));
    }
    if weights
        .iter()
        .any(|weight| !weight.is_finite() || *weight < 0.0)
        || heights
            .iter()
            .flatten()
            .any(|height| !height.is_finite() || !(0.0..=1.0).contains(height))
    {
        return Err(invalid_terrain(
            "height-blend inputs must be finite and normalized",
        ));
    }
    let adjusted = weights;
    let scores = std::array::from_fn::<_, 4, _>(|index| {
        adjusted[index] * (1.0 + heights[index].unwrap_or(0.5))
    });
    let maximum = scores.into_iter().fold(0.0_f32, f32::max);
    let threshold = maximum - depth;
    let mut blended = std::array::from_fn::<_, 4, _>(|index| {
        adjusted[index] * (scores[index] - threshold).max(0.0)
    });
    let total = blended.iter().sum::<f32>();
    if total <= f32::EPSILON || !total.is_finite() {
        return Err(invalid_terrain("height-blend weights have no positive sum"));
    }
    blended.iter_mut().for_each(|weight| *weight /= total);
    Ok(blended)
}

/// Blends sampled height values using Voronoi cell weights.
#[cfg(test)]
pub(crate) fn blend_cell_height(samples: &[(f32, f32)]) -> f32 {
    samples.iter().map(|(height, weight)| height * weight).sum()
}

/// Blends albedo while retaining variance around the layer's linear-space mean color.
#[cfg(test)]
pub(crate) fn blend_cell_albedo(samples: &[([f32; 4], f32)], mean: [f32; 4]) -> [f32; 4] {
    let positive = samples
        .iter()
        .filter(|(_, weight)| *weight > 0.0)
        .collect::<Vec<_>>();
    if positive.len() == 1 && positive[0].1 == 1.0 {
        return positive[0].0;
    }
    let norm = positive
        .iter()
        .map(|(_, weight)| weight * weight)
        .sum::<f32>()
        .sqrt();
    if norm <= f32::EPSILON {
        return mean;
    }
    std::array::from_fn(|channel| {
        (mean[channel]
            + positive
                .iter()
                .map(|(color, weight)| (color[channel] - mean[channel]) * weight)
                .sum::<f32>()
                / norm)
            .clamp(0.0, 1.0)
    })
}

/// Decodes and averages an sRGB RGBA8 texture in linear color space.
pub fn average_srgb_rgba8(rgba: &[u8]) -> Result<[f32; 4], RenderError> {
    if rgba.is_empty() || !rgba.len().is_multiple_of(4) {
        return Err(invalid_terrain(
            "albedo must contain a non-empty RGBA8 image",
        ));
    }
    let mut mean = [0.0_f64; 4];
    let (pixels, _) = rgba.as_chunks::<4>();
    for pixel in pixels {
        for channel in 0..3 {
            mean[channel] += f64::from(srgb_to_linear(f32::from(pixel[channel]) / 255.0));
        }
        mean[3] += f64::from(pixel[3]) / 255.0;
    }
    let count = (rgba.len() / 4) as f64;
    Ok(mean.map(|sum| (sum / count) as f32))
}

fn srgb_to_linear(value: f32) -> f32 {
    if value <= SRGB_DECODE_THRESHOLD {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Packed record mirrored by a std430 shader chunk table.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TerrainChunkGpu {
    pub layer: u32,
    pub base: i32,
    pub palette: [u32; TERRAIN_PALETTE_SLOTS],
    pub palette_padding: [u32; 2],
    pub tile_cell_origin: [[i32; 4]; TERRAIN_PALETTE_SLOTS],
    pub tile_fraction: [[f32; 4]; TERRAIN_PALETTE_SLOTS],
    pub global_vertex_origin: [i32; 2],
    /// 1 when `layer` addresses the 65×65 far arrays.
    pub far: i32,
    pub padding: i32,
}

/// Packed layer parameters mirrored by a std430 shader block.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TerrainLayerGpu {
    pub tiling: f32,
    pub roughness: f32,
    pub variation: u32,
    pub has_height: u32,
    pub mean_albedo: [f32; 4],
}

/// One chunk image-array slot waiting for both its last frame and upload to finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RetiredTerrainSlot {
    slot: u32,
    frame_serial: u64,
    upload_serial: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveTerrainSlot {
    slot: u32,
    upload_serial: u64,
}

/// CPU mirror of terrain chunk-slot publication and deferred reuse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TerrainSlotPool<K = [i32; 2]> {
    free: Vec<u32>,
    active: BTreeMap<K, ActiveTerrainSlot>,
    retired: Vec<RetiredTerrainSlot>,
}

impl<K: Copy + Ord> TerrainSlotPool<K> {
    pub fn new(capacity: u32) -> Self {
        Self {
            free: (0..capacity).rev().collect(),
            active: BTreeMap::new(),
            retired: Vec::new(),
        }
    }

    pub fn active_keys(&self) -> impl Iterator<Item = K> + '_ {
        self.active.keys().copied()
    }

    pub fn active_slot(&self, coord: K) -> Option<u32> {
        self.active.get(&coord).map(|slot| slot.slot)
    }

    /// A replacement may have reached the queue after its document was
    /// invalidated. Keep the live table and quarantine only its fresh writes.
    pub fn discard_submission(&mut self, staged: &Self, serial: u64) {
        let fresh: std::collections::BTreeSet<_> = staged
            .active
            .values()
            .filter(|a| a.upload_serial == serial)
            .map(|a| a.slot)
            .collect();
        // The copy used for staging may have reclaimed completed slots which
        // remain on the live retired list until the next publication.
        self.free.retain(|s| !fresh.contains(s));
        self.retired.retain(|r| !fresh.contains(&r.slot));
        self.retired
            .extend(fresh.into_iter().map(|slot| RetiredTerrainSlot {
                slot,
                frame_serial: 0,
                upload_serial: serial,
            }));
    }

    pub fn extend_retirement(&mut self, from: usize, frame: u64) {
        for slot in &mut self.retired[from..] {
            slot.frame_serial = slot.frame_serial.max(frame);
        }
    }
    pub fn retired_count(&self) -> usize {
        self.retired.len()
    }

    pub fn free_count(&self) -> usize {
        self.free.len()
    }

    pub fn free_after_reclaim(&mut self, frame: u64, upload: u64) -> usize {
        self.reclaim(frame, upload);
        self.free_count()
    }

    pub fn reclaim(&mut self, completed_frame_serial: u64, completed_upload_serial: u64) {
        let mut pending = Vec::with_capacity(self.retired.len());
        for retired in self.retired.drain(..) {
            if retired.frame_serial <= completed_frame_serial
                && retired.upload_serial <= completed_upload_serial
            {
                self.free.push(retired.slot);
            } else {
                pending.push(retired);
            }
        }
        self.retired = pending;
        self.free.sort_unstable_by(|left, right| right.cmp(left));
    }

    #[cfg(test)]
    pub fn set_group(
        &mut self,
        coordinates: &[K],
        last_read_frame_serial: u64,
        upload_serial: u64,
        record_upload: impl FnOnce() -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        self.set_remove_group(
            &[],
            coordinates,
            last_read_frame_serial,
            upload_serial,
            |_| record_upload(),
        )
    }

    pub fn set_remove_group(
        &mut self,
        removals: &[K],
        coordinates: &[K],
        last_read_frame_serial: u64,
        upload_serial: u64,
        record_upload: impl FnOnce(&[u32]) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        validate_unique_coordinates(removals)?;
        validate_unique_coordinates(coordinates)?;
        if removals
            .iter()
            .any(|coord| !self.active.contains_key(coord))
        {
            return Err(invalid_terrain("remove group references a missing chunk"));
        }
        if self.free.len() < coordinates.len() {
            return Err(invalid_terrain("terrain chunk capacity exhausted"));
        }
        let reserved = (0..coordinates.len())
            .map(|_| self.free.pop().expect("capacity checked"))
            .collect::<Vec<_>>();
        if let Err(error) = record_upload(&reserved) {
            self.retired
                .extend(reserved.into_iter().map(|slot| RetiredTerrainSlot {
                    slot,
                    frame_serial: 0,
                    upload_serial,
                }));
            return Err(error);
        }
        for coord in removals.iter().chain(coordinates) {
            if let Some(previous) = self.active.remove(coord) {
                self.retired.push(RetiredTerrainSlot {
                    slot: previous.slot,
                    frame_serial: last_read_frame_serial,
                    upload_serial: previous.upload_serial,
                });
            }
        }
        for (coord, slot) in coordinates.iter().copied().zip(reserved) {
            self.active.insert(
                coord,
                ActiveTerrainSlot {
                    slot,
                    upload_serial,
                },
            );
        }
        Ok(())
    }

    pub fn remove_group(
        &mut self,
        coordinates: &[K],
        last_read_frame_serial: u64,
    ) -> Result<(), RenderError> {
        validate_unique_coordinates(coordinates)?;
        if coordinates
            .iter()
            .any(|coord| !self.active.contains_key(coord))
        {
            return Err(invalid_terrain("remove group references a missing chunk"));
        }
        for coord in coordinates {
            if let Some(previous) = self.active.remove(coord) {
                self.retired.push(RetiredTerrainSlot {
                    slot: previous.slot,
                    frame_serial: last_read_frame_serial,
                    upload_serial: previous.upload_serial,
                });
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_unique_coordinates<K: Copy + Ord>(
    coordinates: &[K],
) -> Result<(), RenderError> {
    let mut seen = std::collections::BTreeSet::new();
    for &coordinate in coordinates {
        if !seen.insert(coordinate) {
            return Err(invalid_terrain(
                "chunk group contains a duplicate coordinate",
            ));
        }
    }
    Ok(())
}

/// Byte layout of the five per-chunk image uploads in one staging reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerrainStagingLayout {
    pub heights: usize,
    pub normals: usize,
    pub weights_0: usize,
    pub weights_1: usize,
    pub foliage: usize,
    pub chunk_stride: usize,
}

/// Staging reservation metadata for a whole atomic chunk group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TerrainStagingReservation {
    pub bytes: usize,
    pub capacity: usize,
    pub flush_before: bool,
    pub oversized: bool,
}

/// Computes aligned offsets for height R16, normal RG8, two RGBA8 weights and RG8 foliage.
pub(crate) fn terrain_staging_layout() -> TerrainStagingLayout {
    let texels = WEIGHT_VERTEX_COUNT;
    let height_bytes = texels * 2;
    let normal_bytes = texels * 2;
    let weight_bytes = texels * 4;
    let heights = 0;
    let normals = align_up(height_bytes, 4);
    let weights_0 = align_up(normals + normal_bytes, 4);
    let weights_1 = weights_0 + weight_bytes;
    let foliage = align_up(weights_1 + weight_bytes, 4);
    let chunk_stride = foliage + TERRAIN_CHUNK_CELLS * TERRAIN_CHUNK_CELLS * 2;
    TerrainStagingLayout {
        heights,
        normals,
        weights_0,
        weights_1,
        foliage,
        chunk_stride,
    }
}

/// Sizes and checks an all-or-nothing staging reservation for a chunk group.
pub(crate) fn terrain_staging_reservation(
    cursor: usize,
    current_capacity: usize,
    current_oversized: bool,
    chunk_count: usize,
    upload_alignment: usize,
) -> Option<TerrainStagingReservation> {
    let bytes = terrain_staging_layout()
        .chunk_stride
        .checked_mul(chunk_count)?;
    let block_end = upload_data_layout(0, bytes, upload_alignment)?.1;
    // A streamed group is flushed with the frame. Allocating a full 64 MiB upload batch
    // for one or two chunks dominates publication time on a moving camera.
    let capacity = if chunk_count <= 2 {
        block_end
    } else {
        upload_batch_capacity(block_end, upload_alignment)?
    };
    let oversized = capacity > DEFAULT_UPLOAD_BATCH_CAPACITY;
    let flush_before = upload_flush_required(
        current_oversized,
        cursor,
        current_capacity,
        bytes,
        upload_alignment,
    );
    Some(TerrainStagingReservation {
        bytes,
        capacity,
        flush_before,
        oversized,
    })
}

fn align_up(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

#[cfg(test)]
fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    if edge1 <= edge0 {
        return if value >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
fn normalize3(vector: [f32; 3]) -> [f32; 3] {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if length <= f32::EPSILON || !length.is_finite() {
        [0.0, 0.0, 1.0]
    } else {
        vector.map(|component| component / length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_ALBEDO: [u8; 4] = [128, 128, 255, 255];
    const TEST_NORMAL: [u8; 4] = [128, 128, 255, 255];
    const TEST_HEIGHT: [u8; 1] = [128];

    #[test]
    fn free_slot_query_only_reclaims_completed_work() {
        let mut slots = TerrainSlotPool::new(3);
        slots.set_group(&[[0, 0]], 1, 1, || Ok(())).unwrap();
        slots.set_group(&[[0, 0]], 4, 5, || Ok(())).unwrap();
        let active = slots.active_slot([0, 0]);
        assert_eq!(slots.free_after_reclaim(4, 0), 1);
        assert_eq!(slots.free_after_reclaim(3, 5), 1);
        assert_eq!(slots.free_after_reclaim(4, 5), 2);
        assert_eq!(slots.active_slot([0, 0]), active);
        let snapshot = slots.clone();
        assert_eq!(slots.free_after_reclaim(4, 5), 2);
        assert_eq!(slots, snapshot);
    }

    #[test]
    fn terrain_frame_validation_checks_ids_and_finite_origins() {
        let valid = [TerrainFrame {
            layer: 0,
            compressed_preview: false,
            id: TerrainId(1),
            origin: WorldPoint::from_meters([0.0, -2.0, 3.0]),
            casts_shadow: true,
        }];
        assert!(validate_terrain_frames(&valid, |id| id == TerrainId(1)).is_ok());
        assert!(matches!(
            validate_terrain_frames(&valid, |_| false),
            Err(RenderError::InvalidConfig(_))
        ));

        let mut invalid_origin = valid;
        invalid_origin[0].origin = WorldPoint::Meters([0.0, f32::NAN, 0.0]);
        assert!(matches!(
            validate_terrain_frames(&invalid_origin, |_| true),
            Err(RenderError::InvalidConfig(_))
        ));
    }

    struct ChunkBuffers {
        heights: Vec<i32>,
        weights_0: Vec<u8>,
        weights_1: Vec<u8>,
        palette: [u8; TERRAIN_PALETTE_SLOTS],
    }

    impl ChunkBuffers {
        fn flat(q: i32) -> Self {
            let mut weights_0 = vec![0; WEIGHT_VERTEX_COUNT * 4];
            for vertex in 0..WEIGHT_VERTEX_COUNT {
                weights_0[vertex * 4] = 255;
            }
            Self {
                heights: vec![q; HEIGHT_VERTEX_COUNT],
                weights_0,
                weights_1: vec![0; WEIGHT_VERTEX_COUNT * 4],
                palette: [
                    0,
                    u8::MAX,
                    u8::MAX,
                    u8::MAX,
                    u8::MAX,
                    u8::MAX,
                    u8::MAX,
                    u8::MAX,
                ],
            }
        }

        fn from_global(coord: [i32; 2], mut height: impl FnMut(i32, i32) -> i32) -> Self {
            let mut chunk = Self::flat(0);
            for z in 0..TERRAIN_BORDERED_VERTICES {
                for x in 0..TERRAIN_BORDERED_VERTICES {
                    let gx = coord[0] * TERRAIN_CHUNK_CELLS as i32 + x as i32 - 1;
                    let gz = coord[1] * TERRAIN_CHUNK_CELLS as i32 + z as i32 - 1;
                    chunk.heights[z * TERRAIN_BORDERED_VERTICES + x] = height(gx, gz);
                }
            }
            chunk
        }

        /// Every fourth vertex relative to the minimum of the selected ones.
        fn far(&self) -> (i32, Vec<u16>) {
            let mut far = Vec::new();
            for z in 0..TERRAIN_FAR_VERTICES {
                for x in 0..TERRAIN_FAR_VERTICES {
                    let row = (z * TERRAIN_FAR_STEP + 1) * TERRAIN_BORDERED_VERTICES;
                    far.push(self.heights[row + x * TERRAIN_FAR_STEP + 1]);
                }
            }
            let base = *far.iter().min().unwrap();
            (base, far.iter().map(|q| (q - base) as u16).collect())
        }

        fn data(&self) -> TerrainChunkData<'_> {
            TerrainChunkData {
                heights_q: &self.heights,
                palette: self.palette,
                weights: [&self.weights_0, &self.weights_1],
                foliage: &[[255, 0]; 256 * 256],
            }
        }

        fn selection_data(&self) -> TerrainChunkData<'_> {
            TerrainChunkData {
                heights_q: &self.heights,
                palette: self.palette,
                weights: [&[], &[]],
                foliage: &[[255, 0]; 256 * 256],
            }
        }
    }

    fn layer<'a>(
        size: [u32; 2],
        albedo: &'a [u8],
        normal: Option<&'a [u8]>,
        height: Option<&'a [u8]>,
    ) -> TerrainLayerDesc<'a> {
        TerrainLayerDesc {
            cooked: None,
            size,
            albedo,
            normal,
            height,
            tiling: 1.0,
            roughness: 0.5,
            variation: TerrainTileVariation::Free,
        }
    }

    fn desc<'a>(layers: &'a [TerrainLayerDesc<'a>]) -> TerrainDesc<'a> {
        TerrainDesc {
            layers,
            ..TerrainDesc::default()
        }
    }

    fn terrain_view(camera: [f32; 3], cell_size: f32, lod_base_distance: f32) -> TerrainView {
        TerrainView {
            camera,
            origin: [0.0; 3].into(),
            cell_size,
            lod_base_distance,
            height_step: 1.0 / 64.0,
            height_above_terrain: 0.0,
        }
    }

    fn valid_layers() -> [TerrainLayerDesc<'static>; 1] {
        [layer(
            [1, 1],
            &TEST_ALBEDO,
            Some(&TEST_NORMAL),
            Some(&TEST_HEIGHT),
        )]
    }

    fn assert_invalid_terrain(result: Result<(), RenderError>) {
        assert!(matches!(result, Err(RenderError::InvalidTerrain(_))));
    }

    fn valid_chunk_buffer() -> ChunkBuffers {
        ChunkBuffers::flat(0)
    }

    fn float_weights(weights: [u8; TERRAIN_PALETTE_SLOTS]) -> [f32; TERRAIN_PALETTE_SLOTS] {
        weights.map(|weight| f32::from(weight) / 255.0)
    }

    #[test]
    fn terrain_descriptor_rejects_each_invalid_scalar_and_map_invariant() {
        let layers = valid_layers();
        let base = desc(&layers);
        validate_terrain_desc(&base).unwrap();

        let mut invalid = base.clone();
        invalid.cell_size = 0.0;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.cell_size = f64::NAN;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.height_step = f64::INFINITY;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.height_step = f64::MIN_POSITIVE / 2.0;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.chunk_capacity = 0;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.chunk_capacity = MAX_TERRAIN_CHUNKS + 1;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.lod_base_distance = 1.0;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.lod_base_distance = f32::INFINITY;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.lod_base_distance = f32::MAX;
        invalid.cell_size = f64::from(f32::MAX);
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.height_blend_depth = 0.0;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.height_blend_depth = f32::NAN;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.height_blend_depth = 1.1;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.triplanar_threshold = -0.1;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.triplanar_threshold = f32::NAN;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.triplanar_threshold = 1.1;
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        invalid = base.clone();
        invalid.layers = &[];
        assert_invalid_terrain(validate_terrain_desc(&invalid));
        let too_many = [layers[0]; MAX_TERRAIN_LAYERS + 1];
        invalid = TerrainDesc {
            layers: &too_many,
            ..base.clone()
        };
        assert_invalid_terrain(validate_terrain_desc(&invalid));

        let zero_size = [layer([0, 1], &TEST_ALBEDO, None, None)];
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &zero_size,
            ..base.clone()
        }));
        let wrong_albedo = [layer([2, 1], &TEST_ALBEDO, None, None)];
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &wrong_albedo,
            ..base.clone()
        }));
        let wrong_normal = [layer([1, 1], &TEST_ALBEDO, Some(&[]), None)];
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &wrong_normal,
            ..base.clone()
        }));
        let wrong_height = [layer([1, 1], &TEST_ALBEDO, None, Some(&[]))];
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &wrong_height,
            ..base.clone()
        }));
        let mut bad_tiling = layers;
        bad_tiling[0].tiling = 0.0;
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &bad_tiling,
            ..base.clone()
        }));
        bad_tiling[0].tiling = f32::NAN;
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &bad_tiling,
            ..base.clone()
        }));
        let mut bad_roughness = layers;
        bad_roughness[0].roughness = f32::NAN;
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &bad_roughness,
            ..base.clone()
        }));
        bad_roughness[0].roughness = 1.1;
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &bad_roughness,
            ..base.clone()
        }));

        let mismatched_sizes = [
            layer([1, 1], &TEST_ALBEDO, None, None),
            layer([2, 1], &TEST_ALBEDO, None, None),
        ];
        assert_invalid_terrain(validate_terrain_desc(&TerrainDesc {
            layers: &mismatched_sizes,
            ..base.clone()
        }));
    }

    #[test]
    fn terrain_chunk_validation_rejects_each_format_invariant() {
        let layers = valid_layers();
        let desc = desc(&layers);
        let buffers = valid_chunk_buffer();
        validate_chunk(&desc, [0, 0], &buffers.data()).unwrap();

        let mut chunk = buffers.data();
        chunk.heights_q = &chunk.heights_q[..chunk.heights_q.len() - 1];
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &chunk));
        let mut chunk = buffers.data();
        chunk.weights[0] = &chunk.weights[0][..chunk.weights[0].len() - 1];
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &chunk));
        assert_invalid_terrain(validate_chunk(&desc, [32_768, 0], &buffers.data()));
        assert_invalid_terrain(validate_chunk(&desc, [0, -32_768], &buffers.data()));

        let mut bad = ChunkBuffers::flat(0);
        bad.palette[0] = 1;
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &bad.data()));
        let mut bad = ChunkBuffers::flat(0);
        bad.palette[1] = 0;
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &bad.data()));
        let mut bad = ChunkBuffers::flat(0);
        bad.weights_0[0] = 254;
        bad.weights_0[1] = 1;
        bad.palette[1] = u8::MAX;
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &bad.data()));
        let mut bad = ChunkBuffers::flat(0);
        bad.weights_0[0] = 254;
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &bad.data()));

        let mut bad = ChunkBuffers::flat(0);
        bad.heights[0] = 65_536;
        assert_invalid_terrain(validate_chunk(&desc, [0, 0], &bad.data()));
        let huge = ChunkBuffers::flat(i32::MAX);
        let mut large_height_desc = desc.clone();
        large_height_desc.height_step = 1.0e30;
        assert_invalid_terrain(validate_chunk(&large_height_desc, [0, 0], &huge.data()));

        let data = buffers.data();
        assert_invalid_terrain(validate_chunk_group_parts(
            desc.layers.len(),
            desc.height_step as f32,
            false,
            &[([0, 0], data), ([0, 0], data)],
        ));
    }

    #[test]
    fn chunk_validation_matches_reference_with_fixed_seed() {
        let mut seed = 811_u64;
        for iteration in 0..40 {
            let mut next = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 32) as u32
            };
            let mut heights = (0..HEIGHT_VERTEX_COUNT)
                .map(|_| (next() % 5000) as i32 - 2500)
                .collect::<Vec<_>>();
            let mut first = vec![0; WEIGHT_VERTEX_COUNT * 4];
            let second = vec![0; WEIGHT_VERTEX_COUNT * 4];
            for weights in first.as_chunks_mut::<4>().0 {
                weights[0] = next() as u8;
                weights[1] = 255 - weights[0];
            }
            let mut palette = [u8::MAX; TERRAIN_PALETTE_SLOTS];
            palette[0] = 0;
            palette[1] = 1;
            match iteration % 5 {
                0 => heights[7] = i32::MAX,
                1 => first[4] = 0,
                2 => palette[1] = u8::MAX,
                3 => palette[1] = 0,
                _ => {}
            }
            let chunk = TerrainChunkData {
                heights_q: &heights,
                palette,
                weights: [&first, &second],
                foliage: &[[255, 0]; 256 * 256],
            };
            assert_eq!(
                format!("{:?}", validate_chunk_parts(2, 0.01, false, [0, 0], &chunk)),
                format!(
                    "{:?}",
                    validate_chunk_parts_reference(2, 0.01, [0, 0], &chunk)
                )
            );
        }
    }

    #[test]
    fn terrain_normals_cover_flat_sloped_and_shared_border_vertices() {
        let flat = vec![0; HEIGHT_VERTEX_COUNT];
        let normals = terrain_normals(&flat, 0.5, 1.0).unwrap();
        assert_eq!(normals.len(), WEIGHT_VERTEX_COUNT);
        assert!(normals.iter().all(|normal| *normal == [0.0, 1.0, 0.0]));

        let slope = (0..TERRAIN_BORDERED_VERTICES)
            .flat_map(|z| (0..TERRAIN_BORDERED_VERTICES).map(move |x| (x as i32) + 2 * (z as i32)))
            .collect::<Vec<_>>();
        let normals = terrain_normals(&slope, 1.0, 1.0).unwrap();
        let expected = normalize3([-1.0, 1.0, -2.0]);
        for axis in 0..3 {
            assert!(
                (normals[128 * TERRAIN_CHUNK_VERTICES + 128][axis] - expected[axis]).abs() < 1e-6
            );
        }

        let left = ChunkBuffers::from_global([0, -1], |x, z| x + 3 * z);
        let right = ChunkBuffers::from_global([1, -1], |x, z| x + 3 * z);
        let left_normals = terrain_normals(&left.heights, 0.7, 0.02).unwrap();
        let right_normals = terrain_normals(&right.heights, 0.7, 0.02).unwrap();
        for z in 0..TERRAIN_CHUNK_VERTICES {
            let a = left_normals[z * TERRAIN_CHUNK_VERTICES + TERRAIN_CHUNK_CELLS];
            let b = right_normals[z * TERRAIN_CHUNK_VERTICES];
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }

    #[test]
    fn terrain_node_min_max_and_nearest_camera_height_use_source_quanta() {
        let coord = [0, 0];
        let mut chunk = ChunkBuffers::from_global(coord, |x, z| x + z);
        chunk.heights[40 * TERRAIN_BORDERED_VERTICES + 50] = 10_000;
        let patch = TerrainPatch {
            coord,
            level: 3,
            kind: TerrainPatchKind::Full,
            x0: 0,
            z0: 0,
            side: 128,
            edge_modes: 0,
        };
        let range = node_height_range(&chunk.heights, coord, patch).unwrap();
        assert_eq!(range.max_q, 10_000);
        assert!(range.min_q < range.max_q);
        assert_eq!(
            chunk_base(&chunk.heights),
            Some(chunk.heights.iter().copied().min().unwrap())
        );

        let chunks = [(coord, chunk.selection_data())];
        let under = terrain_height_under_camera(
            chunks
                .iter()
                .map(|(coord, chunk)| (*coord, chunk.heights_q)),
            [0.1, 100.0, 0.1],
            [0.0; 3],
            1.0,
            0.01,
        );
        assert_eq!(under, Some(0.002));
        let outside = terrain_height_under_camera(
            chunks
                .iter()
                .map(|(coord, chunk)| (*coord, chunk.heights_q)),
            [500.0, 100.0, 500.0],
            [0.0; 3],
            1.0,
            0.01,
        );
        assert!(outside.is_some_and(f32::is_finite));

        let peak =
            ChunkBuffers::from_global([0, 0], |x, z| if x == 0 && z == 0 { 5_000 } else { 0 });
        let peak_chunks = [([0, 0], peak.selection_data())];
        assert_eq!(
            terrain_height_under_camera(
                peak_chunks
                    .iter()
                    .map(|(coord, chunk)| (*coord, chunk.heights_q)),
                [0.0, 100.0, 0.0],
                [0.0; 3],
                1.0,
                0.01,
            ),
            Some(50.0)
        );
        assert_eq!(
            terrain_height_under_camera(
                peak_chunks
                    .iter()
                    .map(|(coord, chunk)| (*coord, chunk.heights_q)),
                [10.0, 100.0, 10.0],
                [0.0; 3],
                1.0,
                0.01,
            ),
            Some(0.0)
        );
    }

    #[test]
    fn terrain_height_pyramid_counts_spare_ranges_at_every_level() {
        let mut pyramid = terrain_height_pyramid(&vec![0; HEIGHT_VERTEX_COUNT]).unwrap();
        let mut expected = 0;
        for level in &mut pyramid.levels {
            level.reserve_exact(13);
            expected += size_of_val(level.as_slice()) + size_of_val(level.spare_capacity_mut());
        }
        assert!(expected > 10_920);
        assert_eq!(pyramid.memory_bytes(), expected);
    }

    #[test]
    fn terrain_height_pyramid_matches_all_selectable_node_bounds() {
        let mut chunk = ChunkBuffers::from_global([0, 0], |x, z| (x * 7 + z * 13).rem_euclid(1021));
        chunk.heights[80 * TERRAIN_BORDERED_VERTICES + 93] = 12_000;
        let pyramid = terrain_height_pyramid(&chunk.heights).unwrap();
        for side in [8_u32, 16, 32, 64, 128, 256] {
            for z in (0..=256 - side).step_by(side as usize) {
                for x in (0..=256 - side).step_by(side as usize) {
                    let patch = TerrainPatch {
                        coord: [0, 0],
                        level: side.trailing_zeros().saturating_sub(4) as u8,
                        kind: if side == 8 {
                            TerrainPatchKind::Quarter(0)
                        } else {
                            TerrainPatchKind::Full
                        },
                        x0: x as i32,
                        z0: z as i32,
                        side,
                        edge_modes: 0,
                    };
                    assert_eq!(
                        pyramid.node_range([0, 0], patch),
                        node_height_range(&chunk.heights, [0, 0], patch),
                        "node at ({x}, {z}) with side {side}"
                    );
                }
            }
        }
    }

    fn assert_leaf_coverage(chunks: &[([i32; 2], TerrainChunkData<'_>)], leaves: &[TerrainPatch]) {
        for (coord, _) in chunks {
            let mut coverage = vec![0_u8; TERRAIN_CHUNK_CELLS * TERRAIN_CHUNK_CELLS];
            let chunk_x = coord[0] * TERRAIN_CHUNK_CELLS as i32;
            let chunk_z = coord[1] * TERRAIN_CHUNK_CELLS as i32;
            for patch in leaves.iter().filter(|patch| patch.coord == *coord) {
                let x0 = (patch.x0 - chunk_x) as usize;
                let z0 = (patch.z0 - chunk_z) as usize;
                for z in z0..z0 + patch.side as usize {
                    for x in x0..x0 + patch.side as usize {
                        let cell = &mut coverage[z * TERRAIN_CHUNK_CELLS + x];
                        *cell += 1;
                        assert_eq!(*cell, 1, "overlap at chunk {coord:?}, cell ({x}, {z})");
                    }
                }
            }
            assert!(
                coverage.iter().all(|count| *count == 1),
                "coverage hole in chunk {coord:?}"
            );
        }
    }

    fn max_neighbor_level_delta(leaves: &[TerrainPatch]) -> u8 {
        let mut maximum = 0;
        for left in 0..leaves.len() {
            for right in left + 1..leaves.len() {
                if patches_share_edge(leaves[left], leaves[right]) {
                    maximum = maximum.max(leaves[left].level.abs_diff(leaves[right].level));
                }
            }
        }
        maximum
    }

    fn grid_for_cell(patch: TerrainPatch, cell: [i32; 2]) -> Option<[u8; 2]> {
        let step = 1_i32 << patch.level;
        let dx = cell[0].checked_sub(patch.x0)?;
        let dz = cell[1].checked_sub(patch.z0)?;
        if dx < 0 || dz < 0 || dx % step != 0 || dz % step != 0 {
            return None;
        }
        let grid = [(dx / step) as u8, (dz / step) as u8];
        (grid[0] <= patch.grid_width() && grid[1] <= patch.grid_width()).then_some(grid)
    }

    fn point_on_patch_edge(patch: TerrainPatch, edge: TerrainEdge, along: i32) -> [i32; 2] {
        match edge {
            TerrainEdge::West => [patch.x0, along],
            TerrainEdge::East => [patch.x1(), along],
            TerrainEdge::North => [along, patch.z0],
            TerrainEdge::South => [along, patch.z1()],
        }
    }

    fn assert_patch_pair_edge<'a>(
        left: TerrainPatch,
        left_heights: impl Into<TerrainHeights<'a>>,
        right: TerrainPatch,
        right_heights: impl Into<TerrainHeights<'a>>,
        view: TerrainView,
    ) {
        let (left_heights, right_heights) = (left_heights.into(), right_heights.into());
        let Some((left_edge, _, start, end)) = edge_overlap(left, right) else {
            panic!("patches do not share an edge: {left:?} / {right:?}");
        };
        let finer = if left.level <= right.level {
            left
        } else {
            right
        };
        let step = 1_i32 << finer.level;
        let mut along = start;
        while along <= end {
            let point = point_on_patch_edge(left, left_edge, along);
            if left.level == right.level {
                if let (Some(left_grid), Some(right_grid)) =
                    (grid_for_cell(left, point), grid_for_cell(right, point))
                {
                    let left_position =
                        morphed_terrain_vertex(left_heights, left, left_grid, view).unwrap();
                    let right_position =
                        morphed_terrain_vertex(right_heights, right, right_grid, view).unwrap();
                    assert_eq!(
                        left_position.map(f32::to_bits),
                        right_position.map(f32::to_bits)
                    );
                }
            } else {
                let (fine, fine_heights, coarse, coarse_heights) = if left.level < right.level {
                    (left, left_heights, right, right_heights)
                } else {
                    (right, right_heights, left, left_heights)
                };
                if let Some(fine_grid) = grid_for_cell(fine, point) {
                    let fine_position =
                        morphed_terrain_vertex(fine_heights, fine, fine_grid, view).unwrap();
                    let snapped = [
                        fine.x0 + i32::from(fine_grid[0] & !1) * (1_i32 << fine.level),
                        fine.z0 + i32::from(fine_grid[1] & !1) * (1_i32 << fine.level),
                    ];
                    let coarse_grid = grid_for_cell(coarse, snapped).unwrap();
                    let coarse_position =
                        morphed_terrain_vertex(coarse_heights, coarse, coarse_grid, view).unwrap();
                    assert_eq!(
                        fine_position.map(f32::to_bits),
                        coarse_position.map(f32::to_bits)
                    );
                }
            }
            along += step;
        }
    }

    fn patch(
        coord: [i32; 2],
        level: u8,
        kind: TerrainPatchKind,
        x0: i32,
        z0: i32,
        side: u32,
    ) -> TerrainPatch {
        TerrainPatch {
            coord,
            level,
            kind,
            x0,
            z0,
            side,
            edge_modes: 0,
        }
    }

    fn selected_surface_height(
        heights_q: &[i32],
        leaves: &[TerrainPatch],
        view: TerrainView,
        x: f32,
        z: f32,
    ) -> f32 {
        let selected = leaves
            .iter()
            .copied()
            .find(|patch| {
                x >= patch.x0 as f32
                    && x < patch.x1() as f32
                    && z >= patch.z0 as f32
                    && z < patch.z1() as f32
            })
            .expect("selection covers the sampled terrain point");
        let point = [
            view.origin.base[0] + x * view.cell_size,
            view.origin.base[2] + z * view.cell_size,
        ];
        let width = selected.grid_width();
        let triangle_height = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| {
            let ab = [b[0] - a[0], b[2] - a[2]];
            let ac = [c[0] - a[0], c[2] - a[2]];
            let ap = [point[0] - a[0], point[1] - a[2]];
            let determinant = ab[0] * ac[1] - ac[0] * ab[1];
            if determinant.abs() <= 1e-6 {
                return None;
            }
            let weight_b = (ap[0] * ac[1] - ac[0] * ap[1]) / determinant;
            let weight_c = (ab[0] * ap[1] - ap[0] * ab[1]) / determinant;
            let weight_a = 1.0 - weight_b - weight_c;
            if weight_a < -1e-5 || weight_b < -1e-5 || weight_c < -1e-5 {
                return None;
            }
            Some(a[1] * weight_a + b[1] * weight_b + c[1] * weight_c)
        };
        for grid_z in 0..width {
            for grid_x in 0..width {
                let a = morphed_terrain_vertex(heights_q, selected, [grid_x, grid_z], view)
                    .expect("selected patch vertices are valid");
                let b = morphed_terrain_vertex(heights_q, selected, [grid_x, grid_z + 1], view)
                    .expect("selected patch vertices are valid");
                let c = morphed_terrain_vertex(heights_q, selected, [grid_x + 1, grid_z + 1], view)
                    .expect("selected patch vertices are valid");
                let d = morphed_terrain_vertex(heights_q, selected, [grid_x + 1, grid_z], view)
                    .expect("selected patch vertices are valid");
                if let Some(height) = triangle_height(a, b, c).or_else(|| triangle_height(a, c, d))
                {
                    return height;
                }
            }
        }
        panic!("morphed patch mesh does not cover the sampled terrain point");
    }

    #[test]
    fn terrain_cdlod_selection_covers_four_chunk_seams_and_high_relief_without_gaps() {
        let coords = [[-1, -1], [0, -1], [-1, 0], [0, 0], [1, 0], [0, 1], [1, 1]];
        let buffers = coords
            .iter()
            .map(|coord| {
                ChunkBuffers::from_global(*coord, |x, z| {
                    if x == 0 && z == 0 {
                        5_000
                    } else {
                        (x + z).rem_euclid(32)
                    }
                })
            })
            .collect::<Vec<_>>();
        let chunks = coords
            .iter()
            .copied()
            .zip(buffers.iter().map(ChunkBuffers::selection_data))
            .collect::<Vec<_>>();
        let cameras = [
            [0.0, 10.0, 0.0],
            [256.0, 40.0, 256.0],
            [128.0, 1_000.0, 128.0],
            [-256.0, 35.0, 0.0],
            [400.0, 80.0, 256.0],
        ];
        for camera in cameras {
            let mut view = terrain_view(camera, 1.0, 57.0);
            view.height_above_terrain = (camera[1] - 40.0).max(0.0);
            let mut leaves = Vec::new();
            prepare_terrain_patches(coords, view, &mut leaves);
            assert!(!leaves.is_empty());
            assert_leaf_coverage(&chunks, &leaves);
            assert!(max_neighbor_level_delta(&leaves) <= 1);
            let mut balanced = leaves.clone();
            balance_terrain_patches(&mut balanced);
            assert_eq!(
                leaves, balanced,
                "legal distance must already be 2:1 balanced"
            );
        }
    }

    #[test]
    fn terrain_cdlod_balance_repairs_artificially_small_lod_distance() {
        let coords = [[0, 0], [1, 0], [0, 1], [1, 1]];
        let buffers = coords
            .iter()
            .map(|coord| ChunkBuffers::from_global(*coord, |x, z| x + z))
            .collect::<Vec<_>>();
        let chunks = coords
            .iter()
            .copied()
            .zip(buffers.iter().map(ChunkBuffers::selection_data))
            .collect::<Vec<_>>();
        let mut leaves = vec![patch([0, 0], 4, TerrainPatchKind::Full, 0, 0, 256)];
        for z in 0..16 {
            for x in 0..16 {
                leaves.push(patch(
                    [1, 0],
                    0,
                    TerrainPatchKind::Full,
                    256 + x * 16,
                    z * 16,
                    16,
                ));
            }
        }
        assert_leaf_coverage(&chunks[..2], &leaves);
        assert!(max_neighbor_level_delta(&leaves) > 1);
        let mut balanced = leaves;
        balance_terrain_patches(&mut balanced);
        assert_leaf_coverage(&chunks[..2], &balanced);
        assert_eq!(max_neighbor_level_delta(&balanced), 1);
    }

    #[test]
    fn terrain_selection_is_deterministic_and_culling_keeps_leaf_geometry_unchanged() {
        let coords = [[0, 0], [1, 0]];
        let buffers = coords
            .iter()
            .map(|coord| ChunkBuffers::from_global(*coord, |x, z| x - z))
            .collect::<Vec<_>>();
        let view = terrain_view([40.0, 20.0, 20.0], 1.0, 57.0);
        let mut first = Vec::new();
        let mut second = Vec::new();
        prepare_terrain_patches(coords, view, &mut first);
        prepare_terrain_patches(coords, view, &mut second);
        assert_eq!(first, second);

        let frustum = Frustum::from_view_projection([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let ranges = buffers
            .iter()
            .map(|buffer| terrain_height_pyramid(&buffer.heights).unwrap())
            .collect::<Vec<_>>();
        let mut visible_chunks = Vec::new();
        let mut visible = Vec::new();
        cull_terrain_patches(
            coords,
            &first,
            frustum,
            &mut visible_chunks,
            &mut visible,
            |coord, patch| {
                let index = coords.iter().position(|item| *item == coord).unwrap();
                terrain_patch_bounds(&ranges[index], coord, patch, view)
            },
        );
        assert!(visible.iter().all(|patch| first.contains(patch)));
        assert!(visible.len() <= first.len());
        assert!(visible.iter().all(|patch| {
            terrain_patch_bounds(
                &ranges[coords
                    .iter()
                    .position(|coord| *coord == patch.coord)
                    .unwrap()],
                patch.coord,
                *patch,
                view,
            )
            .is_some()
        }));
    }

    #[test]
    fn terrain_edge_segments_encode_symmetric_modes_for_full_quarter_and_fine_neighbors() {
        let mut leaves = [
            patch([0, 0], 2, TerrainPatchKind::Full, 192, 192, 64),
            patch([1, 0], 2, TerrainPatchKind::Quarter(0), 256, 192, 32),
            patch([1, 0], 1, TerrainPatchKind::Full, 256, 224, 32),
        ];
        assign_terrain_edge_modes(&mut leaves);
        let full = leaves[0];
        let quarter = leaves[1];
        let fine = leaves[2];
        assert_eq!(edge_mode(full, TerrainEdge::East, 0), TerrainEdgeMode::Same);
        assert_eq!(edge_mode(full, TerrainEdge::East, 1), TerrainEdgeMode::Same);
        assert_eq!(
            edge_mode(full, TerrainEdge::East, 2),
            TerrainEdgeMode::Smaller
        );
        assert_eq!(
            edge_mode(full, TerrainEdge::East, 3),
            TerrainEdgeMode::Smaller
        );
        assert_eq!(
            edge_mode(quarter, TerrainEdge::West, 0),
            TerrainEdgeMode::Same
        );
        assert_eq!(
            edge_mode(quarter, TerrainEdge::South, 0),
            TerrainEdgeMode::Smaller
        );
        assert_eq!(
            edge_mode(fine, TerrainEdge::West, 0),
            TerrainEdgeMode::Larger
        );
        assert_eq!(
            edge_mode(fine, TerrainEdge::North, 0),
            TerrainEdgeMode::Larger
        );
        assert_eq!(std::mem::size_of_val(&full.edge_modes), 4);
    }

    #[test]
    fn terrain_actual_edges_match_bit_exactly_in_all_orientations_and_lod_pairs() {
        let view = TerrainView {
            origin: [13.25, -5.5, 2.75].into(),
            camera: [-5_000_000.0, 100.0, 4_000_000.0],
            cell_size: 0.7,
            lod_base_distance: 60.0,
            height_step: 1.0 / 64.0,
            height_above_terrain: 4.0,
        };
        let cases = [
            (TerrainEdge::East, [32_766, -32_767], [32_767, -32_767]),
            (TerrainEdge::West, [32_767, -32_767], [32_766, -32_767]),
            (TerrainEdge::South, [-32_767, -32_767], [-32_767, -32_766]),
            (TerrainEdge::North, [-32_767, -32_766], [-32_767, -32_767]),
        ];
        for (orientation, coord_a, coord_b) in cases {
            for level_b in [2, 1] {
                let side_a = (PATCH_CELLS as u32) << 2;
                let side_b = (PATCH_CELLS as u32) << level_b;
                let (local_ax, local_az, local_bx, local_bz) = match orientation {
                    TerrainEdge::East => (192, 64, 0, 64),
                    TerrainEdge::West => (0, 64, 256 - side_b as i32, 64),
                    TerrainEdge::South => (64, 192, 64, 0),
                    TerrainEdge::North => (64, 0, 64, 256 - side_b as i32),
                };
                let (coord_a, coord_b) = (coord_a, coord_b);
                let patch_a = patch(
                    coord_a,
                    2,
                    TerrainPatchKind::Full,
                    coord_a[0] * 256 + local_ax,
                    coord_a[1] * 256 + local_az,
                    side_a,
                );
                let patch_b = patch(
                    coord_b,
                    level_b,
                    TerrainPatchKind::Full,
                    coord_b[0] * 256 + local_bx,
                    coord_b[1] * 256 + local_bz,
                    side_b,
                );
                let heights_a = ChunkBuffers::from_global(coord_a, |x, z| x + 2 * z);
                let heights_b = ChunkBuffers::from_global(coord_b, |x, z| x + 2 * z);
                let mut leaves = [patch_a, patch_b];
                assign_terrain_edge_modes(&mut leaves);
                assert_patch_pair_edge(
                    leaves[0],
                    &heights_a.heights,
                    leaves[1],
                    &heights_b.heights,
                    view,
                );
            }
        }
    }

    #[test]
    fn terrain_full_patch_edge_matches_a_quarter_and_a_finer_leaf_across_chunk_boundary() {
        let coords = [[0, 0], [1, 0]];
        let a = ChunkBuffers::from_global(coords[0], |x, z| 100 + x + 2 * z);
        let b = ChunkBuffers::from_global(coords[1], |x, z| 100 + x + 2 * z);
        let mut leaves = [
            patch([0, 0], 2, TerrainPatchKind::Full, 192, 192, 64),
            patch([1, 0], 2, TerrainPatchKind::Quarter(0), 256, 192, 32),
            patch([1, 0], 1, TerrainPatchKind::Full, 256, 224, 32),
        ];
        assign_terrain_edge_modes(&mut leaves);
        let view = terrain_view([255.0, 25.0, 220.0], 1.0, 60.0);
        let heights_for = |coord: [i32; 2]| {
            if coord == [0, 0] {
                &a.heights
            } else {
                &b.heights
            }
        };
        for left in 0..leaves.len() {
            for right in left + 1..leaves.len() {
                if patches_share_edge(leaves[left], leaves[right]) {
                    assert_patch_pair_edge(
                        leaves[left],
                        heights_for(leaves[left].coord),
                        leaves[right],
                        heights_for(leaves[right].coord),
                        view,
                    );
                }
            }
        }
    }

    #[test]
    fn terrain_selected_and_balanced_edges_are_bit_exact_at_a_four_chunk_seam() {
        let coords = [[-1, -1], [0, -1], [-1, 0], [0, 0]];
        let buffers = coords
            .iter()
            .map(|coord| ChunkBuffers::from_global(*coord, |x, z| 500 + x + 2 * z))
            .collect::<Vec<_>>();
        let chunks = coords
            .iter()
            .copied()
            .zip(buffers.iter().map(ChunkBuffers::selection_data))
            .collect::<Vec<_>>();
        let view = TerrainView {
            camera: [0.0, 40.0, 0.0],
            origin: [17.25, -3.0, 9.75].into(),
            cell_size: 0.7,
            lod_base_distance: 40.0,
            height_step: 1.0 / 64.0,
            height_above_terrain: 8.0,
        };
        let mut leaves = Vec::new();
        prepare_terrain_patches(coords, view, &mut leaves);
        assert_leaf_coverage(&chunks, &leaves);
        for left in 0..leaves.len() {
            for right in left + 1..leaves.len() {
                if !patches_share_edge(leaves[left], leaves[right]) {
                    continue;
                }
                let heights_for = |coord: [i32; 2]| {
                    &buffers[coords.iter().position(|item| *item == coord).unwrap()].heights
                };
                assert_patch_pair_edge(
                    leaves[left],
                    heights_for(leaves[left].coord),
                    leaves[right],
                    heights_for(leaves[right].coord),
                    view,
                );
            }
        }
    }

    /// Four chunks around the origin with every far/full combination.
    #[test]
    fn far_and_full_chunks_share_bit_exact_edges_and_corners() {
        let coords = [[-1, -1], [0, -1], [-1, 0], [0, 0]];
        let buffers = coords.map(|coord| {
            ChunkBuffers::from_global(coord, |x, z| {
                300 + ((x * 37 + z * 91) ^ (x * z / 3)).rem_euclid(700)
            })
        });
        let far = buffers.each_ref().map(ChunkBuffers::far);
        for mask in 0..16_u32 {
            let index = |coord: [i32; 2]| coords.iter().position(|item| *item == coord);
            let is_far = |coord| index(coord).is_some_and(|index| mask >> index & 1 == 1);
            let heights = |coord| {
                let index = index(coord).unwrap();
                if is_far(coord) {
                    let (base, heights) = &far[index];
                    TerrainHeights::Far {
                        base: *base,
                        heights,
                    }
                } else {
                    TerrainHeights::Full(&buffers[index].heights)
                }
            };
            for camera in [
                [0.0, 12.0, 0.0],
                [-90.0, 9.0, -60.0],
                [3.0, 9.0, 130.0],
                [120.0, 400.0, -200.0],
            ] {
                let mut view = terrain_view(camera, 1.0, 57.0);
                view.height_above_terrain = terrain_height_under_camera(
                    coords.iter().map(|coord| (*coord, heights(*coord))),
                    camera,
                    view.origin,
                    view.cell_size,
                    view.height_step,
                )
                .map(|height| (camera[1] - height).max(0.0))
                .unwrap();
                let mut leaves = Vec::new();
                let chunks = coords.map(|coord| TerrainChunkLod::new(coord, is_far));
                prepare_terrain_patches(chunks, view, &mut leaves);
                let covered = coords
                    .iter()
                    .copied()
                    .zip(buffers.iter().map(ChunkBuffers::selection_data))
                    .collect::<Vec<_>>();
                assert_leaf_coverage(&covered, &leaves);
                assert!(max_neighbor_level_delta(&leaves) <= 1);
                for patch in &leaves {
                    if is_far(patch.coord) {
                        assert!(patch.level >= 2, "{patch:?}");
                        assert!(
                            terrain_far_height_pyramid(
                                far[index(patch.coord).unwrap()].0,
                                &far[index(patch.coord).unwrap()].1
                            )
                            .unwrap()
                            .node_range(patch.coord, *patch)
                            .is_some()
                        );
                    }
                }
                let mut corners = Vec::new();
                for left in 0..leaves.len() {
                    for right in left + 1..leaves.len() {
                        let (left, right) = (leaves[left], leaves[right]);
                        if patches_share_edge(left, right) {
                            assert_patch_pair_edge(
                                left,
                                heights(left.coord),
                                right,
                                heights(right.coord),
                                view,
                            );
                        }
                    }
                    if let Some(grid) = grid_for_cell(leaves[left], [0, 0]) {
                        let coord = leaves[left].coord;
                        corners.push(
                            morphed_terrain_vertex(heights(coord), leaves[left], grid, view)
                                .unwrap()
                                .map(f32::to_bits),
                        );
                    }
                }
                assert_eq!(corners.len(), 4);
                assert!(corners.iter().all(|corner| *corner == corners[0]));
            }
        }
    }

    #[test]
    fn far_chunk_geometry_equals_the_full_chunk_at_its_levels() {
        let buffer = ChunkBuffers::from_global([0, 0], |x, z| (x * x / 7 - z * 3).rem_euclid(5000));
        let (base, heights) = buffer.far();
        let far = TerrainHeights::Far {
            base,
            heights: &heights,
        };
        // From the root distance of level 4 the far chunk replaces the full one unnoticed.
        for (camera, level) in [([128.0, 0.0, -920.0], 4), ([128.0, 0.0, -460.0], 4)] {
            let view = terrain_view(camera, 1.0, 57.0);
            let mut full = Vec::new();
            prepare_terrain_patches([[0, 0]], view, &mut full);
            let mut coarse = Vec::new();
            prepare_terrain_patches([TerrainChunkLod::new([0, 0], |_| true)], view, &mut coarse);
            assert_eq!(full, coarse);
            assert_eq!(full[0].level, level);
            for patch in full {
                for grid in (0..=16).flat_map(|z| (0..=16).map(move |x| [x, z])) {
                    assert_eq!(
                        morphed_terrain_vertex(&buffer.heights, patch, grid, view),
                        morphed_terrain_vertex(far, patch, grid, view),
                    );
                }
            }
        }
    }

    #[test]
    fn far_heights_are_used_under_and_beside_the_camera() {
        let buffer = ChunkBuffers::from_global([0, 0], |x, z| 1000 + 4 * x + 8 * z);
        let (base, heights) = buffer.far();
        let height = |camera| {
            let far = TerrainHeights::Far {
                base,
                heights: &heights,
            };
            terrain_height_under_camera([([0, 0], far)].into_iter(), camera, [0.0; 3], 1.0, 0.5)
        };
        let full = |camera| {
            terrain_height_under_camera(
                [([0, 0], &buffer.heights)].into_iter(),
                camera,
                [0.0; 3],
                1.0,
                0.5,
            )
        };
        for camera in [[10.5, 0.0, 77.25], [256.0, 0.0, 256.0], [-40.0, 0.0, 8.0]] {
            assert_eq!(height(camera), full(camera), "{camera:?}");
        }
    }

    #[test]
    fn far_chunks_are_validated_with_the_description() {
        let layers = valid_layers();
        let heights = vec![0_u16; TERRAIN_FAR_VERTICES * TERRAIN_FAR_VERTICES];
        let normals = vec![[0_i8; 2]; heights.len()];
        let weights = vec![[255, 0, 0, 0, 0, 0, 0, 0]; heights.len()];
        let mut palette = [u8::MAX; TERRAIN_PALETTE_SLOTS];
        palette[0] = 0;
        let chunk = TerrainFarChunkData {
            coord: [-3, 2],
            base: -40,
            heights: &heights,
            normals: &normals,
            palette,
            weights: &weights,
        };
        let check = |chunks: &[TerrainFarChunkData<'_>]| {
            validate_terrain_desc(&TerrainDesc {
                far_chunks: chunks,
                ..desc(&layers)
            })
        };
        check(&[chunk]).unwrap();
        assert_invalid_terrain(check(&[chunk, chunk]));
        for invalid in [
            TerrainFarChunkData {
                coord: [40_000, 0],
                ..chunk
            },
            TerrainFarChunkData {
                heights: &heights[1..],
                ..chunk
            },
            TerrainFarChunkData {
                base: i32::MAX,
                ..chunk
            },
            TerrainFarChunkData {
                palette: [7; TERRAIN_PALETTE_SLOTS],
                ..chunk
            },
            TerrainFarChunkData {
                weights: &vec![[254, 0, 0, 0, 0, 0, 0, 0]; heights.len()],
                ..chunk
            },
        ] {
            assert_invalid_terrain(check(&[invalid]));
        }
    }

    #[test]
    fn terrain_surface_is_continuous_across_real_selection_threshold() {
        let source = ChunkBuffers::from_global([0, 0], |x, z| {
            10_000 + (x * 37 + z * 53 + x * z).rem_euclid(801) - 400
        });
        let coordinates = [[0, 0]];
        let make_view_and_leaves = |camera_x| {
            let camera = [camera_x, 0.0, 112.0];
            let height = terrain_height_under_camera(
                std::iter::once(([0, 0], source.heights.as_slice())),
                camera,
                [0.0; 3],
                1.0,
                0.01,
            )
            .unwrap();
            let view = TerrainView {
                camera,
                origin: [0.0; 3].into(),
                cell_size: 1.0,
                lod_base_distance: 60.0,
                height_step: 0.01,
                height_above_terrain: (camera[1] - height).max(0.0),
            };
            let mut leaves = Vec::new();
            prepare_terrain_patches(coordinates, view, &mut leaves);
            (view, leaves)
        };
        let (before_view, before) = make_view_and_leaves(35.999);
        let (after_view, after) = make_view_and_leaves(36.001);
        let sample = [107.3, 104.8];
        let before_patch = before
            .iter()
            .find(|patch| {
                sample[0] >= patch.x0 as f32
                    && sample[0] < patch.x1() as f32
                    && sample[1] >= patch.z0 as f32
                    && sample[1] < patch.z1() as f32
            })
            .unwrap();
        let after_patch = after
            .iter()
            .find(|patch| {
                sample[0] >= patch.x0 as f32
                    && sample[0] < patch.x1() as f32
                    && sample[1] >= patch.z0 as f32
                    && sample[1] < patch.z1() as f32
            })
            .unwrap();
        assert_eq!(before_patch.level, 1);
        assert_eq!(after_patch.level, 0);
        let before_surface =
            selected_surface_height(&source.heights, &before, before_view, sample[0], sample[1]);
        let after_surface =
            selected_surface_height(&source.heights, &after, after_view, sample[0], sample[1]);
        assert!(
            (before_surface - after_surface).abs() <= 1e-4,
            "surface changed across LOD selection: before={before_surface}, after={after_surface}, before_patch={before_patch:?}, after_patch={after_patch:?}"
        );

        let root = patch([0, 0], MAX_LOD, TerrainPatchKind::Full, 0, 0, 256);
        let root_position =
            morphed_terrain_vertex(&source.heights, root, [1, 1], before_view).unwrap();
        let current = canonical_terrain_vertex(
            [0, 0],
            [16, 16],
            source.heights[17 * 259 + 17],
            [0.0; 3],
            1.0,
            0.01,
        );
        assert_eq!(root_position.map(f32::to_bits), current.map(f32::to_bits));
        assert!(root_position.into_iter().all(f32::is_finite));
    }

    #[test]
    fn terrain_split_vertex_is_canonical_for_neighbor_chunks_and_exact_integer_coordinates() {
        let origin = [31.25, -17.5, 9.75];
        let cell_size = 0.7;
        let height_step = 1.0 / 64.0;
        for (left_coord, right_coord) in [
            ([0, 0], [1, 0]),
            ([-1, 0], [0, 0]),
            ([0, -1], [0, 0]),
            ([0, 0], [0, 1]),
            ([32_766, -32_767], [32_767, -32_767]),
        ] {
            let left_heights = ChunkBuffers::from_global(left_coord, |x, z| x + 2 * z);
            let right_heights = ChunkBuffers::from_global(right_coord, |x, z| x + 2 * z);
            let (left_local, right_local) = if left_coord[0] != right_coord[0] {
                ([256, 73], [0, 73])
            } else {
                ([73, 256], [73, 0])
            };
            let left_q = left_heights.heights
                [(left_local[1] as usize + 1) * 259 + left_local[0] as usize + 1];
            let right_q = right_heights.heights
                [(right_local[1] as usize + 1) * 259 + right_local[0] as usize + 1];
            assert_eq!(left_q, right_q);
            let a = canonical_terrain_vertex(
                left_coord,
                left_local,
                left_q,
                origin,
                cell_size,
                height_step,
            );
            let b = canonical_terrain_vertex(
                right_coord,
                right_local,
                right_q,
                origin,
                cell_size,
                height_step,
            );
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }

    fn hash_cell_point(cell: [i32; 2], jitter: f32) -> [f32; 2] {
        let hash_cell = [
            cell[0].rem_euclid(TERRAIN_VORONOI_PERIOD),
            cell[1].rem_euclid(TERRAIN_VORONOI_PERIOD),
        ];
        let transform = terrain_cell_transform(
            hash_cell,
            11,
            TerrainProjection::Xz,
            TerrainTileVariation::Free,
            jitter,
        );
        [
            cell[0] as f32 + transform.point[0] - hash_cell[0] as f32,
            cell[1] as f32 + transform.point[1] - hash_cell[1] as f32,
        ]
    }

    fn band_cells_5x5(
        coordinate: [f32; 2],
        mut point_for_cell: impl FnMut([i32; 2]) -> [f32; 2],
    ) -> Vec<[i32; 2]> {
        let base = [coordinate[0].floor() as i32, coordinate[1].floor() as i32];
        let mut candidates = Vec::new();
        for dz in -2..=2 {
            for dx in -2..=2 {
                let cell = [base[0] + dx, base[1] + dz];
                let point = point_for_cell(cell);
                let x = coordinate[0] - point[0];
                let y = coordinate[1] - point[1];
                candidates.push((cell, (x * x + y * y).sqrt()));
            }
        }
        let minimum = candidates
            .iter()
            .map(|candidate| candidate.1)
            .fold(f32::INFINITY, f32::min);
        candidates
            .into_iter()
            .filter_map(|(cell, distance)| {
                (distance - minimum < TERRAIN_VORONOI_BLEND_WIDTH).then_some([
                    cell[0].rem_euclid(TERRAIN_VORONOI_PERIOD),
                    cell[1].rem_euclid(TERRAIN_VORONOI_PERIOD),
                ])
            })
            .collect()
    }

    #[test]
    fn terrain_voronoi_3x3_matches_5x5_for_random_negative_periodic_and_corner_samples() {
        let mut seed = 0x5eed_1234_u32;
        for index in 0..600 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((seed >> 8) as i32 % 6000) as f32 / 97.0
                + if index % 2 == 0 { -22.0 } else { 0.0 };
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let z = ((seed >> 8) as i32 % 6000) as f32 / 101.0
                + if index % 3 == 0 { -11.0 } else { 0.0 };
            let coordinate = [x, z];
            let three = terrain_voronoi_weights(
                coordinate,
                [0, 0],
                11,
                TerrainProjection::Xz,
                TerrainTileVariation::Free,
            );
            let found = three
                .iter()
                .map(|candidate| candidate.cell)
                .collect::<Vec<_>>();
            let five = band_cells_5x5(coordinate, |cell| {
                hash_cell_point(cell, TERRAIN_VORONOI_JITTER)
            });
            assert!(
                five.iter().all(|cell| found.contains(cell)),
                "sample {coordinate:?}: {five:?} vs {found:?}"
            );
            assert!(
                (three.iter().map(|candidate| candidate.weight).sum::<f32>() - 1.0).abs() < 1e-5
            );
        }

        let corner_layout = |coordinate: [f32; 2], jitter: f32, cell: [i32; 2]| {
            let half = jitter * 0.5;
            let axis = |center: f32, sample: f32| {
                let low = center + 0.5 - half;
                let high = center + 0.5 + half;
                if (low - sample).abs() >= (high - sample).abs() {
                    low
                } else {
                    high
                }
            };
            [
                axis(cell[0] as f32, coordinate[0]),
                axis(cell[1] as f32, coordinate[1]),
            ]
        };
        let coordinate = [0.99, 0.01];
        let corner_three = search_voronoi_cells(
            coordinate,
            [0, 0],
            11,
            TerrainProjection::Xz,
            TerrainTileVariation::Free,
            TERRAIN_VORONOI_JITTER,
            |cell| corner_layout(coordinate, TERRAIN_VORONOI_JITTER, cell),
        );
        let corner_found = corner_three
            .iter()
            .map(|candidate| candidate.cell)
            .collect::<Vec<_>>();
        let corner_five = band_cells_5x5(coordinate, |cell| {
            corner_layout(coordinate, TERRAIN_VORONOI_JITTER, cell)
        });
        assert!(corner_five.iter().all(|cell| corner_found.contains(cell)));
    }

    #[test]
    fn terrain_voronoi_jitter_085_counterexample_is_caught_by_the_test() {
        let coordinate = [0.99, 0.01];
        let jitter = 0.85;
        let corner_point = |cell: [i32; 2]| {
            if cell == [2, 0] {
                [
                    cell[0] as f32 + 0.5 - jitter * 0.5,
                    cell[1] as f32 + 0.5 - jitter * 0.5,
                ]
            } else {
                let half = jitter * 0.5;
                let axis = |center: f32, sample: f32| {
                    let low = center + 0.5 - half;
                    let high = center + 0.5 + half;
                    if (low - sample).abs() >= (high - sample).abs() {
                        low
                    } else {
                        high
                    }
                };
                [
                    axis(cell[0] as f32, coordinate[0]),
                    axis(cell[1] as f32, coordinate[1]),
                ]
            }
        };
        let three = search_voronoi_cells(
            coordinate,
            [0, 0],
            11,
            TerrainProjection::Xz,
            TerrainTileVariation::Free,
            jitter,
            corner_point,
        );
        let nearest_3x3 = three
            .iter()
            .map(|candidate| candidate.distance)
            .fold(f32::INFINITY, f32::min);
        let nearest_5x5 = band_cells_5x5(coordinate, corner_point);
        assert!(nearest_5x5.contains(&[2, 0]));
        let outside = corner_point([2, 0]);
        let dx = coordinate[0] - outside[0];
        let dy = coordinate[1] - outside[1];
        let outside_distance = (dx * dx + dy * dy).sqrt();
        assert!(
            outside_distance < nearest_3x3,
            "the old 0.85 jitter search misses its nearest cell"
        );
    }

    #[test]
    fn terrain_voronoi_band_weights_are_continuous_at_pair_swap_and_triple_junctions() {
        let custom = |coordinate: [f32; 2], point_for_cell: &dyn Fn([i32; 2]) -> [f32; 2]| {
            search_voronoi_cells(
                coordinate,
                [0, 0],
                3,
                TerrainProjection::Xy,
                TerrainTileVariation::Offset,
                0.45,
                point_for_cell,
            )
        };
        let points = |cell: [i32; 2]| match cell {
            [0, 0] => [0.0, 0.0],
            [1, 0] => [1.0, 0.0],
            [0, 1] => [0.0, 1.0],
            _ => [100.0 + cell[0] as f32, 100.0 + cell[1] as f32],
        };
        let left = custom([0.3999, 0.4], &points);
        let right = custom([0.4001, 0.4], &points);
        for cell in [[0, 0], [1, 0], [0, 1]] {
            let weight = |items: &[TerrainCellWeight]| {
                items
                    .iter()
                    .find(|item| item.cell == cell)
                    .map_or(0.0, |item| item.weight)
            };
            assert!((weight(&left) - weight(&right)).abs() < 0.002);
        }
        let two_way = custom([0.5, 0.0], &|cell| match cell {
            [0, 0] => [0.0, 0.0],
            [1, 0] => [1.0, 0.0],
            _ => [100.0, 100.0],
        });
        assert_eq!(two_way.len(), 2);
        assert!((two_way[0].weight - 0.5).abs() < 1e-6);
        assert!((two_way[1].weight - 0.5).abs() < 1e-6);
        let triple_points = |cell: [i32; 2]| match cell {
            [0, 0] => [0.5, 0.4],
            [1, 0] => [0.413_397_46, 0.55],
            [0, 1] => [0.586_602_54, 0.55],
            _ => [100.0 + cell[0] as f32, 100.0 + cell[1] as f32],
        };
        let triple = custom([0.5, 0.5], &triple_points);
        assert_eq!(triple.len(), 3);
        assert!(
            triple
                .iter()
                .all(|item| (item.weight - 1.0 / 3.0).abs() < 1e-5)
        );
        let outside = custom([0.5, 0.5], &|cell| match cell {
            [0, 0] => [0.5, 0.5],
            [1, 0] => [0.71, 0.5],
            _ => [100.0, 100.0],
        });
        assert_eq!(outside.len(), 1);
        assert_eq!(outside[0].weight, 1.0);
    }

    #[test]
    fn terrain_cell_hash_and_variation_modes_are_periodic_and_orthonormal() {
        for projection in [
            TerrainProjection::Xy,
            TerrainProjection::Yz,
            TerrainProjection::Xz,
        ] {
            let base = terrain_cell_transform(
                [-7, 255],
                9,
                projection,
                TerrainTileVariation::Free,
                TERRAIN_VORONOI_JITTER,
            );
            let periodic = terrain_cell_transform(
                [249, 511],
                9,
                projection,
                TerrainTileVariation::Free,
                TERRAIN_VORONOI_JITTER,
            );
            assert!((base.point[0] + 7.0 - (periodic.point[0] - 249.0)).abs() < 1e-4);
            assert!((base.point[1] - 255.0 - (periodic.point[1] - 511.0)).abs() < 1e-4);
            assert_eq!(base.offset, periodic.offset);
            assert_eq!(base.rotation, periodic.rotation);
            let [r0, r1] = base.rotation;
            assert!((r0[0] * r0[0] + r0[1] * r0[1] - 1.0).abs() < 1e-5);
            assert!((r1[0] * r1[0] + r1[1] * r1[1] - 1.0).abs() < 1e-5);
            assert!((r0[0] * r1[0] + r0[1] * r1[1]).abs() < 1e-5);
        }
        let cell = [17, -4];
        let offset = terrain_cell_transform(
            cell,
            2,
            TerrainProjection::Yz,
            TerrainTileVariation::Offset,
            TERRAIN_VORONOI_JITTER,
        );
        assert_eq!(offset.rotation, [[1.0, 0.0], [0.0, 1.0]]);
        let off = terrain_cell_transform(
            cell,
            2,
            TerrainProjection::Yz,
            TerrainTileVariation::Off,
            TERRAIN_VORONOI_JITTER,
        );
        assert_eq!(off.offset, [0.0, 0.0]);
        assert_eq!(off.rotation, [[1.0, 0.0], [0.0, 1.0]]);
        assert_eq!(off.point, [cell[0] as f32 + 0.5, cell[1] as f32 + 0.5]);
        let turns = terrain_cell_transform(
            cell,
            2,
            TerrainProjection::Yz,
            TerrainTileVariation::QuarterTurns,
            TERRAIN_VORONOI_JITTER,
        );
        assert!(
            [
                [[1.0, 0.0], [0.0, 1.0]],
                [[0.0, -1.0], [1.0, 0.0]],
                [[-1.0, 0.0], [0.0, -1.0]],
                [[0.0, 1.0], [-1.0, 0.0]],
            ]
            .contains(&turns.rotation)
        );
        let normal = rotate_tangent_normal(turns.rotation, [1.0, 0.0, 1.0]);
        let projected_back = rotate_uv(turns.rotation, [normal[0], normal[1]]);
        assert!((projected_back[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!(projected_back[1].abs() < 1e-6);
    }

    #[test]
    fn terrain_triplanar_weights_transition_smoothly_and_reflect_all_sides() {
        let threshold = DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD;
        let normal_at = |y: f32| {
            let xz = (1.0 - y * y).sqrt() * std::f32::consts::FRAC_1_SQRT_2;
            [xz, y, xz]
        };
        let below = triplanar_weights(normal_at(threshold - 1e-5), threshold);
        let above = triplanar_weights(normal_at(threshold + 1e-5), threshold);
        assert!((below.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert!((above.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert!(below.iter().zip(above).all(|(a, b)| (*a - b).abs() < 0.002));
        assert_eq!(
            triplanar_weights([0.0, 1.0, 0.0], threshold),
            [0.0, 0.0, 1.0]
        );

        let position = [1.0, 2.0, 3.0];
        for (projection, axis, positive, negative) in [
            (TerrainProjection::Xy, 2, -1.0, 1.0),
            (TerrainProjection::Yz, 0, 1.0, -1.0),
            (TerrainProjection::Xz, 1, 1.0, -1.0),
        ] {
            let mut n = [0.0; 3];
            n[axis] = 1.0;
            let forward = triplanar_uv(position, n, projection);
            n[axis] = -1.0;
            let backward = triplanar_uv(position, n, projection);
            let u_positive = match projection {
                TerrainProjection::Xy | TerrainProjection::Xz => position[0] * positive,
                TerrainProjection::Yz => position[2] * positive,
            };
            let u_negative = match projection {
                TerrainProjection::Xy | TerrainProjection::Xz => position[0] * negative,
                TerrainProjection::Yz => position[2] * negative,
            };
            assert_eq!(forward[0], u_positive);
            assert_eq!(backward[0], u_negative);
        }
    }

    #[test]
    fn terrain_reflection_crosses_tiling_edges_on_both_sides_of_each_projection() {
        let origin = TerrainTileOrigin {
            cell: [13, 17, 21],
            fraction: [0.25, 0.375, 0.625],
        };
        let tiling = 2.0;
        let epsilon = 1e-4;
        for (projection, normal_axis, first_axis) in [
            (TerrainProjection::Xy, 2, 0),
            (TerrainProjection::Yz, 0, 2),
            (TerrainProjection::Xz, 1, 0),
        ] {
            for direction in [-1.0, 1.0] {
                let mut normal = [0.0; 3];
                normal[normal_axis] = direction;
                let reflection = match projection {
                    TerrainProjection::Xy => {
                        if direction < 0.0 {
                            1
                        } else {
                            -1
                        }
                    }
                    TerrainProjection::Yz | TerrainProjection::Xz => {
                        if direction < 0.0 {
                            -1
                        } else {
                            1
                        }
                    }
                };
                let mut samples = Vec::new();
                for edge_offset in [-epsilon, epsilon] {
                    let mut position = [0.0; 3];
                    position[first_axis] =
                        tiling * (1.0 - origin.fraction[first_axis] + edge_offset);
                    let (cell, fraction) = terrain_projected_tile_coordinate(
                        origin, position, normal, projection, tiling,
                    )
                    .unwrap();
                    let expected_coordinate = reflection as f32 * (1.0 + edge_offset);
                    let expected_whole = expected_coordinate.floor() as i32;
                    let expected_cell = (i32::from(origin.cell[first_axis]) * reflection
                        + expected_whole)
                        .rem_euclid(TERRAIN_VORONOI_PERIOD);
                    assert_eq!(cell[0], expected_cell, "{projection:?} side {direction}");
                    assert!(
                        (fraction[0] - (expected_coordinate - expected_whole as f32)).abs() < 1e-5,
                        "{projection:?} side {direction}: {fraction:?}"
                    );
                    samples.push((cell[0], fraction[0]));
                }
                assert_ne!(
                    samples[0].0, samples[1].0,
                    "{projection:?} side {direction}"
                );
            }
        }
    }

    #[test]
    fn terrain_layer_selection_and_height_blend_are_normalized_and_continuous() {
        let palette = [10, 4, 8, 2, 1, 7, 6, 5];
        let weight_bytes = [50, 50, 50, 50, 20, 20, 10, 5];
        let weights = float_weights(weight_bytes);
        let selected = select_top_terrain_layers(palette, weights);
        assert!((selected.iter().map(|entry| entry.weight).sum::<f32>() - 1.0).abs() < 1e-6);
        assert!(selected.iter().all(|entry| entry.weight >= 0.0));

        let ids = [10, 4, 8, 2, 1, 7, 6, 5];
        let source_weights = weights;
        let mut reordered = [0.0_f32; TERRAIN_PALETTE_SLOTS];
        let mut reordered_ids = [0_u8; TERRAIN_PALETTE_SLOTS];
        for slot in 0..TERRAIN_PALETTE_SLOTS {
            let new_slot = TERRAIN_PALETTE_SLOTS - slot - 1;
            reordered[new_slot] = source_weights[slot];
            reordered_ids[new_slot] = ids[slot];
        }
        assert_eq!(
            select_top_terrain_layers(palette, weights),
            select_top_terrain_layers(reordered_ids, reordered)
        );

        let tie = select_top_terrain_layers(
            [0, 1, 2, 3, 4, 255, 255, 255],
            float_weights([81, 54, 44, 38, 38, 0, 0, 0]),
        );
        assert_eq!(tie[0].layer, 0);
        assert_eq!(tie[3].layer, 3);
        assert_eq!(tie[3].weight, 0.0);
        assert!(
            !tie.iter()
                .any(|entry| entry.layer == 4 && entry.weight > 0.0)
        );

        let blend = height_blend_weights(
            [0.25, 0.25, 0.25, 0.25],
            [Some(0.0), None, Some(0.5), Some(1.0)],
            0.2,
        )
        .unwrap();
        assert!((blend.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert_eq!(
            height_blend_weights([0.4, 0.6, 0.0, 0.0], [Some(0.0), None, None, None], 0.2).unwrap(),
            height_blend_weights(
                [0.4, 0.6, 0.0, 0.0],
                [Some(0.0), Some(0.5), None, None],
                0.2
            )
            .unwrap()
        );
        for depth in [0.0, -0.1, 1.01, f32::NAN] {
            assert_invalid_terrain(
                height_blend_weights([1.0, 0.0, 0.0, 0.0], [None; 4], depth).map(|_| ()),
            );
        }
        let zero = height_blend_weights([0.0, 0.0, 0.0, 0.0], [None; 4], 0.2);
        assert_invalid_terrain(zero.map(|_| ()));

        let fallback = select_top_terrain_layers(
            [0, 1, 2, 3, 4, 255, 255, 255],
            [0.2, 0.2, 0.2, 0.2, 0.2, 0.0, 0.0, 0.0],
        );
        assert_eq!(fallback.map(|entry| entry.layer), [0, 1, 2, 3]);
        assert!(
            fallback
                .iter()
                .all(|entry| (entry.weight - 0.25).abs() < 1e-6)
        );
    }

    #[test]
    fn terrain_weight_maps_are_bilinear_and_top_four_selection_is_continuous() {
        let mut weights_0 = vec![0; WEIGHT_VERTEX_COUNT * 4];
        let weights_1 = vec![0; WEIGHT_VERTEX_COUNT * 4];
        let set_pair = |map: &mut [u8], x: usize, z: usize, first: u8| {
            let index = (z * TERRAIN_CHUNK_VERTICES + x) * 4;
            map[index] = first;
            map[index + 1] = 255 - first;
        };
        set_pair(&mut weights_0, 0, 0, 255);
        set_pair(&mut weights_0, 1, 0, 0);
        set_pair(&mut weights_0, 0, 1, 0);
        set_pair(&mut weights_0, 1, 1, 255);
        let sampled = sample_terrain_weights([&weights_0, &weights_1], [0.5, 0.5]).unwrap();
        assert!((sampled[0] - 0.5).abs() < 1e-6);
        assert!((sampled[1] - 0.5).abs() < 1e-6);
        assert_eq!(
            sample_terrain_weights([&weights_0, &weights_1], [-10.0, -10.0]).unwrap()[0],
            1.0
        );
        assert!(sample_terrain_weights([&weights_0, &weights_1], [f32::NAN, 0.0]).is_none());

        let palette = [0, 1, 2, 3, 4, 255, 255, 255];
        for fourth_heavier in [true, false] {
            let epsilon = 1e-6;
            let weights = if fourth_heavier {
                [0.4, 0.25, 0.15, 0.1 + epsilon, 0.1 - epsilon, 0.0, 0.0, 0.0]
            } else {
                [0.4, 0.25, 0.15, 0.1 - epsilon, 0.1 + epsilon, 0.0, 0.0, 0.0]
            };
            let selected = select_top_terrain_layers(palette, weights);
            let fourth = selected
                .iter()
                .find(|entry| entry.layer == 3)
                .map_or(0.0, |entry| entry.weight);
            let fifth = selected
                .iter()
                .find(|entry| entry.layer == 4)
                .map_or(0.0, |entry| entry.weight);
            assert!(fourth < 1e-5);
            assert!(fifth < 1e-5);
        }

        let high_layer_at_tie = [0.4, 0.25, 0.15, 0.1 + 1e-6, 0.1 - 1e-6, 0.0, 0.0, 0.0];
        let low_layer_at_tie = [0.4, 0.25, 0.15, 0.1 - 1e-6, 0.1 + 1e-6, 0.0, 0.0, 0.0];
        let before = select_top_terrain_layers(palette, high_layer_at_tie);
        let after = select_top_terrain_layers(palette, low_layer_at_tie);
        let blend_for = |selected: [TerrainLayerWeight; 4]| {
            let weights = selected.map(|entry| entry.weight);
            let heights = selected.map(|entry| match entry.layer {
                3 => Some(1.0),
                _ => Some(0.0),
            });
            height_blend_weights(weights, heights, 0.2).unwrap()
        };
        let before_blend = blend_for(before);
        let after_blend = blend_for(after);
        for layer in 0..3 {
            let before_weight = before
                .iter()
                .position(|entry| entry.layer == layer)
                .map_or(0.0, |i| before_blend[i]);
            let after_weight = after
                .iter()
                .position(|entry| entry.layer == layer)
                .map_or(0.0, |i| after_blend[i]);
            assert!((before_weight - after_weight).abs() < 1e-4);
        }
    }

    #[test]
    fn terrain_height_blend_removes_the_old_a_equals_h_plus_w_discontinuity() {
        let epsilon = 1e-4;
        let with_tiny_high_layer = [0.4, 0.3, 0.3 - epsilon, epsilon];
        let corrected = height_blend_weights(
            with_tiny_high_layer,
            [Some(0.0), Some(0.0), Some(0.0), Some(1.0)],
            0.2,
        )
        .unwrap();
        let without_layer = height_blend_weights(
            [0.4, 0.3, 0.3, 0.0],
            [Some(0.0), Some(0.0), Some(0.0), Some(1.0)],
            0.2,
        )
        .unwrap();
        assert!(corrected[3] < 1e-6);
        for index in 0..3 {
            assert!((corrected[index] - without_layer[index]).abs() < 0.001);
        }

        let old_formula = |weights: [f32; 4], heights: [f32; 4]| {
            let scores = std::array::from_fn::<_, 4, _>(|index| heights[index] + weights[index]);
            let threshold = scores.into_iter().fold(0.0_f32, f32::max) - 0.2;
            let mut result = std::array::from_fn::<_, 4, _>(|index| {
                weights[index] * (scores[index] - threshold).max(0.0)
            });
            let sum = result.iter().sum::<f32>();
            result.iter_mut().for_each(|weight| *weight /= sum);
            result
        };
        let old = old_formula(with_tiny_high_layer, [0.0, 0.0, 0.0, 1.0]);
        assert!(
            old[3] > 0.99,
            "a=h+w incorrectly lets a vanishing high layer dominate"
        );
        assert!(old[3] - corrected[3] > 0.99);
    }

    #[test]
    fn terrain_voronoi_cell_albedo_height_and_normal_blends_follow_the_reference() {
        let sample = [0.2, 0.4, 0.8, 1.0];
        assert_eq!(blend_cell_albedo(&[(sample, 1.0)], [0.5; 4]), sample);
        let mean = [0.5; 4];
        let a = [([0.1, 0.3, 0.5, 1.0], 0.25), ([0.9, 0.7, 0.4, 1.0], 0.75)];
        let b = [a[1], a[0]];
        assert_eq!(blend_cell_albedo(&a, mean), blend_cell_albedo(&b, mean));
        let clipped = blend_cell_albedo(&[([1.0; 4], 0.5), ([1.0; 4], 0.5)], [0.0; 4]);
        assert!(clipped.into_iter().all(|channel| channel == 1.0));
        assert!((blend_cell_height(&[(0.2, 0.25), (0.8, 0.75)]) - 0.65).abs() < 1e-6);

        let rotation = [[0.0, -1.0], [1.0, 0.0]];
        let rotated = rotate_tangent_normal(rotation, [1.0, 0.0, 1.0]);
        assert!(rotated[0].abs() < 1e-6);
        assert!(rotated[1] < -0.7);
        assert!(rotated[2] > 0.7);
        assert_eq!(
            blend_layer_normals(&[([0.0, 0.0, 1.0], 0.5), ([0.0, 1.0, 0.0], 0.5)]),
            normalize3([0.0, 0.5, 0.5])
        );
        let whiteout = whiteout_blend_normals([0.0, 0.0, 1.0], [0.0, 0.6, 0.8]);
        assert!((whiteout[1] - 0.6).abs() < 1e-6);
        assert!((whiteout[2] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn terrain_top_only_side_planes_sample_like_off_and_top_keeps_voronoi() {
        // Under TopOnly the shader selects plain sampling for the xy and yz planes
        // (terrain_params.w), so their result must equal the Off mirror: uv == coordinate.
        // The xz plane keeps the Voronoi mirror. The selection itself exists only in GLSL.
        let origin = [255, 4];
        let mut top_blended = false;
        for i in 0..40 {
            let coordinate = [0.5 + 0.05 * i as f32, 1.0 + 0.03 * i as f32];
            for projection in [TerrainProjection::Xy, TerrainProjection::Yz] {
                let plain = terrain_voronoi_weights(
                    coordinate,
                    origin,
                    7,
                    projection,
                    TerrainTileVariation::Off,
                );
                assert_eq!(plain.len(), 1);
                let uv = add2(
                    rotate_uv(plain[0].rotation, sub2(coordinate, plain[0].point)),
                    plain[0].offset,
                );
                assert_eq!(uv, coordinate);
            }
            top_blended |= terrain_voronoi_weights(
                coordinate,
                origin,
                7,
                TerrainProjection::Xz,
                TerrainTileVariation::Free,
            )
            .len()
                > 1;
        }
        assert!(top_blended, "top projection must blend Voronoi cells");
    }

    #[test]
    fn terrain_off_variation_uses_one_plain_sample_at_a_voronoi_boundary() {
        let cells = terrain_voronoi_weights(
            [0.5, 1.0],
            [255, 4],
            7,
            TerrainProjection::Xz,
            TerrainTileVariation::Off,
        );
        assert_eq!(cells.len(), 1);
        assert_eq!(cells[0].weight, 1.0);
        assert_eq!(cells[0].offset, [0.0; 2]);
        assert_eq!(cells[0].rotation, [[1.0, 0.0], [0.0, 1.0]]);
        let uv = add2(
            rotate_uv(cells[0].rotation, sub2([0.5, 1.0], cells[0].point)),
            cells[0].offset,
        );
        assert_eq!(uv, [0.5, 1.0], "Off must sample the plain coordinate");
    }

    #[test]
    fn terrain_chunk_tile_coordinates_match_across_periodic_edges_and_different_bases() {
        let coord_a = [32_766, -32_767];
        let coord_b = [32_767, -32_767];
        let cell_size = 0.7;
        let height_step = 1.0 / 64.0;
        let tiling = 0.73;
        let a = ChunkBuffers::from_global(coord_a, |x, z| x + 2 * z);
        let b = ChunkBuffers::from_global(coord_b, |x, z| x + 2 * z);
        let base_a = chunk_base(&a.heights).unwrap();
        let base_b = chunk_base(&b.heights).unwrap();
        assert_ne!(base_a, base_b);
        let q = a.heights[(73 + 1) * 259 + 257];
        assert_eq!(q, b.heights[(73 + 1) * 259 + 1]);
        let origin_a =
            terrain_tile_origin(coord_a, base_a, cell_size, f64::from(height_step), tiling)
                .unwrap();
        let origin_b =
            terrain_tile_origin(coord_b, base_b, cell_size, f64::from(height_step), tiling)
                .unwrap();
        let point_a = terrain_tile_coordinate(
            origin_a,
            [
                256.0 * cell_size,
                (q - base_a) as f32 * height_step,
                73.0 * cell_size,
            ],
            tiling,
        )
        .unwrap();
        let point_b = terrain_tile_coordinate(
            origin_b,
            [0.0, (q - base_b) as f32 * height_step, 73.0 * cell_size],
            tiling,
        )
        .unwrap();
        assert_eq!(point_a.cell, point_b.cell);
        assert!(
            point_a
                .fraction
                .iter()
                .zip(point_b.fraction)
                .all(|(a, b)| (*a - b).abs() <= 1e-3)
        );

        for (projection, normal_axis) in [
            (TerrainProjection::Xy, 2),
            (TerrainProjection::Yz, 0),
            (TerrainProjection::Xz, 1),
        ] {
            for direction in [-1.0, 1.0] {
                let mut normal = [0.0; 3];
                normal[normal_axis] = direction;
                let (o_a, c_a) = terrain_projected_tile_coordinate(
                    origin_a,
                    [
                        256.0 * cell_size,
                        (q - base_a) as f32 * height_step,
                        73.0 * cell_size,
                    ],
                    normal,
                    projection,
                    tiling,
                )
                .unwrap();
                let (o_b, c_b) = terrain_projected_tile_coordinate(
                    origin_b,
                    [0.0, (q - base_b) as f32 * height_step, 73.0 * cell_size],
                    normal,
                    projection,
                    tiling,
                )
                .unwrap();
                assert_eq!(o_a, o_b, "{projection:?} reflection {direction}");
                assert!(c_a.iter().zip(c_b).all(|(a, b)| (*a - b).abs() <= 1e-3));

                let weights_a =
                    terrain_voronoi_weights(c_a, o_a, 7, projection, TerrainTileVariation::Free);
                let weights_b =
                    terrain_voronoi_weights(c_b, o_b, 7, projection, TerrainTileVariation::Free);
                assert_eq!(weights_a.len(), weights_b.len());
                for (left, right) in weights_a.iter().zip(&weights_b) {
                    assert_eq!(left.cell, right.cell);
                    assert!((left.weight - right.weight).abs() <= 1e-3);
                    let uv_a = add2(rotate_uv(left.rotation, sub2(c_a, left.point)), left.offset);
                    let uv_b = add2(
                        rotate_uv(right.rotation, sub2(c_b, right.point)),
                        right.offset,
                    );
                    assert!(repeat_delta(uv_a[0], uv_b[0]) <= 1e-3);
                    assert!(repeat_delta(uv_a[1], uv_b[1]) <= 1e-3);
                }
            }
        }
    }

    fn add2(left: [f32; 2], right: [f32; 2]) -> [f32; 2] {
        [left[0] + right[0], left[1] + right[1]]
    }

    fn sub2(left: [f32; 2], right: [f32; 2]) -> [f32; 2] {
        [left[0] - right[0], left[1] - right[1]]
    }

    fn repeat_delta(left: f32, right: f32) -> f32 {
        let delta = (left - right).rem_euclid(1.0);
        delta.min(1.0 - delta)
    }

    #[test]
    fn terrain_std430_layout_and_group_staging_reservation_are_explicit() {
        assert_eq!(std::mem::align_of::<TerrainChunkGpu>(), 16);
        assert_eq!(std::mem::size_of::<TerrainChunkGpu>(), 320);
        assert_eq!(std::mem::offset_of!(TerrainChunkGpu, palette), 8);
        assert_eq!(std::mem::offset_of!(TerrainChunkGpu, tile_cell_origin), 48);
        assert_eq!(std::mem::offset_of!(TerrainChunkGpu, tile_fraction), 176);
        assert_eq!(
            std::mem::offset_of!(TerrainChunkGpu, global_vertex_origin),
            304
        );
        assert_eq!(std::mem::align_of::<TerrainLayerGpu>(), 16);
        assert_eq!(std::mem::size_of::<TerrainLayerGpu>(), 32);
        assert_eq!(std::mem::offset_of!(TerrainLayerGpu, mean_albedo), 16);

        let layout = terrain_staging_layout();
        assert_eq!(layout.heights, 0);
        assert_eq!(layout.normals % 4, 0);
        assert_eq!(layout.weights_0 % 4, 0);
        assert_eq!(layout.weights_1 % 4, 0);
        assert_eq!(layout.chunk_stride, 923_664);
        let alignment = 1 << 20;
        let group =
            terrain_staging_reservation(0, DEFAULT_UPLOAD_BATCH_CAPACITY, false, 84, alignment)
                .unwrap();
        assert_eq!(group.bytes, 84 * layout.chunk_stride);
        assert!(group.oversized);
        let block_end = upload_data_layout(0, group.bytes, alignment).unwrap().1;
        assert!(group.capacity >= block_end);
        assert_eq!(
            group.capacity,
            upload_batch_capacity(block_end, alignment).unwrap()
        );
        assert!(group.capacity > upload_batch_capacity(group.bytes, alignment).unwrap());
        for count in [1, 2] {
            let small = terrain_staging_reservation(0, 0, false, count, 256).unwrap();
            assert!(small.capacity < 2 * 1024 * 1024);
            assert!(upload_data_layout(0, small.bytes, 256).unwrap().1 <= small.capacity);
            assert!(!small.oversized);
        }
        let flush = terrain_staging_reservation(500_000, 1_000_000, false, 1, 256).unwrap();
        assert!(flush.flush_before);
        let fits = terrain_staging_reservation(0, 2_000_000, false, 1, 256).unwrap();
        assert!(!fits.flush_before);
        let prior_oversized = terrain_staging_reservation(0, 1_000_000, true, 1, 256).unwrap();
        assert!(prior_oversized.flush_before);
        assert!(
            terrain_staging_reservation(usize::MAX, usize::MAX, false, usize::MAX, 256,).is_none()
        );
    }

    #[test]
    fn terrain_slot_publication_is_atomic_and_waits_for_frames_and_uploads_before_reuse() {
        let mut slots = TerrainSlotPool::new(3);
        slots.set_group(&[[0, 0]], 0, 1, || Ok(())).unwrap();
        let original = slots.active_slot([0, 0]).unwrap();
        slots.set_group(&[[0, 0]], 5, 2, || Ok(())).unwrap();
        let replacement = slots.active_slot([0, 0]).unwrap();
        assert_ne!(original, replacement);
        assert_eq!(slots.retired_count(), 1);
        assert_eq!(slots.free_count(), 1);
        slots.reclaim(5, 0);
        assert_eq!(slots.free_count(), 1, "upload completion is also required");
        slots.reclaim(4, 2);
        assert_eq!(slots.free_count(), 1, "frame completion is also required");
        slots.reclaim(5, 2);
        assert_eq!(slots.free_count(), 2);
        slots.remove_group(&[[0, 0]], 6).unwrap();
        assert_eq!(slots.active_slot([0, 0]), None);
        slots.reclaim(6, 1);
        assert_eq!(slots.free_count(), 2);
        slots.reclaim(6, 2);
        assert_eq!(slots.free_count(), 3);
        slots.set_group(&[[1, 1]], 6, 3, || Ok(())).unwrap();
        assert!(slots.active_slot([1, 1]).is_some());
    }

    /// A teleport replaces every chunk of a full pool: removals go first, and the new chunks fit
    /// as soon as the frames that read the old ones are finished.
    #[test]
    fn full_slot_pool_is_replaced_after_removal_and_never_grows() {
        let area = |origin: i32| -> Vec<[i32; 2]> {
            (0..4)
                .map(|index| [origin + index % 2, index / 2])
                .collect()
        };
        let mut pool = TerrainSlotPool::new(4);
        pool.set_group(&area(0), 1, 1, || Ok(())).unwrap();
        assert_eq!(pool.free_count(), 0);
        assert_invalid_terrain(pool.set_group(&[[9, 9]], 1, 2, || Ok(())));
        assert!(
            area(0)
                .iter()
                .all(|coord| pool.active_slot(*coord).is_some())
        );

        pool.remove_group(&area(0), 7).unwrap();
        assert!(
            area(0)
                .iter()
                .all(|coord| pool.active_slot(*coord).is_none())
        );
        assert_eq!(pool.free_after_reclaim(6, 9), 0);
        assert_eq!(pool.free_after_reclaim(7, 9), 4);
        for pair in area(50).chunks(2) {
            pool.set_group(pair, 7, 10, || Ok(())).unwrap();
        }
        let mut slots: Vec<_> = area(50)
            .iter()
            .map(|coord| pool.active_slot(*coord).unwrap())
            .collect();
        slots.sort_unstable();
        assert_eq!(slots, [0, 1, 2, 3]);
    }

    #[test]
    fn terrain_slot_group_failure_does_not_publish_or_free_partially_written_layers() {
        let mut slots = TerrainSlotPool::new(3);
        slots.set_group(&[[0, 0]], 0, 1, || Ok(())).unwrap();
        let original = slots.active_slot([0, 0]);
        let failed = slots.set_group(&[[0, 0], [1, 0]], 10, 2, || {
            Err(RenderError::InvalidTerrain(
                "simulated upload failure".to_owned(),
            ))
        });
        assert!(matches!(failed, Err(RenderError::InvalidTerrain(_))));
        assert_eq!(slots.active_slot([0, 0]), original);
        assert_eq!(slots.active_slot([1, 0]), None);
        assert_eq!(slots.retired_count(), 2);
        assert_eq!(slots.free_count(), 0);
        slots.reclaim(10, 1);
        assert_eq!(slots.free_count(), 0);
        slots.reclaim(0, 2);
        assert_eq!(slots.free_count(), 2);

        let mut full = TerrainSlotPool::new(1);
        full.set_group(&[[0, 0]], 0, 1, || Ok(())).unwrap();
        let before = full.clone();
        let mut upload_started = false;
        let result = full.set_group(&[[0, 0], [1, 0]], 0, 2, || {
            upload_started = true;
            Ok(())
        });
        assert_invalid_terrain(result);
        assert!(!upload_started);
        assert_eq!(
            full, before,
            "capacity failure leaves the whole pool unchanged"
        );
        assert_invalid_terrain(full.set_group(&[[2, 2], [2, 2]], 0, 2, || Ok(())));
        assert_invalid_terrain(full.remove_group(&[[0, 0], [1, 0]], 0));
        assert!(full.active_slot([0, 0]).is_some());
    }

    #[test]
    fn terrain_remove_and_replacement_group_publishes_only_after_reserving_all_slots() {
        let mut slots = TerrainSlotPool::new(4);
        slots.set_group(&[[0, 0], [1, 0]], 0, 1, || Ok(())).unwrap();
        let previous = slots.active_slot([0, 0]).unwrap();
        let mut reserved = Vec::new();
        slots
            .set_remove_group(&[[0, 0]], &[[0, 0], [2, 0]], 3, 2, |layers| {
                reserved.extend_from_slice(layers);
                Ok(())
            })
            .unwrap();

        assert_eq!(slots.active_slot([0, 0]), Some(reserved[0]));
        assert_eq!(slots.active_slot([2, 0]), Some(reserved[1]));
        assert!(slots.active_slot([1, 0]).is_some());
        assert!(!reserved.contains(&previous));
        assert_eq!(slots.retired_count(), 1);

        let before = slots.clone();
        let mut upload_started = false;
        assert_invalid_terrain(slots.set_remove_group(&[[9, 9]], &[], 4, 3, |_| {
            upload_started = true;
            Ok(())
        }));
        assert!(!upload_started);
        assert_eq!(slots, before);
    }

    #[test]
    fn terrain_srgb_mean_decodes_before_averaging() {
        let rgba = [0, 0, 0, 255, 128, 128, 128, 128, 255, 255, 255, 0];
        let mean = average_srgb_rgba8(&rgba).unwrap();
        let expected = (srgb_to_linear(128.0 / 255.0) / 3.0) + (1.0 / 3.0);
        assert!((mean[0] - expected).abs() < 1e-6);
        assert!((mean[1] - expected).abs() < 1e-6);
        assert!((mean[2] - expected).abs() < 1e-6);
        assert!((mean[3] - (255.0 + 128.0) / (3.0 * 255.0)).abs() < 1e-6);
        assert_invalid_terrain(average_srgb_rgba8(&[]).map(|_| ()));
        assert_invalid_terrain(average_srgb_rgba8(&[1, 2, 3]).map(|_| ()));
    }
}
