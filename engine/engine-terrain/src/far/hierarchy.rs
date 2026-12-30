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
            return Err(invalid(
                "terrain GPU requires local chunk coordinates in -32767..=32767 and levels L0..L4",
            ));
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
    sources: BTreeMap<ChunkCoord, PinnedSource>,
    materials: Vec<[f32; 4]>,
    revision: Arc<()>,
}

/// Independently decoded L0 before neighbourhood validation.
pub struct FarPage {
    revision: Arc<()>,
    chunk: TerrainFarChunk,
}

// The chunk buffers live only in the caller's bounded cache. A weak pointer
// avoids hashing and validating the exact same allocation for adjacent leaves.
struct PinnedSource {
    identity: TerrainFarSource,
    validated: std::sync::Weak<TerrainChunk>,
}

#[derive(PartialEq)]
struct LeafSources {
    steps: [f64; 2],
    halo: BTreeMap<ChunkCoord, TerrainFarSource>,
}

pub struct FarTile {
    sources: Option<Box<LeafSources>>,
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
            return Err(invalid(
                "terrain GPU requires local chunk coordinates in -32767..=32767 and levels L0..L4",
            ));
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
            sources: BTreeMap::new(),
            materials,
            revision: Arc::new(()),
        })
    }

    /// Bind a checked region exactly once per revision. Re-reading the same
    /// index is a no-op. Replacing it requires a fresh snapshot.
    pub fn pin_region(&mut self, index: &FarRegionIndex) -> Result<bool, TerrainError> {
        let region = FarRegionCoord::of(index.entries()[0].coord);
        let desc = self.description();
        if !self.sources.is_empty()
            || index.steps != [desc.cell_size, desc.height_step]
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
        self.leaf_tile(key, leaf, None)
    }

    /// Build one editor L0 directly from a pinned version, without opening
    /// neighbouring regions. Source identities are full content hashes from
    /// verified records. A cache hit must also prove absence at any new hole.
    pub fn source_leaf(
        &mut self,
        c: ChunkCoord,
        previous: Option<&FarTile>,
        mut identity: impl FnMut(ChunkCoord) -> Result<TerrainFarSource, TerrainError>,
        mut read: impl FnMut(ChunkCoord) -> Result<Arc<TerrainChunk>, TerrainError>,
    ) -> Result<FarTile, TerrainError> {
        let key = FarTileKey::of(c, 0)?;
        if !self.regions.is_empty() || !self.contains(c) {
            return Err(invalid("expected covered source in a source hierarchy"));
        }
        let mut inputs = LeafSources {
            steps: [self.description().cell_size, self.description().height_step],
            halo: BTreeMap::new(),
        };
        for n in neighborhood(c).filter(|&n| self.contains(n)) {
            let source = identity(n)?;
            if self
                .sources
                .get(&n)
                .is_some_and(|old| old.identity != source)
            {
                return Err(invalid("stale hierarchy source"));
            }
            inputs.halo.insert(n, source);
        }
        let cached = previous
            .filter(|p| p.key == key && p.sources.as_deref() == Some(&inputs))
            .and_then(FarTile::leaf);
        let mut checked = Vec::new();
        let derived;
        let leaf = if let Some(hit) = cached {
            hit
        } else {
            let mut local = BTreeMap::new();
            for (&n, source) in &inputs.halo {
                let chunk = read(n)?;
                let weak = Arc::downgrade(&chunk);
                if !self
                    .sources
                    .get(&n)
                    .is_some_and(|old| old.validated.ptr_eq(&weak))
                {
                    if chunk.coord() != n || chunk.content_hash() != source.content_hash {
                        return Err(invalid("wrong or changed source in L0 halo"));
                    }
                    self.description().validate_chunk(&chunk)?;
                    checked.push((n, weak));
                }
                local.insert(n, chunk);
            }
            self.description()
                .validate_seams(&local.iter().map(|(&n, t)| (n, t.as_ref())).collect())?;
            let mut far = far_interior(self.description(), &local[&c], inputs.halo[&c]);
            write_border_normals(self.description(), &mut far, |n, x, z| {
                local.get(&n)?.height_q(x, z)
            });
            derived = far;
            &derived
        };
        let tile = self.leaf_tile(key, leaf, Some(Box::new(inputs)))?;
        for (&n, &identity) in &tile.sources.as_ref().unwrap().halo {
            self.sources.entry(n).or_insert_with(|| PinnedSource {
                identity,
                validated: Default::default(),
            });
        }
        for (n, weak) in checked {
            self.sources.get_mut(&n).unwrap().validated = weak;
        }
        Ok(tile)
    }

    /// Copy a source-derived parent into this snapshot without loading full
    /// descendants. The caller can supply only already verified identities.
    /// An unknown identity or a changed input is a cache miss, never a pin.
    pub fn try_reuse_parent(
        &mut self,
        previous: &FarHierarchy<'_>,
        page: &FarTile,
        mut known: impl FnMut(ChunkCoord) -> Option<TerrainFarSource>,
    ) -> Result<Option<FarTile>, TerrainError> {
        if page.key.level == 0
            || !Arc::ptr_eq(page.revision(), previous.revision())
            || !self.regions.is_empty()
            || !previous.regions.is_empty()
        {
            return Err(invalid(
                "expected a parent of the previous source hierarchy",
            ));
        }
        let current = self.description();
        let old = previous.description();
        let same = std::ptr::eq(current, old);
        if self.materials != previous.materials
            || (!same
                && (current.cell_size != old.cell_size
                    || current.height_step != old.height_step
                    || current.layers != old.layers
                    || current.foliage_types != old.foliage_types))
        {
            return Ok(None);
        }
        let side = 1_i32 << page.key.level;
        let x = page.key.x * side;
        let z = page.key.z * side;
        // Expand the exact row masks by one chunk in both axes. The largest
        // footprint is 18×18. A hole outside this footprint cannot contribute
        // to any border normal, but a new island *inside* the page matters.
        let mut halo = [0u32; 18];
        for (i, &row) in page.rows[..side as usize].iter().enumerate() {
            let bits = u32::from(row);
            for mask in &mut halo[i..i + 3] {
                *mask |= bits | (bits << 1) | (bits << 2);
            }
        }
        if !same {
            for &c in self
                .coverage
                .region_chunks(FarRegionCoord::of(ChunkCoord::new(x, z)))
            {
                let (dx, dz) = (c.x - x, c.z - z);
                if (0..side).contains(&dx)
                    && (0..side).contains(&dz)
                    && page.rows[dz as usize] & (1 << dx) == 0
                {
                    return Ok(None);
                }
            }
        }
        let mut pins = Vec::new();
        for (i, mut mask) in halo.into_iter().enumerate() {
            while mask != 0 {
                let c = ChunkCoord::new(x + mask.trailing_zeros() as i32 - 1, z + i as i32 - 1);
                mask &= mask - 1;
                let covered = previous.contains(c);
                if !same && covered != self.contains(c) {
                    return Ok(None);
                }
                if !covered {
                    continue;
                }
                let Some(pin) = previous.sources.get(&c) else {
                    return Ok(None);
                };
                let Some(identity) = known(c) else {
                    return Ok(None);
                };
                if self.sources.get(&c).is_some_and(|s| s.identity != identity) {
                    return Err(invalid("stale hierarchy source"));
                }
                if identity != pin.identity {
                    return Ok(None);
                }
                pins.push((c, pin));
            }
        }
        for (c, pin) in pins {
            self.sources.entry(c).or_insert_with(|| PinnedSource {
                identity: pin.identity,
                validated: pin.validated.clone(),
            });
        }
        Ok(Some(FarTile {
            sources: None,
            revision: self.revision.clone(),
            key: page.key,
            rows: page.rows,
            range: page.range,
            heights: page.heights.clone(),
            normals: page.normals.clone(),
            rgba: page.rgba.clone(),
            leaf: None,
        }))
    }

    /// Accept a full upload only against the same snapshot as its complete L0 halo.
    pub fn validate_source(&self, chunk: &TerrainChunk) -> Result<(), TerrainError> {
        if self
            .sources
            .get(&chunk.coord())
            .is_some_and(|p| p.identity.content_hash == chunk.content_hash())
        {
            Ok(())
        } else {
            Err(invalid("stale full source or halo"))
        }
    }

    fn leaf_tile(
        &self,
        key: FarTileKey,
        leaf: &TerrainFarChunk,
        sources: Option<Box<LeafSources>>,
    ) -> Result<FarTile, TerrainError> {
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
            sources,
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
            sources: None,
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
