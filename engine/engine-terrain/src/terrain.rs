use crate::chunk::encode_quantized_heights;
use crate::coord::vertex_offset;
use crate::format::validate_storage;
use crate::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, FoliageCell, GridRect, TerrainChunk, TerrainDesc,
    TerrainError, TerrainLayer,
};
use glam::{DVec2, DVec3};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerWeight {
    pub layer_id: u8,
    pub weight: u8,
}

/// A world-space triangle sample. Layer pairs are sorted by ID.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainSurface {
    pub height: f64,
    pub normal: DVec3,
    pub layers: Vec<(u8, f64)>,
    pub approximate: bool,
}

/// Canonical cell chosen before checking which full chunks are resident.
pub struct SurfacePoint {
    coord: ChunkCoord,
    cell: [usize; 2],
    fraction: [f64; 2],
    origin_y: f64,
    size: f64,
    step: f64,
}

impl SurfacePoint {
    /// `contains` must describe manifest coverage, including unloaded chunks.
    pub fn locate(
        origin: [f32; 3],
        x: f64,
        z: f64,
        size: f64,
        step: f64,
        contains: impl Fn(ChunkCoord) -> bool,
    ) -> Option<Self> {
        Self::locate_exact(origin.map(f64::from), x, z, size, step, contains)
    }

    /// [`Self::locate`] with an origin that `f32` cannot represent far from zero.
    pub fn locate_exact(
        origin: [f64; 3],
        x: f64,
        z: f64,
        size: f64,
        step: f64,
        contains: impl Fn(ChunkCoord) -> bool,
    ) -> Option<Self> {
        let (gx, fx) = surface_coordinate(x, origin[0], size)?;
        let (gz, fz) = surface_coordinate(z, origin[2], size)?;
        for (cx, u) in adjacent_cells(gx, fx).into_iter().flatten() {
            let Some((x, lx)) = crate::global_cell_location(cx) else {
                continue;
            };
            for (cz, v) in adjacent_cells(gz, fz).into_iter().flatten() {
                let Some((z, lz)) = crate::global_cell_location(cz) else {
                    continue;
                };
                let coord = ChunkCoord::new(x, z);
                if contains(coord) {
                    return Some(Self {
                        coord,
                        cell: [lx.into(), lz.into()],
                        fraction: [u, v],
                        origin_y: origin[1],
                        size,
                        step,
                    });
                }
            }
        }
        None
    }

    pub fn coord(&self) -> ChunkCoord {
        self.coord
    }

    pub fn exact(&self, chunk: &TerrainChunk) -> Option<TerrainSurface> {
        (chunk.coord() == self.coord).then(|| {
            self.interpolate(
                1,
                chunk.base(),
                chunk.height_offsets(),
                chunk.palette(),
                chunk.vertex_weights(),
            )
        })
    }

    pub(crate) fn interpolate(
        &self,
        stride: usize,
        base: i32,
        heights: &[u16],
        palette: &[u8; crate::TERRAIN_PALETTE_SIZE],
        weights: &[[u8; crate::TERRAIN_PALETTE_SIZE]],
    ) -> TerrainSurface {
        let width = CHUNK_CELLS / stride + 1;
        let [x, z] = self.cell;
        let i = z / stride * width + x / stride;
        let [fx, fz] = std::array::from_fn(|axis| {
            ((self.cell[axis] % stride) as f64 + self.fraction[axis]) / stride as f64
        });
        let indices = [i, i + 1, i + width, i + width + 1];
        let h = indices.map(|j| i64::from(base) + i64::from(heights[j]));
        let size = self.size * stride as f64;
        let (dx, dz) = if fx >= fz {
            (h[1] - h[0], h[3] - h[1])
        } else {
            (h[3] - h[2], h[2] - h[0])
        };
        let normal = DVec3::new(-dx as f64 * self.step, size, -dz as f64 * self.step).normalize();
        let mut layers = Vec::new();
        for (slot, &id) in palette.iter().enumerate() {
            let w = indices.map(|j| i64::from(weights[j][slot]));
            let weight = triangle_height(w, fx, fz) / 255.0;
            if weight > 0.0 {
                layers.push((id, weight));
            }
        }
        layers.sort_unstable_by_key(|pair| pair.0);
        TerrainSurface {
            height: self.origin_y + triangle_height(h, fx, fz) * self.step,
            normal,
            layers,
            approximate: stride != 1,
        }
    }
}

/// A complete CPU-side terrain whose chunk seams and manifest references are validated.
#[derive(Clone, Debug, PartialEq)]
pub struct Terrain {
    desc: TerrainDesc,
    chunks: BTreeMap<ChunkCoord, TerrainChunk>,
}

impl Terrain {
    /// Creates empty data chunks for every coordinate declared by the descriptor.
    pub fn new(desc: TerrainDesc) -> Result<Self, TerrainError> {
        desc.validate()?;
        let default_layer = desc
            .layers
            .iter()
            .map(|layer| layer.id)
            .min()
            .ok_or_else(|| {
                TerrainError::InvalidManifest("at least one layer is required".into())
            })?;
        let chunks = desc
            .chunks
            .iter()
            .map(|coord| TerrainChunk::new(*coord, default_layer))
            .collect::<Result<Vec<_>, _>>()?;
        Self::from_parts(desc, chunks)
    }

    /// Builds a terrain only when chunks exactly match the descriptor and all shared vertices agree.
    pub fn from_parts(desc: TerrainDesc, chunks: Vec<TerrainChunk>) -> Result<Self, TerrainError> {
        desc.validate()?;
        let declared = desc.chunks.iter().copied().collect::<BTreeSet<_>>();
        let mut by_coord = BTreeMap::new();
        for chunk in chunks {
            let coord = chunk.coord();
            if !declared.contains(&coord) {
                return Err(TerrainError::ChunkNotDeclared(coord));
            }
            desc.validate_chunk(&chunk)?;
            if by_coord.insert(coord, chunk).is_some() {
                return Err(TerrainError::ChunkExists(coord));
            }
        }
        for coord in &declared {
            if !by_coord.contains_key(coord) {
                return Err(TerrainError::ChunkMissing(*coord));
            }
        }
        validate_seams(&desc, &by_coord)?;
        Ok(Self {
            desc,
            chunks: by_coord,
        })
    }

    pub fn desc(&self) -> &TerrainDesc {
        &self.desc
    }

    pub fn chunk(&self, coord: ChunkCoord) -> Option<&TerrainChunk> {
        self.chunks.get(&coord)
    }

    pub fn chunks(&self) -> impl ExactSizeIterator<Item = (&ChunkCoord, &TerrainChunk)> {
        self.chunks.iter()
    }

    /// Atomically replaces existing chunks, validating storage, references and all shared seams.
    /// Duplicate or missing coordinates and invalid chunks leave the terrain unchanged.
    pub fn replace_chunks(&mut self, chunks: Vec<TerrainChunk>) -> Result<(), TerrainError> {
        let mut replacements = BTreeMap::new();
        for chunk in chunks {
            let coord = chunk.coord();
            if !self.chunks.contains_key(&coord) {
                return Err(TerrainError::ChunkMissing(coord));
            }
            self.desc.validate_chunk(&chunk)?;
            if replacements.insert(coord, chunk).is_some() {
                return Err(TerrainError::ChunkExists(coord));
            }
        }
        let candidate = self
            .chunks
            .iter()
            .map(|(coord, chunk)| (*coord, replacements.get(coord).unwrap_or(chunk)))
            .collect();
        validate_seam_refs(&self.desc, &candidate)?;
        self.chunks.extend(replacements);
        Ok(())
    }

    /// Removes a foliage type and clears its cells; an unknown id leaves all data unchanged.
    pub fn remove_foliage_type(&mut self, id: u8) -> Result<(), TerrainError> {
        let index = self
            .desc
            .foliage_types
            .iter()
            .position(|entry| entry.id == id)
            .ok_or(TerrainError::UnknownFoliageTypeId(id))?;
        for chunk in self.chunks.values_mut() {
            for cell in &mut chunk.foliage {
                if cell.type_id == id {
                    *cell = FoliageCell::EMPTY;
                }
            }
        }
        self.desc.foliage_types.remove(index);
        Ok(())
    }

    pub fn add_layer(&mut self, layer: TerrainLayer) -> Result<(), TerrainError> {
        let mut desc = self.desc.clone();
        desc.layers.push(layer);
        desc.validate()?;
        self.desc = desc;
        Ok(())
    }

