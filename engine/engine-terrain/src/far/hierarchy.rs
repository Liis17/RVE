//! Immutable, memory-only hierarchy. Pin one validated index digest per region.
//! Page reads and parent construction stay local even for disconnected coverage.
use super::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct FarTileKey {
    pub level: u8,
    pub x: i32,
    pub z: i32,
}

impl FarTileKey {
    pub fn of(c: ChunkCoord, level: u8) -> Result<Self, TerrainError> {
        if level > 4 || c.x.unsigned_abs().max(c.z.unsigned_abs()) > 32767 {
            return Err(invalid("far hierarchy coordinate outside rendering limits"));
        }
        Ok(Self {
            level,
            x: c.x.div_euclid(1 << level),
            z: c.z.div_euclid(1 << level),
        })
    }
}

/// Each generation pins coverage, the full source hashes, compressed L0 (including
/// the neighbour-derived normals) and the canonical layer averages together.
pub struct FarHierarchy<'a> {
    coverage: TerrainCoverage<'a>,
    regions: BTreeMap<FarRegionCoord, [u8; 32]>,
    materials: Vec<[f32; 4]>,
    revision: Arc<()>,
}

/// Independently decoded L0 before neighbourhood validation.
pub struct FarPage {
    revision: Arc<()>,
    chunk: TerrainFarChunk,
}

pub struct FarTile {
    revision: Arc<()>,
    key: FarTileKey,
    rows: [u16; 16],
    range: [i32; 2],
    heights: Vec<i32>,
    normals: Vec<[i8; 2]>,
    rgba: Vec<[u8; 4]>,
    leaf: Option<TerrainFarChunk>,
}

impl FarTile {
    pub fn key(&self) -> FarTileKey {
        self.key
    }
    /// Bit x of row z is the exact occupancy at local chunk (x,z).
    pub fn rows(&self) -> [u16; 16] {
        self.rows
    }
    pub fn height_range_q(&self) -> [i32; 2] {
        self.range
    }
    pub fn heights(&self) -> &[i32] {
        &self.heights
    }
    pub fn normals(&self) -> &[[i8; 2]] {
        &self.normals
    }
    /// sRGB colour with linear roughness in alpha.
    pub fn rgba(&self) -> &[[u8; 4]] {
        &self.rgba
    }
    pub fn leaf(&self) -> Option<&TerrainFarChunk> {
        self.leaf.as_ref()
    }
    pub fn revision(&self) -> &Arc<()> {
        &self.revision
    }

    fn live_vertex(&self, x: usize, z: usize) -> bool {
        let step = 64 >> self.key.level;
        [z.saturating_sub(1) / step, z / step]
            .into_iter()
            .any(|row| {
                self.rows.get(row).is_some_and(|mask| {
                    [x.saturating_sub(1) / step, x / step]
                        .into_iter()
                        .any(|col| col < 16 && mask & (1 << col) != 0)
                })
            })
    }
}

