//! One immutable RVTF generation. Only the loader enumerates regions. The worker
//! advances a post-order traversal by one node or one bounded range per turn.
use super::*;
use engine_render::{
    PreparedTerrainPage, TerrainChunkFormat, TerrainDemand, TerrainHierarchyBudget,
    TerrainPageKey as Key,
};
use engine_terrain::{
    FarHierarchy, FarPage, FarRegionCoord as Region, FarRegionHeader, FarRegionIndex, FarTile,
    FarTileKey, TerrainChunk, TerrainCoverage, TerrainError, TerrainFarChunk,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;

#[derive(Debug)]
pub(super) enum ReadError {
    Busy,
    Failed(String),
    Stale(String),
}
impl From<String> for ReadError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}
impl ReadError {
    fn resource(path: &str, error: engine_resources::ResourceError) -> Self {
        match error {
            engine_resources::ResourceError::QueueFull => Self::Busy,
            _ => Self::Failed(format!("{path}: {error}")),
        }
    }
    pub(super) fn message(self) -> String {
        match self {
            Self::Busy => "resource queue full".into(),
            Self::Failed(e) | Self::Stale(e) => e,
        }
    }
}
pub(super) trait Reader: Send + Sync {
    fn cancellable(&self, _stop: &Arc<dyn Fn() -> bool + Send + Sync>) -> Option<Arc<dyn Reader>> {
        None
    }
    fn len(&self, path: &str) -> Result<u64, ReadError>;
    fn range(&self, path: &str, range: Range<u64>) -> Result<Vec<u8>, ReadError>;
}
impl Reader for ResourceHandle {
    fn cancellable(&self, stop: &Arc<dyn Fn() -> bool + Send + Sync>) -> Option<Arc<dyn Reader>> {
        Some(Arc::new(self.interruptible(stop)))
    }
    fn len(&self, path: &str) -> Result<u64, ReadError> {
        self.stat(path)
            .and_then(|r| r.wait())
            .map(|s| s.size)
            .map_err(|e| ReadError::resource(path, e))
    }
    fn range(&self, path: &str, range: Range<u64>) -> Result<Vec<u8>, ReadError> {
        self.read_range(path, range)
            .and_then(|r| r.wait())
            .map_err(|e| ReadError::resource(path, e))
    }
}

fn path(manifest: &VirtualPath, r: Region) -> String {
    format!(
        "/{}",
        TerrainDesc::far_region_path(manifest, r)
            .expect("validated manifest")
            .as_str()
    )
}
fn index(
    reader: &dyn Reader,
    manifest: &VirtualPath,
    coverage: &TerrainCoverage<'_>,
    r: Region,
) -> Result<FarRegionIndex, ReadError> {
    let name = path(manifest, r);
    let len = reader.len(&name)?;
    let err = |e: TerrainError| format!("{name}: {e}");
    let header = coverage
        .decode_header(
            r,
            len,
            &reader.range(&name, FarRegionHeader::range(len).map_err(err)?)?,
        )
        .map_err(err)?;
    header
        .decode_index(&reader.range(&name, header.index_range())?)
        .map_err(|e| err(e).into())
}

/// A network digest walks multiple terrain resources. Never reuse an index
/// across revisions, even when the region coordinates coincide.
#[derive(Default)]
pub(crate) struct IndexCache {
    revision: Option<Arc<()>>,
    entries: VecDeque<(Region, Arc<FarRegionIndex>)>,
}

impl IndexCache {
    pub(super) fn get(
        &mut self,
        reader: &dyn Reader,
        manifest: &VirtualPath,
        hierarchy: &FarHierarchy<'_>,
        c: ChunkCoord,
    ) -> Result<Arc<FarRegionIndex>, ReadError> {
        if self
            .revision
            .as_ref()
            .is_none_or(|rev| !Arc::ptr_eq(rev, hierarchy.revision()))
        {
            self.entries.clear();
            self.revision = Some(hierarchy.revision().clone());
        }
        let r = Region::of(c);
        let i = if let Some(pos) = self.entries.iter().position(|(v, _)| *v == r) {
            self.entries.remove(pos).unwrap().1
        } else {
            let i = index(reader, manifest, hierarchy.coverage(), r)?;
            hierarchy
                .check_index(&i)
                .map_err(|e| format!("{}: {e}", path(manifest, r)))?;
            Arc::new(i)
        };
        self.entries.push_front((r, i.clone()));
        self.entries.truncate(16);
        Ok(i)
    }
}