    pub fn set_layer(&mut self, layer: TerrainLayer) -> Result<(), TerrainError> {
        let Some(index) = self
            .desc
            .layers
            .iter()
            .position(|existing| existing.id == layer.id)
        else {
            return Err(TerrainError::UnknownLayerId(layer.id));
        };
        let mut desc = self.desc.clone();
        desc.layers[index] = layer;
        desc.validate()?;
        self.desc = desc;
        Ok(())
    }

    pub fn remove_layer(&mut self, layer_id: u8) -> Result<(), TerrainError> {
        if self.desc.layers.len() == 1 {
            return Err(TerrainError::InvalidManifest(
                "a terrain must keep at least one layer".into(),
            ));
        }
        let Some(index) = self
            .desc
            .layers
            .iter()
            .position(|layer| layer.id == layer_id)
        else {
            return Err(TerrainError::UnknownLayerId(layer_id));
        };

        let mut desc = self.desc.clone();
        desc.layers.remove(index);
        desc.validate()?;
        let fallback_layer = desc.layers.iter().map(|layer| layer.id).min().unwrap();
        let mut chunks = BTreeMap::new();
        for (coord, chunk) in &self.chunks {
            let updated = remove_layer_from_chunk(chunk, layer_id, fallback_layer)?;
            desc.validate_chunk(&updated)?;
            chunks.insert(*coord, updated);
        }
        validate_seams(&desc, &chunks)?;

        self.desc = desc;
        self.chunks = chunks;
        Ok(())
    }

    pub fn height_q_at(&self, global_x: i64, global_z: i64) -> Option<i64> {
        self.vertex_chunk_candidates(global_x, global_z)
            .into_iter()
            .flatten()
            .find_map(|(coord, local_x, local_z)| {
                self.chunks
                    .get(&coord)
                    .and_then(|chunk| chunk.height_q(local_x, local_z))
            })
    }

    pub fn layer_weight_at(&self, global_x: i64, global_z: i64, layer_id: u8) -> Option<u8> {
        self.vertex_chunk_candidates(global_x, global_z)
            .into_iter()
            .flatten()
            .find_map(|(coord, local_x, local_z)| {
                self.chunks
                    .get(&coord)
                    .and_then(|chunk| chunk.layer_weight(local_x, local_z, layer_id))
            })
    }

    pub fn layer_weights_at(&self, global_x: i64, global_z: i64) -> Option<Vec<LayerWeight>> {
        self.vertex_chunk_candidates(global_x, global_z)
            .into_iter()
            .flatten()
            .find_map(|(coord, local_x, local_z)| {
                let chunk = self.chunks.get(&coord)?;
                Some(layer_weights(chunk, local_x, local_z))
            })
    }

    pub fn foliage_at(&self, global_x: i64, global_z: i64) -> Option<FoliageCell> {
        let (chunk_x, local_x) = crate::global_cell_location(global_x)?;
        let (chunk_z, local_z) = crate::global_cell_location(global_z)?;
        self.chunks
            .get(&ChunkCoord::new(chunk_x, chunk_z))?
            .foliage_at(usize::from(local_x), usize::from(local_z))
    }

