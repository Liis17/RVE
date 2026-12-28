use crate::ChunkCoord;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum TerrainError {
    InvalidManifest(String),
    UnsupportedVersion(u16),
    InvalidManifestPath(String),
    HeightOutOfRange,
    HeightSpanExceeded,
    LayerPaletteFull,
    SeamMismatch {
        a: ChunkCoord,
        b: ChunkCoord,
    },
    ChunkExists(ChunkCoord),
    ChunkMissing(ChunkCoord),
    ChunkNotDeclared(ChunkCoord),
    CoordMismatch {
        expected: ChunkCoord,
        actual: ChunkCoord,
    },
    UnknownLayerId(u8),
    UnknownFoliageTypeId(u8),
    InvalidChunkLength,
    InvalidChunkFile(String),
    /// The derived `far.rvetfar` file is damaged or inconsistent.
    InvalidFarFile(String),
    UnsupportedFarVersion(u16),
    InvalidRegion,
    RegionBufferLength,
}

impl fmt::Display for TerrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidManifest(message) => write!(f, "invalid terrain manifest: {message}"),
            Self::UnsupportedVersion(1) => f.write_str(
                "terrain format v1 is no longer supported; resave the terrain using format v2",
            ),
            Self::UnsupportedVersion(version) => {
                write!(f, "unsupported terrain format version {version}")
            }
            Self::InvalidManifestPath(path) => {
                write!(f, "manifest path must end with .rveterrain: {path}")
            }
            Self::HeightOutOfRange => f.write_str("terrain height is outside the i32 range"),
            Self::HeightSpanExceeded => {
                f.write_str("terrain chunk height span exceeds 65535 quanta")
            }
            Self::LayerPaletteFull => f.write_str("terrain chunk layer palette is full"),
            Self::SeamMismatch { a, b } => {
                write!(f, "terrain chunks {a:?} and {b:?} have a seam mismatch")
            }
            Self::ChunkExists(coord) => write!(f, "terrain chunk {coord:?} already exists"),
            Self::ChunkMissing(coord) => write!(f, "terrain chunk {coord:?} is missing"),
            Self::ChunkNotDeclared(coord) => {
                write!(f, "terrain chunk {coord:?} is not declared in the manifest")
            }
            Self::CoordMismatch { expected, actual } => write!(
                f,
                "terrain chunk coordinate mismatch: expected {expected:?}, found {actual:?}"
            ),
            Self::UnknownLayerId(id) => write!(f, "unknown terrain layer id {id}"),
            Self::UnknownFoliageTypeId(id) => write!(f, "unknown foliage type id {id}"),
            Self::InvalidChunkLength => f.write_str("terrain chunk has an invalid byte length"),
            Self::InvalidChunkFile(message) => write!(f, "invalid terrain chunk: {message}"),
            Self::InvalidFarFile(message) => write!(f, "invalid terrain far data: {message}"),
            Self::UnsupportedFarVersion(version) => {
                write!(f, "unsupported terrain far data version {version}")
            }
            Self::InvalidRegion => f.write_str("terrain region is invalid or too large"),
            Self::RegionBufferLength => f.write_str("terrain region buffer has the wrong length"),
        }
    }
}

impl std::error::Error for TerrainError {}
