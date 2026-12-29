use crate::chunk::{CELL_COUNT, VERTEX_COUNT};
use crate::{ChunkCoord, FoliageCell, TERRAIN_PALETTE_SIZE, TerrainChunk, TerrainError};
use std::collections::BTreeSet;
use std::io::Write;

const MAGIC: &[u8; 4] = b"RVTC";
const FORMAT_VERSION: u16 = 1;
pub const CHUNK_HEADER_LEN: usize = 22;
pub const CHUNK_UNCOMPRESSED_LEN: usize = 8 + VERTEX_COUNT * (2 + 8) + CELL_COUNT * 2;
/// Maximum complete RVTC file for a streamed player chunk, including the header.
/// Eager server loading and the storage codec do not impose this streaming budget.
pub const MAX_STREAMED_CHUNK_BYTES: u64 = 2 << 20;

impl TerrainChunk {
    pub(crate) fn payload(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(CHUNK_UNCOMPRESSED_LEN);
        payload.extend_from_slice(&self.palette);
        for height in &self.heights {
            payload.extend_from_slice(&height.to_le_bytes());
        }
        for weights in &self.weights {
            payload.extend_from_slice(&weights[..4]);
        }
        for weights in &self.weights {
            payload.extend_from_slice(&weights[4..]);
        }
        for cell in &self.foliage {
            payload.push(cell.type_id);
            payload.push(cell.density);
        }
        payload
    }

    pub fn encode(&self) -> Result<Vec<u8>, TerrainError> {
        validate_storage(self)?;
        let payload = self.payload();
        let mut encoder = zstd::stream::Encoder::new(Vec::new(), 3)
            .map_err(|error| TerrainError::InvalidChunkFile(error.to_string()))?;
        encoder
            .write_all(&payload)
            .map_err(|error| TerrainError::InvalidChunkFile(error.to_string()))?;
        let compressed = encoder
            .finish()
            .map_err(|error| TerrainError::InvalidChunkFile(error.to_string()))?;
        let mut bytes = Vec::with_capacity(CHUNK_HEADER_LEN + compressed.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.coord.x.to_le_bytes());
        bytes.extend_from_slice(&self.coord.z.to_le_bytes());
        bytes.extend_from_slice(&self.base.to_le_bytes());
        bytes.extend_from_slice(&(CHUNK_UNCOMPRESSED_LEN as u32).to_le_bytes());
        bytes.extend_from_slice(&compressed);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8], expected_coord: ChunkCoord) -> Result<Self, TerrainError> {
        if bytes.len() <= CHUNK_HEADER_LEN {
            return Err(TerrainError::InvalidChunkLength);
        }
        if &bytes[..4] != MAGIC {
            return Err(TerrainError::InvalidChunkFile("wrong magic".into()));
        }
        let version = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
        if version != FORMAT_VERSION {
            return Err(TerrainError::UnsupportedVersion(version));
        }
        let coord = ChunkCoord::new(
            i32::from_le_bytes(bytes[6..10].try_into().unwrap()),
            i32::from_le_bytes(bytes[10..14].try_into().unwrap()),
        );
        if coord != expected_coord {
            return Err(TerrainError::CoordMismatch {
                expected: expected_coord,
                actual: coord,
            });
        }
        let base = i32::from_le_bytes(bytes[14..18].try_into().unwrap());
        let uncompressed_len = u32::from_le_bytes(bytes[18..22].try_into().unwrap()) as usize;
        if uncompressed_len != CHUNK_UNCOMPRESSED_LEN {
            return Err(TerrainError::InvalidChunkLength);
        }

        let compressed = &bytes[CHUNK_HEADER_LEN..];
        let frame_len = zstd::zstd_safe::find_frame_compressed_size(compressed)
            .map_err(|_| TerrainError::InvalidChunkFile("invalid Zstandard frame".into()))?;
        if frame_len != compressed.len() {
            return Err(TerrainError::InvalidChunkFile(
                "trailing data or additional Zstandard frame".into(),
            ));
        }
        let mut decoded = vec![0; CHUNK_UNCOMPRESSED_LEN];
        let mut decoder = zstd::zstd_safe::DCtx::try_create().ok_or_else(|| {
            TerrainError::InvalidChunkFile("cannot create Zstandard decoder".into())
        })?;
        let written = decoder
            .decompress(&mut decoded, compressed)
            .map_err(|_| TerrainError::InvalidChunkFile("Zstandard decompression failed".into()))?;
        if written != CHUNK_UNCOMPRESSED_LEN {
            return Err(TerrainError::InvalidChunkLength);
        }

        let mut offset = 0;
        let mut palette = [u8::MAX; TERRAIN_PALETTE_SIZE];
        palette.copy_from_slice(&decoded[offset..offset + TERRAIN_PALETTE_SIZE]);
        offset += TERRAIN_PALETTE_SIZE;

        let mut heights = Vec::with_capacity(VERTEX_COUNT);
        for _ in 0..VERTEX_COUNT {
            heights.push(u16::from_le_bytes(
                decoded[offset..offset + 2].try_into().unwrap(),
            ));
            offset += 2;
        }
        let mut weights = vec![[0; TERRAIN_PALETTE_SIZE]; VERTEX_COUNT];
        for vertex in &mut weights {
            vertex[..4].copy_from_slice(&decoded[offset..offset + 4]);
            offset += 4;
        }
        for vertex in &mut weights {
            vertex[4..].copy_from_slice(&decoded[offset..offset + 4]);
            offset += 4;
        }
        let mut foliage = Vec::with_capacity(CELL_COUNT);
        for _ in 0..CELL_COUNT {
            foliage.push(FoliageCell {
                type_id: decoded[offset],
                density: decoded[offset + 1],
            });
            offset += 2;
        }

        let chunk = TerrainChunk {
            coord,
            base,
            heights,
            palette,
            weights,
            foliage,
        };
        validate_storage(&chunk)?;
        Ok(chunk)
    }
}

pub(crate) fn validate_storage(chunk: &TerrainChunk) -> Result<(), TerrainError> {
    if chunk.heights.len() != VERTEX_COUNT
        || chunk.weights.len() != VERTEX_COUNT
        || chunk.foliage.len() != CELL_COUNT
        || !chunk.heights.contains(&0)
        || chunk
            .heights
            .iter()
            .any(|height| i64::from(chunk.base) + i64::from(*height) > i64::from(i32::MAX))
    {
        return Err(TerrainError::InvalidChunkFile(
            "height data violates the quantized base invariant".into(),
        ));
    }

    validate_weights(&chunk.palette, &chunk.weights)
        .map_err(|message| TerrainError::InvalidChunkFile(message.into()))
}

/// Checks a layer palette and the vertex weights stored in its slot order.
pub(crate) fn validate_weights(
    palette: &[u8; TERRAIN_PALETTE_SIZE],
    weights: &[[u8; TERRAIN_PALETTE_SIZE]],
) -> Result<(), &'static str> {
    let mut layer_ids = BTreeSet::new();
    for id in palette {
        if *id != u8::MAX && !layer_ids.insert(*id) {
            return Err("palette contains a duplicate layer id");
        }
    }
    if layer_ids.is_empty() {
        return Err("palette is empty");
    }
    for weights in weights {
        if weights.iter().map(|value| u16::from(*value)).sum::<u16>() != u16::from(u8::MAX) {
            return Err("vertex layer weights do not sum to 255");
        }
        if palette
            .iter()
            .zip(weights)
            .any(|(id, value)| *id == u8::MAX && *value != 0)
        {
            return Err("empty palette slot has nonzero weight");
        }
    }
    Ok(())
}