    pub fn read_heights_q(&self, rect: GridRect) -> Result<Vec<Option<i64>>, TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut values = Vec::with_capacity(len);
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                values.push(self.height_q_at(global_x, global_z));
            }
        }
        Ok(values)
    }

    /// Reads one layer channel, returning zero for unloaded vertices or absent layers.
    pub fn read_layer_weight(&self, rect: GridRect, layer_id: u8) -> Result<Vec<u8>, TerrainError> {
        let (width, _, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        let mut values = vec![0; len];
        if len == 0 {
            return Ok(values);
        }
        for (&coord, chunk) in &self.chunks {
            let ox = i64::from(coord.x) * CHUNK_CELLS as i64;
            let oz = i64::from(coord.z) * CHUNK_CELLS as i64;
            let Some(slot) = chunk.palette.iter().position(|&id| id == layer_id) else {
                continue;
            };
            let x0 = rect.min_x.max(ox);
            let x1 = rect.max_x.min(ox + CHUNK_VERTICES as i64);
            if x0 >= x1 {
                continue;
            }
            for z in rect.min_z.max(oz)..rect.max_z.min(oz + CHUNK_VERTICES as i64) {
                let source = (z - oz) as usize * CHUNK_VERTICES + (x0 - ox) as usize;
                let target = (z - rect.min_z) as usize * width + (x0 - rect.min_x) as usize;
                for (out, weights) in values[target..target + (x1 - x0) as usize]
                    .iter_mut()
                    .zip(&chunk.weights[source..source + (x1 - x0) as usize])
                {
                    *out = weights[slot];
                }
            }
        }
        Ok(values)
    }

    pub fn read_layer_weights(
        &self,
        rect: GridRect,
    ) -> Result<Vec<Option<Vec<LayerWeight>>>, TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut values = Vec::with_capacity(len);
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                values.push(self.layer_weights_at(global_x, global_z));
            }
        }
        Ok(values)
    }

    pub fn read_foliage(&self, rect: GridRect) -> Result<Vec<Option<FoliageCell>>, TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut values = Vec::with_capacity(len);
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                values.push(self.foliage_at(global_x, global_z));
            }
        }
        Ok(values)
    }

    #[cfg(test)]
    fn write_heights_q_reference(
        &mut self,
        rect: GridRect,
        values: &[i64],
    ) -> Result<(), TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if values.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        if values.iter().any(|value| i32::try_from(*value).is_err()) {
            return Err(TerrainError::HeightOutOfRange);
        }

        let mut updates = BTreeMap::<ChunkCoord, Vec<(usize, i64)>>::new();
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                let value = values[row * width + column];
                for (coord, local_x, local_z) in self.vertex_targets(global_x, global_z) {
                    let index = local_z * CHUNK_VERTICES + local_x;
                    updates.entry(coord).or_default().push((index, value));
                }
            }
        }

        let mut prepared = BTreeMap::new();
        for (coord, changes) in updates {
            let chunk = self.chunks.get(&coord).expect("targets are loaded chunks");
            let mut heights = chunk.quantized_heights();
            for (index, value) in changes {
                heights[index] = value;
            }
            prepared.insert(coord, encode_quantized_heights(&heights)?);
        }
        for (coord, (base, heights)) in prepared {
            let chunk = self.chunks.get_mut(&coord).expect("prepared chunk exists");
            chunk.base = base;
            chunk.heights = heights;
        }
        Ok(())
    }

    /// Writes quantized heights to every loaded copy of each global vertex.
    pub fn write_heights_q(&mut self, rect: GridRect, values: &[i64]) -> Result<(), TerrainError> {
        let (width, _height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if values.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        if values.iter().any(|value| i32::try_from(*value).is_err()) {
            return Err(TerrainError::HeightOutOfRange);
        }

        // Prepare bounds first: failed writes must leave every seam copy unchanged.
        let mut prepared = Vec::new();
        for (&coord, chunk) in &self.chunks {
            let ox = i64::from(coord.x) * CHUNK_CELLS as i64;
            let oz = i64::from(coord.z) * CHUNK_CELLS as i64;
            let x0 = rect.min_x.max(ox);
            let z0 = rect.min_z.max(oz);
            let x1 = rect.max_x.min(ox + CHUNK_VERTICES as i64);
            let z1 = rect.max_z.min(oz + CHUNK_VERTICES as i64);
            if x0 >= x1 || z0 >= z1 {
                continue;
            }
            let mut min = i64::MAX;
            let mut max = i64::MIN;
            for z in 0..CHUNK_VERTICES {
                for x in 0..CHUNK_VERTICES {
                    let gx = ox + x as i64;
                    let gz = oz + z as i64;
                    let value = if gx >= x0 && gx < x1 && gz >= z0 && gz < z1 {
                        values[(gz - rect.min_z) as usize * width + (gx - rect.min_x) as usize]
                    } else {
                        i64::from(chunk.base) + i64::from(chunk.heights[z * CHUNK_VERTICES + x])
                    };
                    min = min.min(value);
                    max = max.max(value);
                }
            }
            if max - min > i64::from(u16::MAX) {
                return Err(TerrainError::HeightSpanExceeded);
            }
            prepared.push((coord, min as i32, ox, oz, x0, z0, x1, z1));
        }
        for (coord, base, ox, oz, x0, z0, x1, z1) in prepared {
            let chunk = self.chunks.get_mut(&coord).expect("prepared chunk exists");
            if base != chunk.base {
                let delta = i64::from(chunk.base) - i64::from(base);
                // Updated entries are overwritten below; only preserved entries need rebasing.
                for z in 0..CHUNK_VERTICES {
                    for x in 0..CHUNK_VERTICES {
                        let gx = ox + x as i64;
                        let gz = oz + z as i64;
                        if gx < x0 || gx >= x1 || gz < z0 || gz >= z1 {
                            let h = &mut chunk.heights[z * CHUNK_VERTICES + x];
                            *h = (i64::from(*h) + delta) as u16;
                        }
                    }
                }
            }
            for z in z0..z1 {
                let source = (z - rect.min_z) as usize * width + (x0 - rect.min_x) as usize;
                let target = (z - oz) as usize * CHUNK_VERTICES + (x0 - ox) as usize;
                for (out, value) in chunk.heights[target..target + (x1 - x0) as usize]
                    .iter_mut()
                    .zip(&values[source..source + (x1 - x0) as usize])
                {
                    *out = (*value - i64::from(base)) as u16;
                }
            }
            chunk.base = base;
        }
        Ok(())
    }

    pub fn write_heights_meters(
        &mut self,
        rect: GridRect,
        meters: &[f64],
    ) -> Result<(), TerrainError> {
        let (_, _, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if meters.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        let values = meters
            .iter()
            .map(|value| quantize_height(*value, self.desc.height_step))
            .collect::<Result<Vec<_>, _>>()?;
        self.write_heights_q(rect, &values)
    }

    pub fn set_height_q(
        &mut self,
        global_x: i64,
        global_z: i64,
        value: i64,
    ) -> Result<(), TerrainError> {
        let rect = point_rect(global_x, global_z)?;
        self.write_heights_q(rect, &[value])
    }

    /// Writes one global layer weight per vertex and frees unused palette slots before allocating.
    pub fn write_layer_weights(
        &mut self,
        rect: GridRect,
        layer_id: u8,
        values: &[u8],
    ) -> Result<(), TerrainError> {
        let (width, _, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if values.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        if self.desc.layer(layer_id).is_none() {
            return Err(TerrainError::UnknownLayerId(layer_id));
        }
        let mut prepared = Vec::new();
        for (&coord, chunk) in &self.chunks {
            let ox = i64::from(coord.x) * CHUNK_CELLS as i64;
            let oz = i64::from(coord.z) * CHUNK_CELLS as i64;
            let x0 = rect.min_x.max(ox);
            let z0 = rect.min_z.max(oz);
            let x1 = rect.max_x.min(ox + CHUNK_VERTICES as i64);
            let z1 = rect.max_z.min(oz + CHUNK_VERTICES as i64);
            if x0 >= x1 || z0 >= z1 {
                continue;
            }
            let mut updates = Vec::with_capacity(((x1 - x0) * (z1 - z0)) as usize);
            for z in z0..z1 {
                for x in x0..x1 {
                    let index = (z - oz) as usize * CHUNK_VERTICES + (x - ox) as usize;
                    let value =
                        values[(z - rect.min_z) as usize * width + (x - rect.min_x) as usize];
                    let (source, source_index) = if x == ox
                        || x == ox + CHUNK_CELLS as i64
                        || z == oz
                        || z == oz + CHUNK_CELLS as i64
                    {
                        let (c, lx, lz) = self.vertex_targets(x, z)[0];
                        (&self.chunks[&c], lz * CHUNK_VERTICES + lx)
                    } else {
                        (chunk, index)
                    };
                    updates.push((
                        index,
                        source.reweighted_layer_array(source_index, layer_id, value),
                    ));
                }
            }
            let mut used = [false; 255];
            let mut next = updates.iter().peekable();
            for (index, weights) in chunk.weights.iter().enumerate() {
                if next.peek().is_some_and(|(i, _)| *i == index) {
                    for &(id, weight) in &next.next().unwrap().1 {
                        if weight != 0 {
                            used[id as usize] = true;
                        }
                    }
                } else {
                    for (&id, &weight) in chunk.palette.iter().zip(weights) {
                        if id != u8::MAX && weight != 0 {
                            used[id as usize] = true;
                        }
                    }
                }
            }
            if used.iter().filter(|&&v| v).count() > crate::TERRAIN_PALETTE_SIZE {
                return Err(TerrainError::LayerPaletteFull);
            }
            let mut output = chunk.clone();
            for id in &mut output.palette {
                if *id != u8::MAX && !used[*id as usize] {
                    *id = u8::MAX;
                }
            }
            for (id, &present) in used.iter().enumerate() {
                if present && !output.palette.contains(&(id as u8)) {
                    let slot = output.palette.iter().position(|&v| v == u8::MAX).unwrap();
                    output.palette[slot] = id as u8;
                }
            }
            let mut slots = [0; 255];
            for (slot, &id) in output.palette.iter().enumerate() {
                if id != u8::MAX {
                    slots[id as usize] = slot;
                }
            }
            for (index, weights) in updates {
                let out = &mut output.weights[index];
                *out = [0; crate::TERRAIN_PALETTE_SIZE];
                for (id, weight) in weights {
                    if weight != 0 {
                        out[slots[id as usize]] = weight;
                    }
                }
            }
            prepared.push((coord, output));
        }
        for (coord, chunk) in prepared {
            self.chunks.insert(coord, chunk);
        }
        Ok(())
    }

    #[cfg(test)]
    fn write_layer_weights_reference(
        &mut self,
        rect: GridRect,
        layer_id: u8,
        values: &[u8],
    ) -> Result<(), TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if values.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        if self.desc.layer(layer_id).is_none() {
            return Err(TerrainError::UnknownLayerId(layer_id));
        }

        let mut updates = BTreeMap::<ChunkCoord, BTreeMap<usize, BTreeMap<u8, u8>>>::new();
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                let value = values[row * width + column];
                let targets = self.vertex_targets(global_x, global_z);
                let Some((canonical_coord, canonical_x, canonical_z)) = targets.first().copied()
                else {
                    continue;
                };
                // Resolve palette-slot ties once, then keep every seam copy identical.
                let canonical_index = canonical_z * CHUNK_VERTICES + canonical_x;
                let global_weights = self
                    .chunks
                    .get(&canonical_coord)
                    .expect("canonical target is a loaded chunk")
                    .reweighted_layer_values(canonical_index, layer_id, value)?;
                for (coord, local_x, local_z) in targets {
                    let index = local_z * CHUNK_VERTICES + local_x;
                    updates
                        .entry(coord)
                        .or_default()
                        .insert(index, global_weights.clone());
                }
            }
        }

        let mut prepared = BTreeMap::new();
        for (coord, changes) in updates {
            let chunk = self.chunks.get(&coord).expect("targets are loaded chunks");
            prepared.insert(coord, chunk.updated_layer_values(&changes)?);
        }
        for (coord, chunk) in prepared {
            self.chunks.insert(coord, chunk);
        }
        Ok(())
    }

    pub fn set_layer_weight(
        &mut self,
        global_x: i64,
        global_z: i64,
        layer_id: u8,
        value: u8,
    ) -> Result<(), TerrainError> {
        let rect = point_rect(global_x, global_z)?;
        self.write_layer_weights(rect, layer_id, &[value])
    }

    pub fn write_foliage(
        &mut self,
        rect: GridRect,
        values: &[FoliageCell],
    ) -> Result<(), TerrainError> {
        let (width, height, len) = rect.dimensions().ok_or(TerrainError::InvalidRegion)?;
        if values.len() != len {
            return Err(TerrainError::RegionBufferLength);
        }
        if len == 0 {
            return Ok(());
        }
        for cell in values {
            if cell.type_id != u8::MAX && self.desc.foliage_type(cell.type_id).is_none() {
                return Err(TerrainError::UnknownFoliageTypeId(cell.type_id));
            }
        }

        let mut updates = BTreeMap::<ChunkCoord, Vec<(usize, FoliageCell)>>::new();
        for row in 0..height {
            let global_z = rect.min_z + row as i64;
            for column in 0..width {
                let global_x = rect.min_x + column as i64;
                let Some((chunk_x, local_x)) = crate::global_cell_location(global_x) else {
                    continue;
                };
                let Some((chunk_z, local_z)) = crate::global_cell_location(global_z) else {
                    continue;
                };
                let coord = ChunkCoord::new(chunk_x, chunk_z);
                if self.chunks.contains_key(&coord) {
                    let index = usize::from(local_z) * CHUNK_CELLS + usize::from(local_x);
                    let cell = values[row * width + column];
                    updates.entry(coord).or_default().push((index, cell));
                }
            }
        }
        for (coord, changes) in updates {
            let chunk = self
                .chunks
                .get_mut(&coord)
                .expect("targets are loaded chunks");
            for (index, cell) in changes {
                chunk.foliage[index] = if cell.type_id == u8::MAX {
                    FoliageCell::EMPTY
                } else {
                    cell
                };
            }
        }
        Ok(())
    }

    pub fn set_foliage(
        &mut self,
        global_x: i64,
        global_z: i64,
        cell: FoliageCell,
    ) -> Result<(), TerrainError> {
        let rect = point_rect(global_x, global_z)?;
        self.write_foliage(rect, &[cell])
    }

    pub fn add_chunk(&mut self, coord: ChunkCoord) -> Result<(), TerrainError> {
        if self.chunks.contains_key(&coord) {
            return Err(TerrainError::ChunkExists(coord));
        }
        let default_layer = self
            .desc
            .layers
            .iter()
            .map(|layer| layer.id)
            .min()
            .ok_or_else(|| {
                TerrainError::InvalidManifest("at least one layer is required".into())
            })?;
        let mut heights = vec![0.0_f64; CHUNK_VERTICES * CHUNK_VERTICES];
        let mut weights = vec![BTreeMap::new(); CHUNK_VERTICES * CHUNK_VERTICES];
        let mut source_vertices = vec![false; CHUNK_VERTICES * CHUNK_VERTICES];
        let mut has_sides = [false; 4];
        for (side, dx, dz, vertical, dest_fixed, source_fixed) in [
            (0, -1, 0, true, 0, CHUNK_CELLS),
            (1, 1, 0, true, CHUNK_CELLS, 0),
            (2, 0, -1, false, 0, CHUNK_CELLS),
            (3, 0, 1, false, CHUNK_CELLS, 0),
        ] {
            let (Some(x), Some(z)) = (coord.x.checked_add(dx), coord.z.checked_add(dz)) else {
                continue;
            };
            let Some(neighbor) = self.chunks.get(&ChunkCoord::new(x, z)) else {
                continue;
            };
            has_sides[side] = true;
            for along in 0..=CHUNK_CELLS {
                let (destination, source) = if vertical {
                    ((dest_fixed, along), (source_fixed, along))
                } else {
                    ((along, dest_fixed), (along, source_fixed))
                };
                copy_boundary_vertex(
                    &mut heights,
                    &mut weights,
                    &mut source_vertices,
                    destination,
                    neighbor,
                    source,
                )?;
            }
        }

        for (dx, dz, sx, sz) in [
            (-1, -1, CHUNK_CELLS, CHUNK_CELLS),
            (1, -1, 0, CHUNK_CELLS),
            (-1, 1, CHUNK_CELLS, 0),
            (1, 1, 0, 0),
        ] {
            let (Some(x), Some(z)) = (coord.x.checked_add(dx), coord.z.checked_add(dz)) else {
                continue;
            };
            if let Some(neighbor) = self.chunks.get(&ChunkCoord::new(x, z)) {
                let dest_x = if dx < 0 { 0 } else { CHUNK_CELLS };
                let dest_z = if dz < 0 { 0 } else { CHUNK_CELLS };
                copy_boundary_vertex(
                    &mut heights,
                    &mut weights,
                    &mut source_vertices,
                    (dest_x, dest_z),
                    neighbor,
                    (sx, sz),
                )?;
            }
        }

        let has_any_neighbor = source_vertices.iter().any(|source| *source);
        if has_any_neighbor {
            fill_missing_corners(&mut heights, &mut weights, &source_vertices);
        } else {
            weights.fill(default_weight_map(default_layer));
        }

        for i in 0..=CHUNK_CELLS {
            let t = i as f64 / CHUNK_CELLS as f64;
            if !has_sides[0] {
                let index = vertex_offset(0, i);
                heights[index] = lerp(
                    heights[vertex_offset(0, 0)],
                    heights[vertex_offset(0, CHUNK_CELLS)],
                    t,
                );
                weights[index] = nearest_corner_weights(
                    &weights[vertex_offset(0, 0)],
                    &weights[vertex_offset(0, CHUNK_CELLS)],
                    t,
                );
            }
            if !has_sides[1] {
                let index = vertex_offset(CHUNK_CELLS, i);
                heights[index] = lerp(
                    heights[vertex_offset(CHUNK_CELLS, 0)],
                    heights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)],
                    t,
                );
                weights[index] = nearest_corner_weights(
                    &weights[vertex_offset(CHUNK_CELLS, 0)],
                    &weights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)],
                    t,
                );
            }
            if !has_sides[2] {
                let index = vertex_offset(i, 0);
                heights[index] = lerp(
                    heights[vertex_offset(0, 0)],
                    heights[vertex_offset(CHUNK_CELLS, 0)],
                    t,
                );
                weights[index] = nearest_corner_weights(
                    &weights[vertex_offset(0, 0)],
                    &weights[vertex_offset(CHUNK_CELLS, 0)],
                    t,
                );
            }
            if !has_sides[3] {
                let index = vertex_offset(i, CHUNK_CELLS);
                heights[index] = lerp(
                    heights[vertex_offset(0, CHUNK_CELLS)],
                    heights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)],
                    t,
                );
                weights[index] = nearest_corner_weights(
                    &weights[vertex_offset(0, CHUNK_CELLS)],
                    &weights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)],
                    t,
                );
            }
        }

        let q00 = heights[vertex_offset(0, 0)];
        let q10 = heights[vertex_offset(CHUNK_CELLS, 0)];
        let q01 = heights[vertex_offset(0, CHUNK_CELLS)];
        let q11 = heights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)];
        let corner_weights = [
            weights[vertex_offset(0, 0)].clone(),
            weights[vertex_offset(CHUNK_CELLS, 0)].clone(),
            weights[vertex_offset(0, CHUNK_CELLS)].clone(),
            weights[vertex_offset(CHUNK_CELLS, CHUNK_CELLS)].clone(),
        ];
        let mut boundary_layer_ids = BTreeSet::from([default_layer]);
        for i in 0..=CHUNK_CELLS {
            boundary_layer_ids.extend(weights[vertex_offset(0, i)].keys().copied());
            boundary_layer_ids.extend(weights[vertex_offset(CHUNK_CELLS, i)].keys().copied());
            boundary_layer_ids.extend(weights[vertex_offset(i, 0)].keys().copied());
            boundary_layer_ids.extend(weights[vertex_offset(i, CHUNK_CELLS)].keys().copied());
        }
        for z in 1..CHUNK_CELLS {
            let v = z as f64 / CHUNK_CELLS as f64;
            for x in 1..CHUNK_CELLS {
                let u = x as f64 / CHUNK_CELLS as f64;
                let left = vertex_offset(0, z);
                let right = vertex_offset(CHUNK_CELLS, z);
                let bottom = vertex_offset(x, 0);
                let top = vertex_offset(x, CHUNK_CELLS);
                let bilinear = (1.0 - u) * (1.0 - v) * q00
                    + u * (1.0 - v) * q10
                    + (1.0 - u) * v * q01
                    + u * v * q11;
                let index = vertex_offset(x, z);
                heights[index] = (1.0 - u) * heights[left]
                    + u * heights[right]
                    + (1.0 - v) * heights[bottom]
                    + v * heights[top]
                    - bilinear;

                let mut interpolated = BTreeMap::new();
                for layer_id in &boundary_layer_ids {
                    let left_right = lerp(
                        *weights[left].get(layer_id).unwrap_or(&0.0),
                        *weights[right].get(layer_id).unwrap_or(&0.0),
                        u,
                    );
                    let bottom_top = lerp(
                        *weights[bottom].get(layer_id).unwrap_or(&0.0),
                        *weights[top].get(layer_id).unwrap_or(&0.0),
                        v,
                    );
                    let corner =
                        (1.0 - u) * (1.0 - v) * *corner_weights[0].get(layer_id).unwrap_or(&0.0)
                            + u * (1.0 - v) * *corner_weights[1].get(layer_id).unwrap_or(&0.0)
                            + (1.0 - u) * v * *corner_weights[2].get(layer_id).unwrap_or(&0.0)
                            + u * v * *corner_weights[3].get(layer_id).unwrap_or(&0.0);
                    interpolated.insert(*layer_id, left_right + bottom_top - corner);
                }
                weights[index] = normalized_weight_map(&interpolated, default_layer);
            }
        }

        let quantized = heights
            .into_iter()
            .map(|height| height.round() as i64)
            .collect::<Vec<_>>();
        let (base, encoded_heights) = encode_quantized_heights(&quantized)?;
        let mut palette = [u8::MAX; crate::TERRAIN_PALETTE_SIZE];
        let mut layer_ids = weights
            .iter()
            .zip(&source_vertices)
            .filter(|(_, is_source)| **is_source)
            .flat_map(|(vertex, _)| {
                vertex
                    .iter()
                    .filter_map(|(layer_id, weight)| (*weight > 0.0).then_some(*layer_id))
            })
            .collect::<BTreeSet<_>>();
        if !has_any_neighbor && source_vertices.iter().any(|source| !source) {
            layer_ids.insert(default_layer);
        }
        if layer_ids.len() > crate::TERRAIN_PALETTE_SIZE {
            return Err(TerrainError::LayerPaletteFull);
        }
        for (slot, layer_id) in layer_ids.iter().copied().enumerate() {
            palette[slot] = layer_id;
        }
        let mut packed_weights =
            vec![[0; crate::TERRAIN_PALETTE_SIZE]; CHUNK_VERTICES * CHUNK_VERTICES];
        for (index, vertex) in weights.iter().enumerate() {
            for (layer_id, value) in vertex {
                if let Some(slot) = palette.iter().position(|id| id == layer_id) {
                    packed_weights[index][slot] = *value as u8;
                }
            }
        }

        let mut chunk = TerrainChunk::new(coord, default_layer)?;
        chunk.base = base;
        chunk.heights = encoded_heights;
        chunk.palette = palette;
        chunk.weights = packed_weights;
        self.desc.validate_chunk(&chunk)?;
        self.chunks.insert(coord, chunk);
        self.desc.chunks.push(coord);
        self.desc.chunks.sort_unstable();
        Ok(())
    }

    pub fn remove_chunk(&mut self, coord: ChunkCoord) -> Result<(), TerrainError> {
        if self.chunks.remove(&coord).is_none() {
            return Err(TerrainError::ChunkMissing(coord));
        }
        self.desc.chunks.retain(|candidate| *candidate != coord);
        Ok(())
    }

    /// Reinserts a removed chunk without regenerating its saved heights, weights, or foliage.
    pub fn insert_chunk(&mut self, chunk: TerrainChunk) -> Result<(), TerrainError> {
        let coord = chunk.coord();
        if self.chunks.contains_key(&coord) {
            return Err(TerrainError::ChunkExists(coord));
        }
        self.desc.validate_chunk(&chunk)?;

        let mut desc = self.desc.clone();
        desc.chunks.push(coord);
        desc.chunks.sort_unstable();
        desc.validate()?;
        let mut seam_chunks = BTreeMap::from([(coord, chunk.clone())]);
        for (dx, dz) in [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ] {
            let (Some(x), Some(z)) = (coord.x.checked_add(dx), coord.z.checked_add(dz)) else {
                continue;
            };
            let neighbor = ChunkCoord::new(x, z);
            if let Some(existing) = self.chunks.get(&neighbor) {
                seam_chunks.insert(neighbor, existing.clone());
            }
        }
        validate_seams(&desc, &seam_chunks)?;

        self.desc = desc;
        self.chunks.insert(coord, chunk);
        Ok(())
    }

    pub fn height_at(&self, world_x: f64, world_z: f64) -> Option<f64> {
        let (grid_x, fx) = grid_coordinate(world_x, self.desc.cell_size)?;
        let (grid_z, fz) = grid_coordinate(world_z, self.desc.cell_size)?;
        if fx == 0.0 && fz == 0.0 {
            return self
                .height_q_at(grid_x, grid_z)
                .map(|height| height as f64 * self.desc.height_step);
        }
        for (cell_x, local_x) in adjacent_cells(grid_x, fx).into_iter().flatten() {
            for (cell_z, local_z) in adjacent_cells(grid_z, fz).into_iter().flatten() {
                if let Some(heights) = self.cell_heights(cell_x, cell_z) {
                    let height = triangle_height(heights, local_x, local_z);
                    return Some(height * self.desc.height_step);
                }
            }
        }
        None
    }

    pub fn normal_at(&self, world_x: f64, world_z: f64) -> Option<DVec3> {
        let (grid_x, fx) = grid_coordinate(world_x, self.desc.cell_size)?;
        let (grid_z, fz) = grid_coordinate(world_z, self.desc.cell_size)?;
        for (cell_x, local_x) in adjacent_cells(grid_x, fx).into_iter().flatten() {
            for (cell_z, local_z) in adjacent_cells(grid_z, fz).into_iter().flatten() {
                let Some(heights) = self.cell_heights(cell_x, cell_z) else {
                    continue;
                };
                let x = cell_x as f64 * self.desc.cell_size;
                let z = cell_z as f64 * self.desc.cell_size;
                let step = self.desc.height_step;
                let size = self.desc.cell_size;
                let p00 = DVec3::new(x, heights[0] as f64 * step, z);
                let p10 = DVec3::new(x + size, heights[1] as f64 * step, z);
                let p01 = DVec3::new(x, heights[2] as f64 * step, z + size);
                let p11 = DVec3::new(x + size, heights[3] as f64 * step, z + size);
                let normal = if local_x >= local_z {
                    (p11 - p00).cross(p10 - p00).normalize()
                } else {
                    (p01 - p00).cross(p11 - p00).normalize()
                };
                return Some(normal);
            }
        }
        None
    }

    /// Casts a ray through terrain cells in local terrain coordinates.
    pub fn raycast(&self, origin: DVec3, direction: DVec3, max_t: f64) -> Option<(f64, DVec3)> {
        if self.chunks.is_empty()
            || !origin.is_finite()
            || !direction.is_finite()
            || direction.length_squared() == 0.0
            || !max_t.is_finite()
            || max_t < 0.0
        {
            return None;
        }

        let chunk_size = CHUNK_CELLS as f64 * self.desc.cell_size;
        let origin_xz = DVec2::new(origin.x, origin.z);
        let direction_xz = DVec2::new(direction.x, direction.z);
        let mut intervals = self
            .chunks
            .keys()
            .filter_map(|coord| {
                ray_xz_interval(
                    origin_xz,
                    direction_xz,
                    DVec2::new(
                        f64::from(coord.x) * chunk_size,
                        f64::from(coord.z) * chunk_size,
                    ),
                    DVec2::new(
                        (f64::from(coord.x) + 1.0) * chunk_size,
                        (f64::from(coord.z) + 1.0) * chunk_size,
                    ),
                    max_t,
                )
            })
            .collect::<Vec<_>>();
        intervals.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
        let surface = RaySurface {
            desc: &self.desc,
            heights: |x, z| self.cell_heights(x, z),
        };
        for (start_t, end_t) in intervals {
            if let Some(hit) =
                surface.raycast_chunk_interval(origin, direction, max_t, start_t, end_t)
            {
                return Some(hit);
            }
        }
        None
    }

    fn vertex_chunk_candidates(
        &self,
        global_x: i64,
        global_z: i64,
    ) -> [Option<(ChunkCoord, usize, usize)>; 4] {
        let xs = axis_vertex_locations(global_x);
        let zs = axis_vertex_locations(global_z);
        let mut result = [None; 4];
        let mut index = 0;
        for x in xs.into_iter().flatten() {
            for z in zs.into_iter().flatten() {
                let coord = ChunkCoord::new(x.0, z.0);
                if self.chunks.contains_key(&coord) {
                    result[index] = Some((coord, x.1, z.1));
                    index += 1;
                }
            }
        }
        result
    }

    fn vertex_targets(&self, global_x: i64, global_z: i64) -> Vec<(ChunkCoord, usize, usize)> {
        self.vertex_chunk_candidates(global_x, global_z)
            .into_iter()
            .flatten()
            .collect()
    }

    fn cell_heights(&self, cell_x: i64, cell_z: i64) -> Option<[i64; 4]> {
        let (chunk_x, local_x) = crate::global_cell_location(cell_x)?;
        let (chunk_z, local_z) = crate::global_cell_location(cell_z)?;
        let chunk = self.chunks.get(&ChunkCoord::new(chunk_x, chunk_z))?;
        let x = usize::from(local_x);
        let z = usize::from(local_z);
        Some([
            chunk.height_q(x, z)?,
            chunk.height_q(x + 1, z)?,
            chunk.height_q(x, z + 1)?,
            chunk.height_q(x + 1, z + 1)?,
        ])
    }
}