pub(super) struct Regional {
    pub hierarchy: Arc<FarHierarchy<'static>>,
    pub budget: TerrainHierarchyBudget,
    pub nav: Option<[u8; 32]>,
    pub reader: Arc<dyn Reader>,
    manifest: VirtualPath,
    indices: IndexCache,
    pub full_indices: BTreeMap<ChunkCoord, Arc<FarRegionIndex>>,
    pub leaves: Arc<BTreeMap<ChunkCoord, Arc<TerrainFarChunk>>>,
    pub desired: Vec<TerrainDemand>,
    pub installed: BTreeMap<Key, bool>,
    pub dirty: bool,
    tiles: BTreeMap<Key, FarTile>,
    job: Vec<Key>,
    pages: BTreeMap<ChunkCoord, FarPage>,
    failed: BTreeSet<Key>,
    bad_full: BTreeSet<ChunkCoord>,
    bad_range: BTreeSet<ChunkCoord>,
    pub ranges: Arc<BTreeMap<ChunkCoord, [f64; 2]>>,
    pub ranges_dirty: bool,
}

fn key(c: ChunkCoord, level: u8) -> Key {
    Key {
        level,
        coord: [c.x >> level, c.z >> level],
    }
}
fn base(k: Key) -> ChunkCoord {
    ChunkCoord::new(k.coord[0] << k.level, k.coord[1] << k.level)
}
fn parent(k: Key) -> Key {
    key(base(k), k.level + 1)
}
fn children(k: Key) -> [Key; 4] {
    std::array::from_fn(|i| Key {
        level: k.level - 1,
        coord: [
            k.coord[0] * 2 + (i & 1) as i32,
            k.coord[1] * 2 + (i >> 1) as i32,
        ],
    })
}

