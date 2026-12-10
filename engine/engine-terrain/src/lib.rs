//! CPU-side terrain data, chunk storage, and the `.rveterrain` v1 format.

mod chunk;
mod coord;
mod error;
mod format;
mod manifest;
mod terrain;

pub use chunk::{FoliageCell, TERRAIN_PALETTE_SIZE, TerrainChunk};
pub use coord::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, GridRect, global_cell_location, global_vertex_location,
};
pub use error::TerrainError;
pub use format::{CHUNK_HEADER_LEN, CHUNK_UNCOMPRESSED_LEN};
pub use manifest::{
    DEFAULT_CELL_SIZE, DEFAULT_HEIGHT_STEP, MAX_TERRAIN_LAYERS, TerrainDesc, TerrainFoliageType,
    TerrainLayer,
};
pub use terrain::{LayerWeight, Terrain, quantize_height};

/// Version of this crate, set in `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
