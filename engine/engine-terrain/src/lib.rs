//! CPU-side terrain data, chunk storage, and the `.rveterrain` v2 format.

mod chunk;
mod coord;
mod error;
mod far;
mod foliage;
mod format;
mod manifest;
mod terrain;

pub use chunk::{FoliageCell, TERRAIN_PALETTE_SIZE, TerrainChunk};
pub use coord::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, GridRect, global_cell_location, global_vertex_location,
};
pub use error::TerrainError;
pub use far::{
    FAR_CHUNK_VERTICES, FAR_REGION_SIDE, FAR_VERTEX_STEP, FarHierarchy, FarPage, FarRegionCoord,
    FarRegionEntry, FarRegionHeader, FarRegionIndex, FarTile, FarTileKey, MAX_FAR_CHUNKS,
    TerrainCoverage, TerrainFar, TerrainFarBuilder, TerrainFarChunk, TerrainFarSource,
    TerrainSeams,
};
pub use format::{CHUNK_HEADER_LEN, CHUNK_UNCOMPRESSED_LEN, MAX_STREAMED_CHUNK_BYTES};
pub use manifest::{
    DEFAULT_CELL_SIZE, DEFAULT_HEIGHT_STEP, DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH,
    DEFAULT_TERRAIN_LAYER_ROUGHNESS, DEFAULT_TERRAIN_LAYER_TILING,
    DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD, MAX_TERRAIN_LAYERS, ResolvedTerrainRenderSettings,
    TerrainDesc, TerrainLayer, TerrainRenderSettings, TerrainTileVariation,
    TerrainVariationProjections, minimum_lod_base_distance,
};
pub use terrain::{LayerWeight, SurfacePoint, Terrain, TerrainSurface, quantize_height};

/// Version of this crate, set in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use foliage::{TerrainFoliageKind, TerrainFoliageType, default_billboard_distance};
