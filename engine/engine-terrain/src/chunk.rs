use crate::coord::vertex_offset;
use crate::{CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, TerrainError};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

pub const TERRAIN_PALETTE_SIZE: usize = 8;
pub(crate) const VERTEX_COUNT: usize = CHUNK_VERTICES * CHUNK_VERTICES;
pub(crate) const CELL_COUNT: usize = CHUNK_CELLS * CHUNK_CELLS;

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

    /// Builds a chunk using the same storage checks as the chunk decoder.
    pub fn from_parts(
        coord: ChunkCoord,
        heights_q: Vec<i64>,
        palette: [u8; TERRAIN_PALETTE_SIZE],
        weights: Vec<[u8; TERRAIN_PALETTE_SIZE]>,
        mut foliage: Vec<FoliageCell>,
    ) -> Result<Self, TerrainError> {
        if heights_q.len() != VERTEX_COUNT {
            return Err(TerrainError::RegionBufferLength);
        }
        for cell in &mut foliage {
            if cell.type_id == u8::MAX {
                *cell = FoliageCell::EMPTY;
            }
        }
        let (base, heights) = encode_quantized_heights(&heights_q)?;
        let chunk = Self {
            coord,
            base,
            heights,
            palette,
            weights,
            foliage,
        };
        crate::format::validate_storage(&chunk)?;
        Ok(chunk)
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

    /// Row-major height offsets relative to `base()` (257 vertices per row).
    pub fn height_offsets(&self) -> &[u16] {
        &self.heights
    }

    /// Row-major vertex weights in palette-slot order.
    pub fn vertex_weights(&self) -> &[[u8; TERRAIN_PALETTE_SIZE]] {
        &self.weights
    }

    pub fn height_q(&self, local_x: usize, local_z: usize) -> Option<i64> {
        if local_x > CHUNK_CELLS || local_z > CHUNK_CELLS {
            return None;
        }
        let index = vertex_offset(local_x, local_z);
        Some(i64::from(self.base) + i64::from(self.heights[index]))
    }

    pub fn layer_weight(&self, local_x: usize, local_z: usize, layer_id: u8) -> Option<u8> {
        if local_x > CHUNK_CELLS || local_z > CHUNK_CELLS {
            return None;
        }
        let index = vertex_offset(local_x, local_z);
        Some(
            self.palette
                .iter()
                .position(|id| *id == layer_id)
                .map(|slot| self.weights[index][slot])
                .unwrap_or(0),
        )
    }

    pub fn set_layer_weight(
        &mut self,
        local_x: usize,
        local_z: usize,
        layer_id: u8,
        value: u8,
    ) -> Result<(), TerrainError> {
        if local_x > CHUNK_CELLS || local_z > CHUNK_CELLS {
            return Err(TerrainError::InvalidRegion);
        }
        let index = vertex_offset(local_x, local_z);
        let values = self.reweighted_layer_values(index, layer_id, value)?;
        self.update_layer_values_at(index, &values)?;
        Ok(())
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
        if local_x > CHUNK_CELLS || local_z > CHUNK_CELLS {
            return Err(TerrainError::InvalidRegion);
        }
        let index = vertex_offset(local_x, local_z);
        if i32::try_from(value).is_err() {
            return Err(TerrainError::HeightOutOfRange);
        }
        let base = i64::from(self.base);
        if value >= base
            && value - base <= i64::from(u16::MAX)
            && (value == base
                || self
                    .heights
                    .iter()
                    .enumerate()
                    .any(|(candidate, height)| candidate != index && *height == 0))
        {
            self.heights[index] = (value - base) as u16;
            return Ok(());
        }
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

    pub(crate) fn reweighted_layer_array(
        &self,
        index: usize,
        target: u8,
        value: u8,
    ) -> [(u8, u8); TERRAIN_PALETTE_SIZE + 1] {
        let mut result = [(u8::MAX, 0); TERRAIN_PALETTE_SIZE + 1];
        result[TERRAIN_PALETTE_SIZE] = (target, value);
        let mut total = 0_u16;
        for (slot, &id) in self.palette.iter().enumerate() {
            if id != u8::MAX && id != target {
                total += u16::from(self.weights[index][slot]);
            }
        }
        let remainder = u16::from(255 - value);
        if let Some(total) = NonZeroU16::new(total) {
            let mut residuals = [(0_u16, 0_usize); TERRAIN_PALETTE_SIZE];
            let mut count = 0;
            let mut allocated = 0;
            for (slot, &id) in self.palette.iter().enumerate() {
                let weight = self.weights[index][slot];
                if id == u8::MAX || id == target || weight == 0 {
                    continue;
                }
                let product = remainder * u16::from(weight);
                let amount = product / total;
                result[slot] = (id, amount as u8);
                allocated += amount;
                residuals[count] = (product % total, slot);
                count += 1;
            }
            residuals[..count].sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            for &(_, slot) in residuals.iter().take((remainder - allocated) as usize) {
                result[slot].1 += 1;
            }
        } else if remainder != 0 {
            let fallback = self
                .palette
                .iter()
                .enumerate()
                .filter(|(slot, id)| **id != u8::MAX && self.weights[index][*slot] != 0)
                .map(|(_, &id)| id)
                .min()
                .or_else(|| {
                    self.palette
                        .iter()
                        .copied()
                        .filter(|&id| id != u8::MAX)
                        .min()
                })
                .expect("valid vertex has a layer");
            if fallback == target {
                result[TERRAIN_PALETTE_SIZE].1 = 255;
            } else {
                result[0] = (fallback, remainder as u8);
            }
        }
        result
    }

    pub(crate) fn reweighted_layer_values(
        &self,
        index: usize,
        target_id: u8,
        target_weight: u8,
    ) -> Result<BTreeMap<u8, u8>, TerrainError> {
        if index >= VERTEX_COUNT || target_id == u8::MAX {
            return Err(TerrainError::InvalidRegion);
        }
        let mut current = BTreeMap::new();
        for (slot, id) in self.palette.iter().enumerate() {
            if *id != u8::MAX && self.weights[index][slot] != 0 {
                current.insert(*id, self.weights[index][slot]);
            }
        }
        reweighted_values(&current, &self.palette, target_id, target_weight)
    }

    #[cfg(test)]
    fn updated_layer_values_reference(
        &self,
        updated_values: &BTreeMap<usize, BTreeMap<u8, u8>>,
    ) -> Result<Self, TerrainError> {
        if updated_values.iter().any(|(index, values)| {
            *index >= VERTEX_COUNT
                || values.contains_key(&u8::MAX)
                || values
                    .values()
                    .map(|weight| u16::from(*weight))
                    .sum::<u16>()
                    != u16::from(u8::MAX)
        }) {
            return Err(TerrainError::InvalidRegion);
        }
        if updated_values.is_empty() {
            return Ok(self.clone());
        }

        let mut used_ids = BTreeSet::new();
        for index in 0..VERTEX_COUNT {
            if let Some(values) = updated_values.get(&index) {
                used_ids.extend(
                    values
                        .iter()
                        .filter_map(|(id, value)| (*value != 0).then_some(*id)),
                );
            } else {
                used_ids.extend(self.palette.iter().enumerate().filter_map(|(slot, id)| {
                    (*id != u8::MAX && self.weights[index][slot] != 0).then_some(*id)
                }));
            }
        }
        if used_ids.len() > TERRAIN_PALETTE_SIZE {
            return Err(TerrainError::LayerPaletteFull);
        }

        let mut palette = self.palette;
        for id in &mut palette {
            if *id != u8::MAX && !used_ids.contains(&*id) {
                *id = u8::MAX;
            }
        }
        for id in used_ids {
            if !palette.contains(&id) {
                let Some(slot) = palette.iter().position(|slot| *slot == u8::MAX) else {
                    return Err(TerrainError::LayerPaletteFull);
                };
                palette[slot] = id;
            }
        }

        let mut weights = self.weights.clone();
        for (index, values) in updated_values {
            let mut vertex = [0; TERRAIN_PALETTE_SIZE];
            for (id, value) in values {
                if *value != 0 {
                    let slot = palette
                        .iter()
                        .position(|slot_id| *slot_id == *id)
                        .ok_or(TerrainError::LayerPaletteFull)?;
                    vertex[slot] = *value;
                }
            }
            weights[*index] = vertex;
        }

        Ok(Self {
            coord: self.coord,
            base: self.base,
            heights: self.heights.clone(),
            palette,
            weights,
            foliage: self.foliage.clone(),
        })
    }

    pub(crate) fn updated_layer_values(
        &self,
        updated_values: &BTreeMap<usize, BTreeMap<u8, u8>>,
    ) -> Result<Self, TerrainError> {
        if updated_values.iter().any(|(index, values)| {
            *index >= VERTEX_COUNT
                || values.contains_key(&u8::MAX)
                || values
                    .values()
                    .map(|weight| u16::from(*weight))
                    .sum::<u16>()
                    != u16::from(u8::MAX)
        }) {
            return Err(TerrainError::InvalidRegion);
        }
        if updated_values.is_empty() {
            return Ok(self.clone());
        }

        let mut used = [false; 255];
        let mut changes = updated_values.iter().peekable();
        for (index, weights) in self.weights.iter().enumerate() {
            if changes
                .peek()
                .is_some_and(|(changed, _)| **changed == index)
            {
                let (_, values) = changes.next().expect("peeked change exists");
                for (&id, &value) in values {
                    if value != 0 {
                        used[id as usize] = true;
                    }
                }
            } else {
                for (slot, &id) in self.palette.iter().enumerate() {
                    if id != u8::MAX && weights[slot] != 0 {
                        used[id as usize] = true;
                    }
                }
            }
        }
        let used_ids: BTreeSet<_> = used
            .iter()
            .enumerate()
            .filter_map(|(id, &used)| used.then_some(id as u8))
            .collect();
        if used_ids.len() > TERRAIN_PALETTE_SIZE {
            return Err(TerrainError::LayerPaletteFull);
        }

        let mut palette = self.palette;
        for id in &mut palette {
            if *id != u8::MAX && !used_ids.contains(&*id) {
                *id = u8::MAX;
            }
        }
        for id in used_ids {
            if !palette.contains(&id) {
                let Some(slot) = palette.iter().position(|slot| *slot == u8::MAX) else {
                    return Err(TerrainError::LayerPaletteFull);
                };
                palette[slot] = id;
            }
        }

        let mut weights = self.weights.clone();
        for (index, values) in updated_values {
            let mut vertex = [0; TERRAIN_PALETTE_SIZE];
            for (id, value) in values {
                if *value != 0 {
                    let slot = palette
                        .iter()
                        .position(|slot_id| *slot_id == *id)
                        .ok_or(TerrainError::LayerPaletteFull)?;
                    vertex[slot] = *value;
                }
            }
            weights[*index] = vertex;
        }

        Ok(Self {
            coord: self.coord,
            base: self.base,
            heights: self.heights.clone(),
            palette,
            weights,
            foliage: self.foliage.clone(),
        })
    }

    fn update_layer_values_at(
        &mut self,
        index: usize,
        values: &BTreeMap<u8, u8>,
    ) -> Result<(), TerrainError> {
        if index >= VERTEX_COUNT
            || values.contains_key(&u8::MAX)
            || values
                .values()
                .map(|weight| u16::from(*weight))
                .sum::<u16>()
                != u16::from(u8::MAX)
        {
            return Err(TerrainError::InvalidRegion);
        }

        let mut used_ids = BTreeSet::new();
        for (vertex, weights) in self.weights.iter().enumerate() {
            if vertex == index {
                used_ids.extend(
                    values
                        .iter()
                        .filter_map(|(id, weight)| (*weight != 0).then_some(*id)),
                );
            } else {
                used_ids.extend(self.palette.iter().enumerate().filter_map(|(slot, id)| {
                    (*id != u8::MAX && weights[slot] != 0).then_some(*id)
                }));
            }
        }
        if used_ids.len() > TERRAIN_PALETTE_SIZE {
            return Err(TerrainError::LayerPaletteFull);
        }

        let mut palette = self.palette;
        for id in &mut palette {
            if *id != u8::MAX && !used_ids.contains(&*id) {
                *id = u8::MAX;
            }
        }
        for id in used_ids {
            if !palette.contains(&id) {
                let Some(slot) = palette.iter().position(|slot| *slot == u8::MAX) else {
                    return Err(TerrainError::LayerPaletteFull);
                };
                palette[slot] = id;
            }
        }

        let mut weights = [0; TERRAIN_PALETTE_SIZE];
        for (id, value) in values {
            if *value != 0 {
                let slot = palette
                    .iter()
                    .position(|slot_id| slot_id == id)
                    .ok_or(TerrainError::LayerPaletteFull)?;
                weights[slot] = *value;
            }
        }
        self.palette = palette;
        self.weights[index] = weights;
        Ok(())
    }
}

fn reweighted_values(
    current: &BTreeMap<u8, u8>,
    palette: &[u8; TERRAIN_PALETTE_SIZE],
    target_id: u8,
    target_weight: u8,
) -> Result<BTreeMap<u8, u8>, TerrainError> {
    if target_id == u8::MAX {
        return Err(TerrainError::InvalidRegion);
    }
    let other_total = current
        .iter()
        .filter_map(|(id, weight)| (*id != target_id).then_some(u16::from(*weight)))
        .sum::<u16>();
    let remainder = u16::from(u8::MAX - target_weight);
    let mut result = BTreeMap::new();
    if target_weight != 0 {
        result.insert(target_id, target_weight);
    }

    if let Some(other_total) = NonZeroU16::new(other_total) {
        let mut allocations = Vec::new();
        let mut allocated = 0_u16;
        for (id, weight) in current.iter().filter(|(id, _)| **id != target_id) {
            let slot = palette
                .iter()
                .position(|palette_id| palette_id == id)
                .ok_or(TerrainError::LayerPaletteFull)?;
            let product = remainder * u16::from(*weight);
            let amount = product / other_total;
            let residual = product % other_total;
            allocated += amount;
            allocations.push((*id, slot, amount, residual));
        }
        allocations.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.1.cmp(&b.1)));
        for allocation in allocations
            .iter_mut()
            .take((remainder - allocated) as usize)
        {
            allocation.2 += 1;
        }
        for (id, _, amount, _) in allocations {
            if amount != 0 {
                result.insert(id, amount as u8);
            }
        }
    } else if remainder != 0 {
        let fallback = current
            .keys()
            .next()
            .copied()
            .or_else(|| palette.iter().copied().filter(|id| *id != u8::MAX).min())
            .ok_or(TerrainError::LayerPaletteFull)?;
        let entry = result.entry(fallback).or_insert(0_u8);
        *entry = entry.saturating_add(remainder as u8);
    }
    Ok(result)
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