pub fn quantize_height(meters: f64, height_step: f64) -> Result<i64, TerrainError> {
    if !meters.is_finite() || !height_step.is_finite() || height_step <= 0.0 {
        return Err(TerrainError::HeightOutOfRange);
    }
    let quanta = (meters / height_step).round();
    if !quanta.is_finite() || quanta < f64::from(i32::MIN) || quanta > f64::from(i32::MAX) {
        return Err(TerrainError::HeightOutOfRange);
    }
    Ok(quanta as i64)
}

impl TerrainDesc {
    /// Checks chunk storage and every layer and foliage id the chunk references.
    pub fn validate_chunk(&self, chunk: &TerrainChunk) -> Result<(), TerrainError> {
        validate_storage(chunk)?;
        for id in chunk.palette() {
            if *id != u8::MAX && self.layer(*id).is_none() {
                return Err(TerrainError::UnknownLayerId(*id));
            }
        }
        for cell in &chunk.foliage {
            if cell.type_id != u8::MAX && self.foliage_type(cell.type_id).is_none() {
                return Err(TerrainError::UnknownFoliageTypeId(cell.type_id));
            }
        }
        Ok(())
    }

    /// Checks heights and layer weights on every edge and corner shared by the given chunks.
    pub fn validate_seams(
        &self,
        chunks: &BTreeMap<ChunkCoord, &TerrainChunk>,
    ) -> Result<(), TerrainError> {
        validate_seam_refs(self, chunks)
    }
}