impl Regional {
    pub fn interruptible(&mut self, stop: &Arc<dyn Fn() -> bool + Send + Sync>) {
        if let Some(reader) = self.reader.cancellable(stop) {
            self.reader = reader;
        }
    }
    pub fn open(
        reader: Arc<dyn Reader>,
        manifest: &VirtualPath,
        desc: &TerrainDesc,
        means: &[[f32; 3]],
        budget: TerrainHierarchyBudget,
        nav: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<Self, LoadError> {
        let coverage =
            TerrainCoverage::owned(desc.clone()).map_err(|e| LoadError::Failed(e.to_string()))?;
        let mut heights = BTreeMap::new();
        let mut failure = None;
        let indices = coverage.regions().map(|(r, _)| {
            if stop() {
                return Err(TerrainError::InvalidRegion);
            }
            let i = index(reader.as_ref(), manifest, &coverage, r).map_err(|e| {
                failure = Some(e.message());
                TerrainError::InvalidRegion
            })?;
            if nav {
                heights.extend(i.entries().iter().map(|e| (e.coord, e.heights_hash)))
            }
            Ok(i)
        });
        let h = FarHierarchy::open(&coverage, indices, means);
        if stop() {
            return Err(LoadError::Interrupted);
        }
        let hierarchy = Arc::new(h.map_err(|e| {
            LoadError::Failed(failure.unwrap_or_else(|| format!("/{}: {e}", manifest.as_str())))
        })?);
        let nav = nav.then(|| {
            engine_nav_scene::terrain_hash(desc.cell_size, desc.height_step, heights.into_iter())
        });
        Ok(Self {
            hierarchy,
            budget,
            nav,
            reader,
            manifest: manifest.clone(),
            indices: IndexCache::default(),
            full_indices: Default::default(),
            leaves: Default::default(),
            desired: Vec::new(),
            installed: Default::default(),
            dirty: false,
            tiles: BTreeMap::new(),
            job: Vec::new(),
            pages: Default::default(),
            failed: Default::default(),
            bad_full: Default::default(),
            bad_range: Default::default(),
            ranges: Default::default(),
            ranges_dirty: false,
        })
    }

    pub fn full_path(&self, c: ChunkCoord) -> String {
        format!(
            "/{}",
            TerrainDesc::chunk_path(&self.manifest, c)
                .expect("validated manifest")
                .as_str()
        )
    }

    fn get_index(&mut self, c: ChunkCoord) -> Result<Arc<FarRegionIndex>, ReadError> {
        self.indices
            .get(self.reader.as_ref(), &self.manifest, &self.hierarchy, c)
    }

    pub fn check_full(&mut self, c: ChunkCoord) -> Result<(), ReadError> {
        let i = self.get_index(c)?;
        let len = self.reader.len(&self.full_path(c))?;
        if len != i.entry(c).unwrap().file_len || len > 2 << 20 {
            return Err(ReadError::Stale("invalid full file length".into()));
        }
        self.full_indices.insert(c, i);
        Ok(())
    }

    // A body can wait outside the view, or when no shape slot is available.
    // RVTF stores the exact full range in the frame, never in the index.
    pub fn refine_range(&mut self, urgent: &BTreeSet<ChunkCoord>) -> Result<bool, String> {
        let Some(&c) = urgent
            .iter()
            .find(|c| !self.ranges.contains_key(c) && !self.bad_range.contains(c))
        else {
            return Ok(false);
        };
        match self.load_range(c) {
            Ok(()) => Ok(true),
            Err(ReadError::Busy) => Ok(false),
            Err(e) => {
                self.bad_range.insert(c);
                Err(e.message())
            }
        }
    }

    fn load_range(&mut self, c: ChunkCoord) -> Result<(), ReadError> {
        let index = self.get_index(c)?;
        let name = path(&self.manifest, Region::of(c));
        let bytes = self
            .reader
            .range(&name, index.entry(c).unwrap().range.clone())?;
        let chunk = index
            .decode_chunk(c, &bytes)
            .map_err(|e| format!("{name}: {c}: {e}"))?;
        let step = self.hierarchy.description().height_step;
        Arc::make_mut(&mut self.ranges)
            .insert(c, chunk.height_range_q().map(|v| f64::from(v) * step));
        self.ranges_dirty = true;
        Ok(())
    }

    fn occupied(&self, k: Key) -> bool {
        self.hierarchy
            .coverage()
            .region_chunks(Region::of(base(k)))
            .iter()
            .any(|&c| key(c, k.level) == k)
    }
    fn blocked(&self, k: Key) -> bool {
        (k.level..=4).any(|level| self.failed.contains(&key(base(k), level)))
    }
    pub fn plan(
        &mut self,
        area: &StreamArea,
        cameras: &[[f64; 2]],
        far: f64,
        full: &[ChunkCoord],
        initial: bool,
    ) {
        let cap = (self.budget.slots - self.budget.reserve) as usize;
        let mut seen = BTreeSet::new();
        let mut desired = Vec::new();
        // Admit entire sibling groups. A partial group cannot refine the cut.
        let mut request = |k: Key| {
            if self.blocked(k) {
                return false;
            }
            if k.level == 4 {
                if seen.len() < cap && seen.insert(k) {
                    desired.push((k, false));
                }
                return seen.contains(&k);
            }
            if !seen.contains(&parent(k)) {
                return false;
            }
            if seen.contains(&k) {
                return true;
            }
            let siblings = children(parent(k));
            let occupied = |v: &&Key| self.occupied(**v);
            let group = siblings.iter().filter(occupied);
            if group.clone().any(|&v| self.blocked(v)) || group.clone().count() > cap - seen.len() {
                return false;
            }
            for &v in group {
                if seen.insert(v) {
                    desired.push((v, false));
                }
            }
            true
        };
        for &c in full {
            for level in (0..=4).rev() {
                if !request(key(c, level)) {
                    break;
                }
            }
        }
        if !initial {
            let roots = area.roots(cameras, far, cap);
            for &c in &roots {
                request(key(c, 4));
            }
            // Sorted nearest first. Only expand groups for which the view can use a finer cut.
            let base_distance = f64::from(
                self.hierarchy
                    .description()
                    .render
                    .clone()
                    .unwrap_or_default()
                    .resolve(self.hierarchy.description().cell_size)
                    .lod_base_distance,
            );
            let mut queue: VecDeque<_> = roots.into_iter().map(|c| key(c, 4)).collect();
            let mut work = 0;
            while let Some(k) = queue.pop_front() {
                if work >= cap {
                    break;
                }
                work += 1;
                if k.level == 0
                    || area.tile_distance(base(k), k.level, cameras)
                        > far.min(base_distance * (4 << k.level) as f64 * 1.2)
                {
                    continue;
                }
                for child in children(k) {
                    if self.occupied(child) && request(child) {
                        queue.push_back(child);
                    }
                }
            }
        }
        for (k, f) in &mut desired {
            *f = k.level == 0 && full.contains(&base(*k)) && !self.bad_full.contains(&base(*k));
        }
        if self.desired == desired {
            return;
        }
        self.desired = desired;
        self.dirty = true;
        if self.job.first().is_some_and(|k| !seen.contains(k)) {
            self.job.clear();
            self.pages.clear();
        }
        self.tiles.retain(|k, _| {
            seen.contains(k)
                || self
                    .job
                    .first()
                    .is_some_and(|root| k.level <= root.level && key(base(*k), root.level) == *root)
        });
        Arc::make_mut(&mut self.leaves).retain(|&c, _| seen.contains(&key(c, 0)));
    }

    fn walk(&mut self, k: Key) {
        self.job.push(k);
        if k.level > 0 {
            for child in children(k) {
                if self.occupied(child) && !self.tiles.contains_key(&child) {
                    self.walk(child)
                }
            }
        }
    }

    // Adjacent frames share a bounded request, never crossing a file boundary.
    fn read_pages(&mut self, c: ChunkCoord, root: Key) -> Result<(), ReadError> {
        let i = self.get_index(c)?;
        let origin = base(root);
        let side = 1 << root.level;
        let entries = i.entries();
        let start = entries.binary_search_by_key(&c, |e| e.coord).unwrap();
        let group: Vec<_> = entries[start..]
            .iter()
            .take(8)
            .take_while(|e| {
                let d = e.coord;
                (origin.x - 1..=origin.x + side).contains(&d.x)
                    && (origin.z - 1..=origin.z + side).contains(&d.z)
                    && !self.pages.contains_key(&d)
            })
            .collect();
        let offset = group[0].range.start;
        let name = path(&self.manifest, Region::of(c));
        let bytes = self
            .reader
            .range(&name, offset..group.last().unwrap().range.end)?;
        for e in group {
            let range = (e.range.start - offset) as usize..(e.range.end - offset) as usize;
            // A speculative neighbour may not be part of the actual halo.
            let page = match self.hierarchy.decode_page(&i, e.coord, &bytes[range]) {
                Ok(page) => page,
                Err(_) if e.coord != c => continue,
                Err(err) => return Err(format!("{name}: {}: {err}", e.coord).into()),
            };
            self.pages.insert(e.coord, page);
        }
        Ok(())
    }
    fn build(&mut self, k: Key, area: &StreamArea) -> Result<Option<FarTile>, ReadError> {
        let c = base(k);
        if k.level == 0 {
            for n in std::iter::once(c).chain(area.neighbors(c)) {
                if !self.pages.contains_key(&n) {
                    self.read_pages(n, self.job[0])?;
                    return Ok(None);
                }
            }
            return self
                .hierarchy
                .leaf(&self.pages[&c], |n| self.pages.get(&n))
                .map(Some)
                .map_err(|e| e.to_string().into());
        }
        let tile = self
            .hierarchy
            .parent(
                FarTileKey {
                    level: k.level,
                    x: k.coord[0],
                    z: k.coord[1],
                },
                children(k).map(|child| self.tiles.get(&child)),
            )
            .map_err(|e| e.to_string())?;
        for child in children(k) {
            if !self.desired.iter().any(|&(v, _)| v == child) {
                self.tiles.remove(&child);
            }
        }
        Ok(Some(tile))
    }

    pub fn advance(&mut self, area: &StreamArea) -> Result<bool, String> {
        if self.job.is_empty() {
            let Some(&(k, _)) = self
                .desired
                .iter()
                .find(|(k, _)| !self.tiles.contains_key(k) && !self.blocked(*k))
            else {
                return Ok(false);
            };
            self.walk(k);
        }
        let k = *self.job.last().unwrap();
        match self.build(k, area) {
            Ok(Some(tile)) => {
                if let Some(leaf) = tile.leaf()
                    && self.desired.iter().any(|&(v, _)| v == k)
                    && self.leaves.len() < 64
                {
                    Arc::make_mut(&mut self.leaves).insert(base(k), Arc::new(leaf.clone()));
                }
                self.tiles.insert(k, tile);
                self.job.pop();
                if self.job.is_empty() {
                    self.pages.clear();
                }
            }
            Ok(None) => {}
            Err(ReadError::Busy) => {
                // Let outstanding full reads complete before retrying this exact node.
                thread::park_timeout(Duration::from_millis(1));
            }
            Err(e) => {
                let e = e.message();
                let root = self.job[0];
                self.invalidate(root);
                return Err(format!("{} {k:?}: {e}", self.manifest.as_str()));
            }
        }
        Ok(true)
    }

    fn invalidate(&mut self, root: Key) {
        self.failed.insert(root);
        self.job.clear();
        self.pages.clear();
        self.desired
            .retain(|(v, _)| v.level > root.level || key(base(*v), root.level) != root);
        self.tiles
            .retain(|v, _| self.desired.iter().any(|(k, _)| v == k));
        Arc::make_mut(&mut self.leaves).retain(|c, _| key(*c, root.level) != root);
        self.dirty = true;
    }

    pub fn can_retire(&self) -> bool {
        self.desired.is_empty()
            || self
                .desired
                .iter()
                .any(|(k, _)| k.level == 4 && self.tiles.contains_key(k))
    }

    pub fn batch(
        &mut self,
        format: &Arc<TerrainChunkFormat>,
        chunks: &BTreeMap<ChunkCoord, Arc<TerrainChunk>>,
        area: &StreamArea,
    ) -> Result<Vec<PreparedTerrainPage>, String> {
        let mut pages = Vec::new();
        let mut full = 0;
        let mut available: BTreeSet<_> = self.installed.keys().copied().collect();
        for index in 0..self.desired.len() {
            let (k, want) = self.desired[index];
            let c = base(k);
            if pages.len() == 24 {
                break;
            }
            if k.level < 4 && !available.contains(&parent(k)) {
                continue;
            }
            let Some(tile) = self.tiles.get(&k) else {
                continue;
            };
            let can_full = want
                && full < 2
                && std::iter::once(c)
                    .chain(area.neighbors(c))
                    .all(|n| chunks.contains_key(&n));
            if self.installed.get(&k).is_some_and(|&f| f || !can_full) {
                continue;
            }
            let page = if can_full {
                full += 1;
                match engine_scene_render::prepare_full_terrain_page(
                    &self.hierarchy,
                    tile,
                    format,
                    |n| Some((self.full_indices.get(&n)?, chunks.get(&n)?)),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        self.bad_full.insert(c);
                        self.desired[index].1 = false;
                        return Err(format!("{} {c}: {e}", self.manifest.as_str()));
                    }
                }
            } else {
                match engine_scene_render::prepare_terrain_page(&self.hierarchy, tile, format) {
                    Ok(page) => page,
                    Err(e) => {
                        self.invalidate(k);
                        return Err(format!("{} {k:?}: {e}", self.manifest.as_str()));
                    }
                }
            };
            available.insert(k);
            pages.push(page);
        }
        Ok(pages)
    }
}

#[cfg(test)]
mod tests;