fn cell_offset(local_x: usize, local_z: usize) -> Option<usize> {
    if local_x >= CHUNK_CELLS || local_z >= CHUNK_CELLS {
        return None;
    }
    Some(local_z * CHUNK_CELLS + local_x)
}

#[cfg(test)]
mod tests {
    use super::{TERRAIN_PALETTE_SIZE, TerrainChunk, VERTEX_COUNT};
    use crate::{ChunkCoord, TerrainError};
    use std::collections::BTreeMap;

    #[test]
    fn layer_weight_uses_largest_remainder_and_slot_order_for_ties() {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 1).unwrap();
        chunk.set_layer_weight(0, 0, 2, 127).unwrap();
        chunk.set_layer_weight(0, 0, 3, 127).unwrap();
        chunk.set_layer_weight(0, 0, 3, 1).unwrap();
        assert_eq!(chunk.layer_weight(0, 0, 1), Some(127));
        assert_eq!(chunk.layer_weight(0, 0, 2), Some(127));
        assert_eq!(chunk.layer_weight(0, 0, 3), Some(1));

        chunk.set_layer_weight(0, 0, 3, 254).unwrap();
        assert_eq!(chunk.layer_weight(0, 0, 1), Some(1));
        assert_eq!(chunk.layer_weight(0, 0, 2), Some(0));
        assert_eq!(chunk.layer_weight(0, 0, 3), Some(254));
        assert_eq!(
            chunk.weights[0]
                .iter()
                .map(|value| u16::from(*value))
                .sum::<u16>(),
            255
        );
    }

    #[test]
    fn freed_palette_slot_is_reused_in_the_same_atomic_operation() {
        let chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 4).unwrap();
        let updates = (0..VERTEX_COUNT)
            .map(|index| (index, BTreeMap::from([(9, u8::MAX)])))
            .collect::<BTreeMap<_, _>>();
        let updated = chunk.updated_layer_values(&updates).unwrap();

        assert_eq!(updated.palette()[0], 9);
        assert_eq!(updated.layer_weight(100, 100, 4), Some(0));
        assert_eq!(updated.layer_weight(100, 100, 9), Some(u8::MAX));
        assert_eq!(updated.palette().len(), TERRAIN_PALETTE_SIZE);
    }

    #[test]
    fn palette_overflow_rejects_without_mutating_the_chunk() {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
        for id in 1..=7 {
            chunk.set_layer_weight(0, 0, id, 1).unwrap();
        }
        let before = chunk.clone();
        assert!(matches!(
            chunk.set_layer_weight(0, 0, 8, 1),
            Err(TerrainError::LayerPaletteFull)
        ));
        assert_eq!(chunk, before);
    }

    #[test]
    fn layer_weight_sums_stay_at_255_after_repeated_writes() {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
        for id in 1..=7 {
            chunk.set_layer_weight(5, 6, id, 16 * id).unwrap();
            let sum = chunk.weights[6 * 257 + 5]
                .iter()
                .map(|value| u16::from(*value))
                .sum::<u16>();
            assert_eq!(sum, 255);
        }
        assert_eq!(
            chunk.palette().iter().filter(|id| **id != u8::MAX).count(),
            8
        );
    }

    #[test]
    fn setters_keep_allocations_when_the_base_and_palette_stay_stable() {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
        let heights = chunk.heights.as_ptr();
        chunk.set_height_q(1, 1, 1).unwrap();
        assert_eq!(chunk.heights.as_ptr(), heights);

        let weights = chunk.weights.as_ptr();
        chunk.set_layer_weight(1, 1, 1, 64).unwrap();
        assert_eq!(chunk.weights.as_ptr(), weights);
    }
    #[test]
    fn layer_updates_match_reference_with_fixed_seed() {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
        let mut seed = 73_u64;
        for iteration in 0..16 {
            let mut changes = std::collections::BTreeMap::new();
            for _ in 0..1000 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let index = (seed >> 32) as usize % VERTEX_COUNT;
                let id = (seed % if iteration % 3 == 0 { 12 } else { 6 }) as u8;
                changes.insert(
                    index,
                    chunk
                        .reweighted_layer_values(index, id, (seed >> 16) as u8)
                        .unwrap(),
                );
            }
            let actual = chunk.updated_layer_values(&changes);
            let expected = chunk.updated_layer_values_reference(&changes);
            assert_eq!(actual, expected);
            if let Ok(updated) = actual {
                chunk = updated;
            }
        }
    }
}