fn validate_seams(
    desc: &TerrainDesc,
    chunks: &BTreeMap<ChunkCoord, TerrainChunk>,
) -> Result<(), TerrainError> {
    validate_seam_refs(
        desc,
        &chunks
            .iter()
            .map(|(coord, chunk)| (*coord, chunk))
            .collect(),
    )
}

fn validate_seam_refs(
    desc: &TerrainDesc,
    chunks: &BTreeMap<ChunkCoord, &TerrainChunk>,
) -> Result<(), TerrainError> {
    for (coord, chunk) in chunks {
        if let Some(x) = coord.x.checked_add(1) {
            let east = ChunkCoord::new(x, coord.z);
            if let Some(other) = chunks.get(&east) {
                for z in 0..=CHUNK_CELLS {
                    if !same_vertex(desc, chunk, CHUNK_CELLS, z, other, 0, z) {
                        return Err(TerrainError::SeamMismatch { a: *coord, b: east });
                    }
                }
            }
            if let Some(z) = coord.z.checked_add(1) {
                let north_east = ChunkCoord::new(x, z);
                if let Some(other) = chunks.get(&north_east)
                    && !same_vertex(desc, chunk, CHUNK_CELLS, CHUNK_CELLS, other, 0, 0)
                {
                    return Err(TerrainError::SeamMismatch {
                        a: *coord,
                        b: north_east,
                    });
                }
            }
            if let Some(z) = coord.z.checked_sub(1) {
                let south_east = ChunkCoord::new(x, z);
                if let Some(other) = chunks.get(&south_east)
                    && !same_vertex(desc, chunk, CHUNK_CELLS, 0, other, 0, CHUNK_CELLS)
                {
                    return Err(TerrainError::SeamMismatch {
                        a: *coord,
                        b: south_east,
                    });
                }
            }
        }
        if let Some(z) = coord.z.checked_add(1) {
            let north = ChunkCoord::new(coord.x, z);
            if let Some(other) = chunks.get(&north) {
                for x in 0..=CHUNK_CELLS {
                    if !same_vertex(desc, chunk, x, CHUNK_CELLS, other, x, 0) {
                        return Err(TerrainError::SeamMismatch {
                            a: *coord,
                            b: north,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

fn same_vertex(
    desc: &TerrainDesc,
    a: &TerrainChunk,
    ax: usize,
    az: usize,
    b: &TerrainChunk,
    bx: usize,
    bz: usize,
) -> bool {
    if a.height_q(ax, az) != b.height_q(bx, bz) {
        return false;
    }
    desc.layers
        .iter()
        .all(|layer| a.layer_weight(ax, az, layer.id) == b.layer_weight(bx, bz, layer.id))
}

fn layer_weights(chunk: &TerrainChunk, x: usize, z: usize) -> Vec<LayerWeight> {
    let index = z * CHUNK_VERTICES + x;
    let mut weights = chunk
        .palette
        .iter()
        .zip(&chunk.weights[index])
        .filter_map(|(layer_id, weight)| {
            (*layer_id != u8::MAX && *weight != 0).then_some(LayerWeight {
                layer_id: *layer_id,
                weight: *weight,
            })
        })
        .collect::<Vec<_>>();
    weights.sort_by_key(|weight| weight.layer_id);
    weights
}

fn remove_layer_from_chunk(
    chunk: &TerrainChunk,
    removed_layer: u8,
    fallback_layer: u8,
) -> Result<TerrainChunk, TerrainError> {
    let mut updates = BTreeMap::new();
    for (index, weights) in chunk.weights.iter().enumerate() {
        let mut vertex = BTreeMap::new();
        for (slot, layer_id) in chunk.palette.iter().enumerate() {
            if *layer_id != u8::MAX && weights[slot] != 0 {
                vertex.insert(*layer_id, weights[slot]);
            }
        }
        let removed_weight = vertex.remove(&removed_layer).unwrap_or(0);
        if removed_weight != 0 {
            let total = vertex
                .values()
                .map(|weight| u16::from(*weight))
                .sum::<u16>();
            if total == 0 {
                vertex.insert(fallback_layer, u8::MAX);
            } else {
                let mut allocations = vertex
                    .iter()
                    .map(|(layer_id, weight)| {
                        let product = u16::from(u8::MAX) * u16::from(*weight);
                        (*layer_id, product / total, product % total)
                    })
                    .collect::<Vec<_>>();
                let assigned = allocations.iter().map(|(_, value, _)| *value).sum::<u16>();
                allocations.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
                for (_, value, _) in allocations
                    .iter_mut()
                    .take((u16::from(u8::MAX) - assigned) as usize)
                {
                    *value += 1;
                }
                vertex = allocations
                    .into_iter()
                    .filter_map(|(layer_id, weight, _)| {
                        (weight != 0).then_some((layer_id, weight as u8))
                    })
                    .collect();
            }
        }
        if vertex.is_empty() {
            vertex.insert(fallback_layer, u8::MAX);
        }
        updates.insert(index, vertex);
    }
    chunk.updated_layer_values(&updates)
}

fn axis_vertex_locations(index: i64) -> [Option<(i32, usize)>; 2] {
    let chunk = index.div_euclid(CHUNK_CELLS as i64);
    let local = index.rem_euclid(CHUNK_CELLS as i64) as usize;
    let canonical = i32::try_from(chunk).ok().map(|coord| (coord, local));
    let previous = (local == 0)
        .then(|| {
            i32::try_from(chunk - 1)
                .ok()
                .map(|coord| (coord, CHUNK_CELLS))
        })
        .flatten();
    [canonical, previous]
}

fn point_rect(x: i64, z: i64) -> Result<GridRect, TerrainError> {
    Ok(GridRect::new(
        x,
        z,
        x.checked_add(1).ok_or(TerrainError::InvalidRegion)?,
        z.checked_add(1).ok_or(TerrainError::InvalidRegion)?,
    ))
}

fn surface_coordinate(world: f64, origin: f64, cell_size: f64) -> Option<(i64, f64)> {
    let grid = (world - origin) / cell_size;
    let nearest = grid.round();
    let edge = origin + nearest * cell_size;
    // Inverting the translation and scale can round a seam or its neighbors
    // onto the wrong side. Only the reconstructed world coordinate is a seam.
    split_grid_coordinate(if world == edge {
        nearest
    } else if world < edge {
        grid.min(nearest.next_down())
    } else {
        grid.max(nearest.next_up())
    })
}

fn grid_coordinate(world: f64, cell_size: f64) -> Option<(i64, f64)> {
    split_grid_coordinate(world / cell_size)
}

fn split_grid_coordinate(grid: f64) -> Option<(i64, f64)> {
    if !grid.is_finite() || grid < i64::MIN as f64 || grid >= i64::MAX as f64 {
        return None;
    }
    let lower = grid.floor();
    Some((lower as i64, grid - lower))
}

fn next_cell_t(grid_origin: f64, grid_direction: f64, cell: i64, step: i64) -> f64 {
    if step == 0 {
        return f64::INFINITY;
    }
    let boundary = if step > 0 {
        cell as f64 + 1.0
    } else {
        cell as f64
    };
    ((boundary - grid_origin) / grid_direction).max(0.0)
}

impl TerrainChunk {
    /// Exact raycast against one declared chunk of a validated terrain. Both
    /// sides of a shared edge are closed, including when the ray is vertical.
    pub fn raycast(
        &self,
        desc: &TerrainDesc,
        origin: DVec3,
        direction: DVec3,
        max_t: f64,
    ) -> Option<(f64, DVec3)> {
        if !origin.is_finite()
            || !direction.is_finite()
            || direction.length_squared() == 0.
            || !max_t.is_finite()
            || max_t < 0.
            || !desc.cell_size.is_finite()
            || desc.cell_size <= 0.
        {
            return None;
        }
        let c = self.coord();
        let side = CHUNK_CELLS as f64 * desc.cell_size;
        let (start, end) = ray_xz_interval(
            DVec2::new(origin.x, origin.z),
            DVec2::new(direction.x, direction.z),
            DVec2::new(f64::from(c.x), f64::from(c.z)) * side,
            DVec2::new(f64::from(c.x) + 1., f64::from(c.z) + 1.) * side,
            max_t,
        )?;
        let surface = RaySurface {
            desc,
            heights: |x, z| {
                let (cx, u) = crate::global_cell_location(x)?;
                let (cz, v) = crate::global_cell_location(z)?;
                if (cx, cz) != (c.x, c.z) {
                    return None;
                }
                let (u, v) = (usize::from(u), usize::from(v));
                Some([
                    self.height_q(u, v)?,
                    self.height_q(u + 1, v)?,
                    self.height_q(u, v + 1)?,
                    self.height_q(u + 1, v + 1)?,
                ])
            },
        };
        surface.raycast_chunk_interval(origin, direction, max_t, start, end)
    }
}

struct RaySurface<'a, F> {
    desc: &'a TerrainDesc,
    heights: F,
}
impl<F: Fn(i64, i64) -> Option<[i64; 4]>> RaySurface<'_, F> {
    fn raycast_chunk_interval(
        &self,
        origin: DVec3,
        direction: DVec3,
        max_t: f64,
        start_t: f64,
        end_t: f64,
    ) -> Option<(f64, DVec3)> {
        let cell_size = self.desc.cell_size;
        let ray_start = origin + direction * start_t;
        let grid_x = ray_start.x / cell_size;
        let grid_z = ray_start.z / cell_size;
        let (base_x, fraction_x) = grid_coordinate(ray_start.x, cell_size)?;
        let (base_z, fraction_z) = grid_coordinate(ray_start.z, cell_size)?;
        let initial_x = adjacent_cells(base_x, fraction_x)
            .into_iter()
            .flatten()
            .map(|(cell, _)| cell)
            .collect::<Vec<_>>();
        let initial_z = adjacent_cells(base_z, fraction_z)
            .into_iter()
            .flatten()
            .map(|(cell, _)| cell)
            .collect::<Vec<_>>();
        let direction_x = direction.x / cell_size;
        let direction_z = direction.z / cell_size;
        if direction_x == 0.0 && direction_z == 0.0 {
            return self.raycast_cells(
                origin,
                direction,
                max_t,
                initial_x
                    .iter()
                    .flat_map(|x| initial_z.iter().map(move |z| (*x, *z))),
                start_t,
                end_t,
            );
        }
        if let Some(hit) = self.raycast_cells(
            origin,
            direction,
            max_t,
            initial_x
                .iter()
                .flat_map(|x| initial_z.iter().map(move |z| (*x, *z))),
            start_t,
            start_t,
        ) {
            return Some(hit);
        }

        let step_x = if direction_x > 0.0 {
            1_i64
        } else if direction_x < 0.0 {
            -1_i64
        } else {
            0_i64
        };
        let step_z = if direction_z > 0.0 {
            1_i64
        } else if direction_z < 0.0 {
            -1_i64
        } else {
            0_i64
        };
        let mut cell_x = base_x;
        let mut cell_z = base_z;
        if fraction_x == 0.0 && step_x < 0 {
            cell_x = cell_x.checked_sub(1)?;
        }
        if fraction_z == 0.0 && step_z < 0 {
            cell_z = cell_z.checked_sub(1)?;
        }

        let mut current_t = start_t;
        loop {
            let next_x = start_t + next_cell_t(grid_x, direction_x, cell_x, step_x);
            let next_z = start_t + next_cell_t(grid_z, direction_z, cell_z, step_z);
            let next_t = next_x.min(next_z).min(end_t);
            let x_cells = if step_x == 0 && fraction_x == 0.0 {
                [cell_x.checked_sub(1), Some(cell_x)]
            } else {
                [Some(cell_x), None]
            };
            let z_cells = if step_z == 0 && fraction_z == 0.0 {
                [cell_z.checked_sub(1), Some(cell_z)]
            } else {
                [Some(cell_z), None]
            };
            if let Some(hit) = self.raycast_cells(
                origin,
                direction,
                max_t,
                x_cells
                    .into_iter()
                    .flatten()
                    .flat_map(|x| z_cells.into_iter().flatten().map(move |z| (x, z))),
                current_t,
                next_t,
            ) {
                return Some(hit);
            }

            if next_t >= end_t {
                return None;
            }
            let crosses_x = next_x <= next_z;
            let crosses_z = next_z <= next_x;
            if crosses_x && crosses_z {
                let side_cells = [
                    cell_x.checked_add(step_x).map(|x| (x, cell_z)),
                    cell_z.checked_add(step_z).map(|z| (cell_x, z)),
                ];
                if let Some(hit) = self.raycast_cells(
                    origin,
                    direction,
                    max_t,
                    side_cells.into_iter().flatten(),
                    current_t,
                    next_t,
                ) {
                    return Some(hit);
                }
            }
            if crosses_x {
                cell_x = cell_x.checked_add(step_x)?;
            }
            if crosses_z {
                cell_z = cell_z.checked_add(step_z)?;
            }
            current_t = next_t;
        }
    }

    fn raycast_cells(
        &self,
        origin: DVec3,
        direction: DVec3,
        max_t: f64,
        cells: impl IntoIterator<Item = (i64, i64)>,
        min_t: f64,
        max_cell_t: f64,
    ) -> Option<(f64, DVec3)> {
        let mut closest = None;
        for (cell_x, cell_z) in cells {
            let Some(heights) = (self.heights)(cell_x, cell_z) else {
                continue;
            };
            let x = cell_x as f64 * self.desc.cell_size;
            let z = cell_z as f64 * self.desc.cell_size;
            let step = self.desc.height_step;
            let size = self.desc.cell_size;
            let p00 = DVec3::new(x, heights[0] as f64 * step, z);
            let p10 = DVec3::new(x + size, heights[1] as f64 * step, z);
            let p01 = DVec3::new(x, heights[2] as f64 * step, z + size);
            let p11 = DVec3::new(x + size, heights[3] as f64 * step, z + size);
            for (a, b, c) in [(p00, p11, p10), (p00, p01, p11)] {
                let Some(t) = ray_triangle_intersection(origin, direction, a, b, c) else {
                    continue;
                };
                let tolerance = 1e-10 * t.abs().max(1.0);
                if t < min_t - tolerance || t > max_cell_t + tolerance || t > max_t {
                    continue;
                }
                if closest.is_none_or(|(closest_t, _)| t < closest_t) {
                    closest = Some((t, origin + direction * t));
                }
            }
        }
        closest
    }
}

fn ray_xz_interval(
    origin: DVec2,
    direction: DVec2,
    min: DVec2,
    max: DVec2,
    max_t: f64,
) -> Option<(f64, f64)> {
    let mut start_t: f64 = 0.0;
    let mut end_t = max_t;
    for (origin, direction, min, max) in [
        (origin.x, direction.x, min.x, max.x),
        (origin.y, direction.y, min.y, max.y),
    ] {
        if direction == 0.0 {
            if origin < min || origin > max {
                return None;
            }
            continue;
        }

        let near_t = (min - origin) / direction;
        let far_t = (max - origin) / direction;
        start_t = start_t.max(near_t.min(far_t));
        end_t = end_t.min(near_t.max(far_t));
        if start_t > end_t {
            return None;
        }
    }
    Some((start_t, end_t))
}

fn ray_triangle_intersection(
    origin: DVec3,
    direction: DVec3,
    a: DVec3,
    b: DVec3,
    c: DVec3,
) -> Option<f64> {
    let edge_ab = b - a;
    let edge_ac = c - a;
    let p = direction.cross(edge_ac);
    let determinant = edge_ab.dot(p);
    let parallel_tolerance =
        f64::EPSILON * edge_ab.length() * edge_ac.length() * direction.length();
    if !determinant.is_finite() || determinant.abs() <= parallel_tolerance {
        return None;
    }

    let inverse = determinant.recip();
    let from_a = origin - a;
    let u = from_a.dot(p) * inverse;
    let barycentric_tolerance = 1e-10;
    if !u.is_finite() || u < -barycentric_tolerance || u > 1.0 + barycentric_tolerance {
        return None;
    }
    let q = from_a.cross(edge_ab);
    let v = direction.dot(q) * inverse;
    if !v.is_finite() || v < -barycentric_tolerance || u + v > 1.0 + barycentric_tolerance {
        return None;
    }
    let t = edge_ac.dot(q) * inverse;
    (t.is_finite() && t >= -barycentric_tolerance).then_some(t.max(0.0))
}

fn adjacent_cells(lower: i64, fraction: f64) -> [Option<(i64, f64)>; 2] {
    if fraction == 0.0 {
        [
            lower.checked_sub(1).map(|cell| (cell, 1.0)),
            Some((lower, 0.0)),
        ]
    } else {
        [Some((lower, fraction)), None]
    }
}

fn triangle_height(heights: [i64; 4], fx: f64, fz: f64) -> f64 {
    let [h00, h10, h01, h11] = heights.map(|height| height as f64);
    if fx >= fz {
        h00 * (1.0 - fx) + h11 * fz + h10 * (fx - fz)
    } else {
        h00 * (1.0 - fz) + h01 * (fz - fx) + h11 * fx
    }
}

fn copy_boundary_vertex(
    heights: &mut [f64],
    weights: &mut [BTreeMap<u8, f64>],
    source_vertices: &mut [bool],
    destination: (usize, usize),
    source: &TerrainChunk,
    source_location: (usize, usize),
) -> Result<(), TerrainError> {
    let (dest_x, dest_z) = destination;
    let (source_x, source_z) = source_location;
    let height = source
        .height_q(source_x, source_z)
        .ok_or(TerrainError::InvalidRegion)?;
    let source_index = vertex_offset(source_x, source_z);
    let dest_index = vertex_offset(dest_x, dest_z);
    heights[dest_index] = height as f64;
    source_vertices[dest_index] = true;
    let mut vertex_weights = BTreeMap::new();
    for (slot, layer_id) in source.palette.iter().enumerate() {
        let value = source.weights[source_index][slot];
        if *layer_id != u8::MAX && value != 0 {
            vertex_weights.insert(*layer_id, f64::from(value));
        }
    }
    weights[dest_index] = vertex_weights;
    Ok(())
}

fn fill_missing_corners(
    heights: &mut [f64],
    weights: &mut [BTreeMap<u8, f64>],
    source_vertices: &[bool],
) {
    const CORNERS: [(usize, usize); 4] = [
        (0, 0),
        (CHUNK_CELLS, 0),
        (0, CHUNK_CELLS),
        (CHUNK_CELLS, CHUNK_CELLS),
    ];
    const PERIMETER_LEN: usize = CHUNK_CELLS * 4;

    let known_corners = CORNERS
        .iter()
        .copied()
        .filter(|(x, z)| source_vertices[vertex_offset(*x, *z)])
        .collect::<Vec<_>>();
    let known_perimeter = (0..CHUNK_VERTICES)
        .flat_map(|z| (0..CHUNK_VERTICES).map(move |x| (x, z)))
        .filter(|(x, z)| {
            (*x == 0 || *x == CHUNK_CELLS || *z == 0 || *z == CHUNK_CELLS)
                && source_vertices[vertex_offset(*x, *z)]
        })
        .collect::<Vec<_>>();

    for (dest_x, dest_z) in CORNERS {
        let dest_index = vertex_offset(dest_x, dest_z);
        if source_vertices[dest_index] {
            continue;
        }
        let candidates = if known_corners.is_empty() {
            &known_perimeter
        } else {
            &known_corners
        };
        let Some((source_x, source_z)) = candidates.iter().copied().min_by_key(|(x, z)| {
            let source_perimeter = perimeter_index(*x, *z);
            let dest_perimeter = perimeter_index(dest_x, dest_z);
            let distance = source_perimeter.abs_diff(dest_perimeter);
            (distance.min(PERIMETER_LEN - distance), source_perimeter)
        }) else {
            continue;
        };
        let source_index = vertex_offset(source_x, source_z);
        heights[dest_index] = heights[source_index];
        weights[dest_index] = weights[source_index].clone();
    }
}

fn perimeter_index(x: usize, z: usize) -> usize {
    if z == 0 {
        x
    } else if x == CHUNK_CELLS {
        CHUNK_CELLS + z
    } else if z == CHUNK_CELLS {
        CHUNK_CELLS * 2 + (CHUNK_CELLS - x)
    } else {
        CHUNK_CELLS * 3 + (CHUNK_CELLS - z)
    }
}

fn nearest_corner_weights(
    start: &BTreeMap<u8, f64>,
    end: &BTreeMap<u8, f64>,
    amount: f64,
) -> BTreeMap<u8, f64> {
    if amount <= 0.5 {
        start.clone()
    } else {
        end.clone()
    }
}

fn default_weight_map(layer_id: u8) -> BTreeMap<u8, f64> {
    BTreeMap::from([(layer_id, 255.0)])
}

fn lerp(start: f64, end: f64, amount: f64) -> f64 {
    start * (1.0 - amount) + end * amount
}

fn normalized_weight_map(values: &BTreeMap<u8, f64>, default_layer: u8) -> BTreeMap<u8, f64> {
    let positive = values
        .iter()
        .filter_map(|(layer_id, value)| (*value > 0.0).then_some((*layer_id, *value)))
        .collect::<Vec<_>>();
    let total = positive.iter().map(|(_, value)| value).sum::<f64>();
    if total <= f64::EPSILON || !total.is_finite() {
        return default_weight_map(default_layer);
    }

    let mut portions = positive
        .into_iter()
        .map(|(layer_id, value)| {
            let exact = value * 255.0 / total;
            let base = exact.floor() as u16;
            (layer_id, base, exact - f64::from(base))
        })
        .collect::<Vec<_>>();
    let assigned = portions.iter().map(|(_, base, _)| *base).sum::<u16>();
    portions.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    for portion in portions.iter_mut().take((255 - assigned) as usize) {
        portion.1 += 1;
    }
    portions
        .into_iter()
        .filter_map(|(layer_id, weight, _)| (weight != 0).then_some((layer_id, f64::from(weight))))
        .collect()
}

#[cfg(test)]
mod optimization_tests {
    use super::*;
    #[test]
    fn layer_writes_and_reads_match_reference_with_fixed_seed() {
        let mut desc = TerrainDesc::new(
            (0..10)
                .map(|id| crate::TerrainLayer::new(id, format!("layer{id}"), "ground.png"))
                .collect(),
        );
        desc.chunks = vec![
            ChunkCoord::new(-1, -1),
            ChunkCoord::new(0, -1),
            ChunkCoord::new(-1, 0),
            ChunkCoord::new(0, 0),
        ];
        let mut actual = Terrain::new(desc).unwrap();
        let mut expected = actual.clone();
        let mut seed = 953_u64;
        for iteration in 0..60 {
            let mut next = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 32) as i64
            };
            let x = next() % 24 - 12;
            let z = next() % 24 - 12;
            let rect = GridRect::new(x, z, x + 25, z + 25);
            let layer = (iteration % 10) as u8;
            let values = (0..625).map(|_| next() as u8).collect::<Vec<_>>();
            assert_eq!(
                actual.write_layer_weights(rect, layer, &values),
                expected.write_layer_weights_reference(rect, layer, &values)
            );
            for (coord, chunk) in actual.chunks() {
                assert_eq!(
                    chunk.encode().unwrap(),
                    expected.chunk(*coord).unwrap().encode().unwrap()
                );
            }
            assert_eq!(
                actual.read_layer_weight(rect, layer).unwrap(),
                expected
                    .read_layer_weights(rect)
                    .unwrap()
                    .iter()
                    .map(|v| v
                        .as_ref()
                        .and_then(|v| v.iter().find(|v| v.layer_id == layer))
                        .map_or(0, |v| v.weight))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn height_writes_match_reference_with_fixed_seed() {
        let mut desc = TerrainDesc::new(vec![crate::TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = vec![
            ChunkCoord::new(-1, -1),
            ChunkCoord::new(0, -1),
            ChunkCoord::new(-1, 0),
            ChunkCoord::new(0, 0),
        ];
        let mut actual = Terrain::new(desc).unwrap();
        let mut expected = actual.clone();
        let mut seed = 1729_u64;
        for iteration in 0..40 {
            let mut next = || {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 32) as i64
            };
            let x = next() % 500 - 250;
            let z = next() % 500 - 250;
            let width = next() % 30 + 1;
            let height = next() % 30 + 1;
            let rect = GridRect::new(x, z, x + width, z + height);
            let values = (0..width * height)
                .map(|_| {
                    if iteration % 7 == 0 {
                        next()
                    } else {
                        next() % 5000 - 2500
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actual.write_heights_q(rect, &values),
                expected.write_heights_q_reference(rect, &values)
            );
            for (coord, chunk) in actual.chunks() {
                assert_eq!(
                    chunk.encode().unwrap(),
                    expected.chunk(*coord).unwrap().encode().unwrap()
                );
            }
        }
    }
}
