use crate::{CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, TerrainError};

pub const TERRAIN_PALETTE_SIZE: usize = 8;
const VERTEX_COUNT: usize = CHUNK_VERTICES * CHUNK_VERTICES;
const CELL_COUNT: usize = CHUNK_CELLS * CHUNK_CELLS;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FoliageCell {
    pub type_id: u8,
    pub density: u8,
}

impl FoliageCell {
    pub const EMPTY: Self = Self {
        type_id: u8::MAX,
        density: 0,
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerrainChunk {
    pub(crate) coord: ChunkCoord,
    pub(crate) base: i32,
    pub(crate) heights: Vec<u16>,
    pub(crate) palette: [u8; TERRAIN_PALETTE_SIZE],
    pub(crate) weights: Vec<[u8; TERRAIN_PALETTE_SIZE]>,
    pub(crate) foliage: Vec<FoliageCell>,
}

impl TerrainChunk {
    pub fn new(coord: ChunkCoord, default_layer: u8) -> Result<Self, TerrainError> {
        if default_layer == u8::MAX {
            return Err(TerrainError::UnknownLayerId(default_layer));
        }
        let mut palette = [u8::MAX; TERRAIN_PALETTE_SIZE];
        palette[0] = default_layer;
        let mut default_weights = [0; TERRAIN_PALETTE_SIZE];
        default_weights[0] = u8::MAX;
        Ok(Self {
            coord,
            base: 0,
            heights: vec![0; VERTEX_COUNT],
            palette,
            weights: vec![default_weights; VERTEX_COUNT],
            foliage: vec![FoliageCell::EMPTY; CELL_COUNT],
        })
    }

    pub fn coord(&self) -> ChunkCoord {
        self.coord
    }

    pub fn base(&self) -> i32 {
        self.base
    }

    pub fn palette(&self) -> &[u8; TERRAIN_PALETTE_SIZE] {
        &self.palette
    }

    pub fn height_q(&self, local_x: usize, local_z: usize) -> Option<i64> {
        let index = vertex_offset(local_x, local_z)?;
        Some(i64::from(self.base) + i64::from(self.heights[index]))
    }

    pub fn layer_weight(&self, local_x: usize, local_z: usize, layer_id: u8) -> Option<u8> {
        let index = vertex_offset(local_x, local_z)?;
        Some(
            self.palette
                .iter()
                .position(|id| *id == layer_id)
                .map(|slot| self.weights[index][slot])
                .unwrap_or(0),
        )
    }

    pub fn foliage_at(&self, local_x: usize, local_z: usize) -> Option<FoliageCell> {
        let index = cell_offset(local_x, local_z)?;
        Some(self.foliage[index])
    }

    pub fn set_height_q(
        &mut self,
        local_x: usize,
        local_z: usize,
        value: i64,
    ) -> Result<(), TerrainError> {
        let index = vertex_offset(local_x, local_z).ok_or(TerrainError::InvalidRegion)?;
        let mut values = self.quantized_heights();
        values[index] = value;
        self.replace_heights_q(&values)
    }

    pub fn replace_heights_q(&mut self, values: &[i64]) -> Result<(), TerrainError> {
        if values.len() != VERTEX_COUNT {
            return Err(TerrainError::RegionBufferLength);
        }
        let (base, heights) = encode_quantized_heights(values)?;
        self.base = base;
        self.heights = heights;
        Ok(())
    }

    pub fn set_foliage(
        &mut self,
        local_x: usize,
        local_z: usize,
        cell: FoliageCell,
    ) -> Result<(), TerrainError> {
        let index = cell_offset(local_x, local_z).ok_or(TerrainError::InvalidRegion)?;
        self.foliage[index] = if cell.type_id == u8::MAX {
            FoliageCell::EMPTY
        } else {
            cell
        };
        Ok(())
    }

    pub(crate) fn quantized_heights(&self) -> Vec<i64> {
        self.heights
            .iter()
            .map(|height| i64::from(self.base) + i64::from(*height))
            .collect()
    }
}

pub(crate) fn encode_quantized_heights(values: &[i64]) -> Result<(i32, Vec<u16>), TerrainError> {
    let mut min = i64::MAX;
    let mut max = i64::MIN;
    for value in values {
        if i32::try_from(*value).is_err() {
            return Err(TerrainError::HeightOutOfRange);
        }
        min = min.min(*value);
        max = max.max(*value);
    }
    if max - min > i64::from(u16::MAX) {
        return Err(TerrainError::HeightSpanExceeded);
    }
    let base = i32::try_from(min).map_err(|_| TerrainError::HeightOutOfRange)?;
    let heights = values
        .iter()
        .map(|value| u16::try_from(value - min).map_err(|_| TerrainError::HeightSpanExceeded))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((base, heights))
}

fn vertex_offset(local_x: usize, local_z: usize) -> Option<usize> {
    if local_x > CHUNK_CELLS || local_z > CHUNK_CELLS {
        return None;
    }
    Some(local_z * CHUNK_VERTICES + local_x)
}

fn cell_offset(local_x: usize, local_z: usize) -> Option<usize> {
    if local_x >= CHUNK_CELLS || local_z >= CHUNK_CELLS {
        return None;
    }
    Some(local_z * CHUNK_CELLS + local_x)
}