#[cfg(test)]
mod parts_tests {
    use super::*;
    fn parts(c: &TerrainChunk) -> Result<TerrainChunk, TerrainError> {
        TerrainChunk::from_parts(
            c.coord,
            c.quantized_heights(),
            c.palette,
            c.weights.clone(),
            c.foliage.clone(),
        )
    }
    #[test]
    fn parts_equal_setters() {
        let mut c = TerrainChunk::new(ChunkCoord::new(-1, 2), 3).unwrap();
        c.set_height_q(2, 4, -100).unwrap();
        c.set_layer_weight(1, 2, 4, 90).unwrap();
        c.set_foliage(
            3,
            4,
            FoliageCell {
                type_id: 2,
                density: 45,
            },
        )
        .unwrap();
        assert_eq!(parts(&c).unwrap(), c);
    }
    #[test]
    fn parts_reject_invalid_storage() {
        let c = TerrainChunk::new(ChunkCoord::new(0, 0), 3).unwrap();
        let mut bad = c.clone();
        bad.foliage[0].density = 1;
        assert_eq!(parts(&bad).unwrap(), c);
        assert_eq!(
            TerrainChunk::decode(&bad.encode().unwrap(), bad.coord).unwrap(),
            bad
        );
        let mut bad = c.clone();
        bad.weights.pop();
        assert!(parts(&bad).is_err());
        let mut bad = c.clone();
        bad.foliage.pop();
        assert!(parts(&bad).is_err());
        let mut bad = c.clone();
        bad.palette[1] = 3;
        assert!(parts(&bad).is_err());
        let mut bad = c.clone();
        bad.palette.fill(255);
        assert!(parts(&bad).is_err());
        let mut bad = c.clone();
        bad.weights[0][0] = 254;
        assert!(parts(&bad).is_err());
        let mut bad = c.clone();
        bad.weights[0] = [0, 255, 0, 0, 0, 0, 0, 0];
        assert!(parts(&bad).is_err());
        let build = |h| {
            TerrainChunk::from_parts(c.coord, h, c.palette, c.weights.clone(), c.foliage.clone())
        };
        assert_eq!(build(vec![]), Err(TerrainError::RegionBufferLength));
        assert_eq!(
            build(vec![i64::MAX; VERTEX_COUNT]),
            Err(TerrainError::HeightOutOfRange)
        );
        let mut h = vec![0; VERTEX_COUNT];
        h[0] = 65536;
        assert_eq!(build(h), Err(TerrainError::HeightSpanExceeded));
    }
}