impl<'a> FarHierarchy<'a> {
    /// Supply the digests of one consistent snapshot. The indices themselves
    /// may be released and independently re-read after this call.
    pub fn new<'i>(
        coverage: &'a TerrainCoverage<'a>,
        indices: impl IntoIterator<Item = &'i FarRegionIndex>,
        means: &[[f32; 3]],
    ) -> Result<Self, TerrainError> {
        Self::open(coverage, indices.into_iter().map(Ok), means)
    }

    /// Consumes and releases one verified index at a time.
    pub fn open<I: std::borrow::Borrow<FarRegionIndex>>(
        coverage: &TerrainCoverage<'a>,
        indices: impl IntoIterator<Item = Result<I, TerrainError>>,
        means: &[[f32; 3]],
    ) -> Result<Self, TerrainError> {
        let mut result = Self::begin_snapshot(coverage, means)?;
        for index in indices {
            let owned = index?;
            if !result.pin_region(owned.borrow())? {
                return Err(TerrainError::InvalidRegion);
            }
        }
        if result.regions.len() != coverage.regions().count() {
            return Err(TerrainError::InvalidRegion);
        }
        Ok(result)
    }

    /// Begin a lazily populated snapshot. The caller owns one immutable set of
    /// sources. No page, halo or full chunk can be read before its index is pinned.
    /// Use open for a complete on-disk set (including runtime preflight).
    pub fn begin_snapshot(
        coverage: &TerrainCoverage<'a>,
        means: &[[f32; 3]],
    ) -> Result<Self, TerrainError> {
        if !coverage.renderable {
            return Err(invalid("far hierarchy coordinate outside rendering limits"));
        }
        let desc = coverage.description();
        if means.len() != desc.layers.len()
            || means.iter().flatten().any(|v| !(0.0..=1.0).contains(v))
        {
            return Err(invalid("invalid hierarchy material averages"));
        }
        let materials = means
            .iter()
            .zip(&desc.layers)
            .map(|(&[r, g, b], layer)| [r, g, b, layer.roughness])
            .collect();
        Ok(Self {
            coverage: coverage.clone(),
            regions: BTreeMap::new(),
            materials,
            revision: Arc::new(()),
        })
    }

    /// Bind a checked region exactly once per revision. Re-reading the same
    /// index is a no-op. Replacing it requires a fresh snapshot.
    pub fn pin_region(&mut self, index: &FarRegionIndex) -> Result<bool, TerrainError> {
        let region = FarRegionCoord::of(index.entries()[0].coord);
        let desc = self.description();
        if index.steps != [desc.cell_size, desc.height_step]
            || !index.entries().iter().map(|e| e.coord).eq(self
                .coverage
                .region_chunks(region)
                .iter()
                .copied())
            || index.layers.iter().filter(|v| **v).count() != desc.layers.len()
            || desc.layers.iter().any(|l| !index.layers[l.id as usize])
        {
            return Err(TerrainError::InvalidRegion);
        }
        if let Some(old) = self.regions.get(&region) {
            return if old == &index.digest {
                Ok(false)
            } else {
                Err(invalid("stale far region"))
            };
        }
        self.regions.insert(region, index.digest);
        Ok(true)
    }

    pub fn coverage(&self) -> &TerrainCoverage<'a> {
        &self.coverage
    }
    pub fn check_index(&self, index: &FarRegionIndex) -> Result<(), TerrainError> {
        let region = FarRegionCoord::of(index.entries()[0].coord);
        if self.regions.get(&region) != Some(&index.digest) {
            return Err(invalid("stale far region"));
        }
        Ok(())
    }
    pub fn description(&self) -> &TerrainDesc {
        self.coverage.description()
    }
    pub fn materials(&self) -> &[[f32; 4]] {
        &self.materials
    }
    pub fn revision(&self) -> &Arc<()> {
        &self.revision
    }
    pub fn contains(&self, c: ChunkCoord) -> bool {
        self.coverage.contains(c)
    }

    /// Check a full source (also used for each member of its 3x3 halo).
    pub fn validate_full(
        &self,
        index: &FarRegionIndex,
        chunk: &TerrainChunk,
    ) -> Result<(), TerrainError> {
        let c = chunk.coord();
        if self.regions.get(&FarRegionCoord::of(c)) != Some(&index.digest)
            || index
                .entry(c)
                .is_none_or(|e| e.content_hash != chunk.content_hash())
        {
            return Err(invalid("stale full source or halo"));
        }
        Ok(())
    }

    pub fn decode_page(
        &self,
        index: &FarRegionIndex,
        c: ChunkCoord,
        bytes: &[u8],
    ) -> Result<FarPage, TerrainError> {
        FarTileKey::of(c, 0)?;
        if self.regions.get(&FarRegionCoord::of(c)) != Some(&index.digest) {
            return Err(invalid("stale far region"));
        }
        Ok(FarPage {
            revision: self.revision.clone(),
            chunk: index.decode_chunk(c, bytes)?,
        })
    }

    /// Require all covered neighbours, including diagonals across region boundaries.
    pub fn leaf<'p>(
        &self,
        page: &FarPage,
        neighbor: impl Fn(ChunkCoord) -> Option<&'p FarPage>,
    ) -> Result<FarTile, TerrainError> {
        let leaf = &page.chunk;
        let c = leaf.coord();
        let key = FarTileKey::of(c, 0)?;
        if !Arc::ptr_eq(&self.revision, &page.revision) {
            return Err(invalid("foreign L0 revision"));
        }
        for n in neighborhood(c).filter(|&n| n != c && self.contains(n)) {
            let other = neighbor(n).ok_or(TerrainError::ChunkMissing(n))?;
            if other.chunk.coord() != n || !Arc::ptr_eq(&self.revision, &other.revision) {
                return Err(invalid("foreign neighbour"));
            }
            leaf.validate_seam(&other.chunk)?;
        }
        let mut slots = Vec::new();
        for (i, &id) in leaf.palette.iter().enumerate() {
            if id != u8::MAX {
                let layer = self
                    .description()
                    .layers
                    .iter()
                    .position(|l| l.id == id)
                    .ok_or(TerrainError::UnknownLayerId(id))?;
                slots.push((layer, i));
            }
        }
        slots.sort_unstable();
        let rgba = leaf
            .weights
            .iter()
            .map(|w| {
                let mut sum = [0.; 4];
                for &(layer, i) in &slots {
                    for (out, v) in sum.iter_mut().zip(self.materials[layer]) {
                        *out += v * (f32::from(w[i]) / 255.);
                    }
                }
                pack(sum)
            })
            .collect();
        let mut rows = [0; 16];
        rows[0] = 1;
        Ok(FarTile {
            revision: self.revision.clone(),
            key,
            rows,
            range: leaf.height_range_q(),
            heights: leaf
                .heights
                .iter()
                .map(|&h| leaf.base + i32::from(h))
                .collect(),
            normals: leaf.normals.clone(),
            rgba,
            leaf: Some(leaf.clone()),
        })
    }

    /// Quadrant order x + 2*z. None is permitted only for an empty quadrant.
    pub fn parent(
        &self,
        key: FarTileKey,
        children: [Option<&FarTile>; 4],
    ) -> Result<FarTile, TerrainError> {
        if !(1..=4).contains(&key.level) || [key.x, key.z].iter().any(|v| v.unsigned_abs() > 32767)
        {
            return Err(invalid("invalid parent key"));
        }
        let side = 1_i32 << key.level;
        let (x, z) = (key.x * side, key.z * side);
        let region = FarRegionCoord::of(ChunkCoord::new(x, z));
        let mut rows = [0u16; 16];
        let mut occupied = [false; 4];
        for c in self.coverage.region_chunks(region) {
            let (dx, dz) = (c.x - x, c.z - z);
            if (0..side).contains(&dx) && (0..side).contains(&dz) {
                rows[dz as usize] |= 1 << dx;
                occupied[((dx * 2 / side) + 2 * (dz * 2 / side)) as usize] = true;
            }
        }
        if !occupied.contains(&true) || children.map(|c| c.is_some()) != occupied {
            return Err(invalid("incomplete far parent"));
        }
        let mut out = FarTile {
            revision: self.revision.clone(),
            key,
            rows,
            range: [i32::MAX, i32::MIN],
            heights: vec![0; FAR_VERTEX_COUNT],
            normals: vec![[0; 2]; FAR_VERTEX_COUNT],
            rgba: vec![[0; 4]; FAR_VERTEX_COUNT],
            leaf: None,
        };
        let mut written = [false; FAR_VERTEX_COUNT];
        for (i, child) in children.into_iter().enumerate() {
            let Some(child) = child else { continue };
            let (qx, qz) = (i % 2, i / 2);
            let expected = FarTileKey {
                level: key.level - 1,
                x: key.x * 2 + qx as i32,
                z: key.z * 2 + qz as i32,
            };
            if child.key != expected || !Arc::ptr_eq(&self.revision, &child.revision) {
                return Err(invalid("wrong child or revision"));
            }
            out.range[0] = out.range[0].min(child.range[0]);
            out.range[1] = out.range[1].max(child.range[1]);
            for other in children[..i].iter().flatten() {
                validate_contact(other, child)?;
            }
            for j in 0..=32 {
                for k in 0..=32 {
                    if !child.live_vertex(k * 2, j * 2) {
                        continue;
                    }
                    let src = j * 2 * 65 + k * 2;
                    let dst = (qz * 32 + j) * 65 + qx * 32 + k;
                    if !written[dst] {
                        written[dst] = true;
                        out.heights[dst] = child.heights[src];
                        out.normals[dst] = child.normals[src];
                        out.rgba[dst] = child.rgba[src];
                    }
                }
            }
        }
        Ok(out)
    }
}

fn validate_contact(a: &FarTile, b: &FarTile) -> Result<(), TerrainError> {
    if let (Some(a), Some(b)) = (a.leaf(), b.leaf()) {
        return a.validate_seam(b);
    }
    for (ax, bx) in shared_axis(b.key.x - a.key.x, 64) {
        for (az, bz) in shared_axis(b.key.z - a.key.z, 64) {
            if !a.live_vertex(ax, az) || !b.live_vertex(bx, bz) {
                continue;
            }
            let (i, j) = (az * 65 + ax, bz * 65 + bx);
            if a.heights[i] != b.heights[j]
                || a.normals[i] != b.normals[j]
                || a.rgba[i] != b.rgba[j]
            {
                return Err(invalid("far child seam mismatch"));
            }
        }
    }
    Ok(())
}

fn pack([r, g, b, a]: [f32; 4]) -> [u8; 4] {
    let srgb = |v: f32| {
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    };
    [srgb(r), srgb(g), srgb(b), a].map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
}
