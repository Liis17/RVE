//! Immutable chunk versions. Only the decoded cache is evictable. Each record owns
//! its append-only backing file, so replacing or moving an asset cannot change it.
use super::{NEXT_TEMP_ID, WriteFingerprint};
use engine_files::VirtualPath;
use engine_scene_render::terrain_stream::{StreamArea, stream_radius};
use engine_terrain::{
    ChunkCoord, MAX_STREAMED_CHUNK_BYTES, Terrain, TerrainChunk, TerrainCoverage, TerrainDesc,
    TerrainFarSource, TerrainSeams,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

/// A policy for the compatibility path, never a limit on the manifest.
pub(crate) const EAGER: usize = 64;
pub(crate) const CACHE_PAGES: usize = 48;
#[cfg(test)]
static VERSION_WRITES: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static VERSION_READS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
pub(crate) fn version_io() -> (u64, u64) {
    (
        VERSION_READS.load(Ordering::Relaxed),
        VERSION_WRITES.load(Ordering::Relaxed),
    )
}
type Records = imbl::OrdMap<ChunkCoord, Arc<Record>>;

pub(crate) fn header(desc: &TerrainDesc) -> TerrainDesc {
    TerrainDesc {
        version: desc.version,
        cell_size: desc.cell_size,
        height_step: desc.height_step,
        layers: desc.layers.clone(),
        foliage_types: desc.foliage_types.clone(),
        render: desc.render.clone(),
        chunks: Vec::new(),
    }
}

pub(crate) fn ensure_space(path: &Path, bytes: u64) -> Result<(), String> {
    let dir = path
        .ancestors()
        .find(|p| p.is_dir())
        .ok_or_else(|| format!("{}: no storage directory", path.display()))?;
    let (_, available) = crate::project_cache::volume_space(dir)
        .ok_or_else(|| format!("{}: cannot determine available storage", dir.display()))?;
    if available < bytes {
        return Err(format!(
            "{}: terrain needs {} MiB, only {} MiB available",
            dir.display(),
            bytes.div_ceil(1 << 20),
            available >> 20
        ));
    }
    Ok(())
}

pub(super) fn read_source(
    root: &Path,
    manifest: &VirtualPath,
    coord: ChunkCoord,
) -> Result<Vec<u8>, String> {
    let path = TerrainDesc::chunk_path(manifest, coord).map_err(|e| e.to_string())?;
    let path = path.as_str().trim_start_matches('/');
    let mut bytes = Vec::new();
    File::open(super::checked_target(root, path)?)
        .and_then(|f| f.take(MAX_STREAMED_CHUNK_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{path}: {e}"))?;
    if bytes.len() as u64 > MAX_STREAMED_CHUNK_BYTES {
        return Err(format!(
            "{path}: terrain chunk exceeds {MAX_STREAMED_CHUNK_BYTES} bytes"
        ));
    }
    Ok(bytes)
}

#[derive(Debug)]
struct VersionFile {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl VersionFile {
    fn create(assets: &Path) -> Result<Arc<Self>, String> {
        let mut dir = assets
            .parent()
            .ok_or("terrain Assets has no project directory")?
            .to_owned();
        for name in [".rve", "editor", "terrain-versions"] {
            dir.push(name);
            if let Err(e) = fs::create_dir(&dir)
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(format!("{}: {e}", dir.display()));
            }
            let meta = fs::symlink_metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            if !meta.is_dir() || crate::project_cache::is_link(&meta) {
                return Err(format!("{}: unsafe terrain cache directory", dir.display()));
            }
        }
        loop {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("v-{}-{id}.bin", std::process::id()));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(f) => {
                    return Ok(Arc::new(Self {
                        path,
                        file: Mutex::new(Some(f)),
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }

    fn append(self: &Arc<Self>, chunk: &TerrainChunk, bytes: &[u8]) -> Result<Arc<Record>, String> {
        Ok(self.store(bytes)?.verified(chunk))
    }

    fn store(self: &Arc<Self>, bytes: &[u8]) -> Result<Encoded, String> {
        let offset = self.access(|file| {
            let offset = file.seek(SeekFrom::End(0))?;
            file.write_all(bytes)?;
            Ok(offset)
        })?;
        #[cfg(test)]
        VERSION_WRITES.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(Encoded {
            file: self.clone(),
            offset,
            fingerprint: WriteFingerprint::new(bytes),
        })
    }

    fn seal(&self) -> Result<(), String> {
        let mut guard = self
            .file
            .lock()
            .map_err(|_| "terrain version lock failed")?;
        if let Some(f) = guard.take() {
            f.sync_data()
                .map_err(|e| format!("{}: {e}", self.path.display()))?;
        }
        Ok(())
    }
    fn access<T>(&self, f: impl FnOnce(&mut File) -> std::io::Result<T>) -> Result<T, String> {
        let mut guard = self
            .file
            .lock()
            .map_err(|_| "terrain version lock failed")?;
        match guard.as_mut() {
            Some(file) => f(file),
            None => File::open(&self.path).and_then(|mut file| f(&mut file)),
        }
        .map_err(|e| format!("{}: {e}", self.path.display()))
    }
}
impl Drop for VersionFile {
    fn drop(&mut self) {
        drop(
            self.file
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
        if let Err(e) = fs::remove_file(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("{}: {e}", self.path.display());
        }
    }
}

#[derive(Clone, Debug)]
struct Encoded {
    file: Arc<VersionFile>,
    offset: u64,
    fingerprint: WriteFingerprint,
}

impl Encoded {
    fn verified(self, chunk: &TerrainChunk) -> Arc<Record> {
        Arc::new(Record {
            source: TerrainFarSource {
                file_len: self.fingerprint.len as u64,
                content_hash: chunk.content_hash(),
            },
            heights: chunk.heights_hash(),
            seams: TerrainSeams::new(chunk),
            encoded: self,
        })
    }

    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        let mut bytes = vec![0; self.fingerprint.len];
        self.file.access(|f| {
            f.seek(SeekFrom::Start(self.offset))?;
            f.read_exact(&mut bytes)
        })?;
        #[cfg(test)]
        VERSION_READS.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        if WriteFingerprint::new(&bytes) != self.fingerprint {
            return Err(format!(
                "{}: damaged terrain version",
                self.file.path.display()
            ));
        }
        Ok(bytes)
    }
}

#[derive(Debug)]
pub(super) struct Record {
    encoded: Encoded,
    pub source: TerrainFarSource,
    pub heights: [u8; 32],
    seams: TerrainSeams,
}
impl Record {
    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        self.encoded.bytes()
    }
    pub fn fingerprint(&self) -> &WriteFingerprint {
        &self.encoded.fingerprint
    }
}

#[derive(Default, Debug)]
struct SourceIndex {
    records: Records,
    // Raw immutable versions for unvisited Offline Play chunks. They become
    // records only after decoding, manifest checks and neighbour validation.
    frozen: BTreeMap<ChunkCoord, Encoded>,
}

#[derive(Debug)]
struct Sources {
    manifest: std::sync::RwLock<VirtualPath>,
    index: Mutex<SourceIndex>,
    file: OnceLock<Arc<VersionFile>>,
}

#[derive(Debug, Default)]
struct Cache {
    live: Mutex<VecDeque<(Weak<Record>, Arc<TerrainChunk>)>>,
    #[cfg(test)]
    lookups: AtomicU64,
    reads: AtomicU64,
    bytes: AtomicU64,
    high: AtomicU64,
}
impl Cache {
    fn get(&self, record: &Arc<Record>) -> Option<Arc<TerrainChunk>> {
        let mut live = self.live.lock().ok()?;
        let key = Arc::downgrade(record);
        let i = live.iter().position(|(r, _)| Weak::ptr_eq(r, &key))?;
        let pair = live.remove(i)?;
        let chunk = pair.1.clone();
        live.push_front(pair);
        Some(chunk)
    }
    fn put(&self, record: Arc<Record>, chunk: Arc<TerrainChunk>) {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let record = Arc::downgrade(&record);
        live.retain(|(r, _)| r.strong_count() != 0 && !Weak::ptr_eq(r, &record));
        live.truncate(CACHE_PAGES - 1);
        live.push_front((record, chunk));
        self.high.fetch_max(live.len() as u64, Ordering::Relaxed);
    }
}

/// Cheap to retain for a worker, preview or brush rollback. Topology and source
/// metadata are shared. Editing a sample never clones the descriptor.
#[derive(Clone, Debug)]
pub(crate) struct Pages {
    pub coverage: TerrainCoverage<'static>,
    pub area: Arc<StreamArea>,
    assets: Arc<PathBuf>,
    sources: Arc<Sources>,
    // Persistent tree. Snapshots share unchanged branches, including the
    // initial source table after Save. A deletion shadows its pinned source.
    edits: imbl::OrdMap<ChunkCoord, Option<Arc<Record>>>,
    cache: Arc<Cache>,
    pub(super) queries: Arc<Mutex<super::picking::Queries>>,
    pub(super) queue: Arc<super::picking::Queue>,
}

fn radius(desc: &TerrainDesc) -> f32 {
    stream_radius(
        desc,
        desc.foliage_types.iter().map(|t| t.max_distance),
        None,
    )
    .expect("automatic radius")
}

fn index(desc: TerrainDesc) -> Result<(TerrainCoverage<'static>, Arc<StreamArea>), String> {
    let coverage = TerrainCoverage::owned(desc).map_err(|e| e.to_string())?;
    let d = coverage.description();
    let area = Arc::new(StreamArea::new(d, radius(d)));
    Ok((coverage, area))
}

impl Pages {
    pub fn open(assets: &Path, manifest: VirtualPath, desc: TerrainDesc) -> Result<Self, String> {
        let (coverage, area) = index(desc)?;
        Ok(Self {
            coverage,
            area,
            assets: Arc::new(assets.to_owned()),
            sources: Arc::new(Sources {
                manifest: std::sync::RwLock::new(manifest),
                index: Mutex::default(),
                file: OnceLock::new(),
            }),
            edits: Default::default(),
            cache: Arc::default(),
            queries: Arc::default(),
            queue: Arc::default(),
        })
    }
    pub fn desc(&self) -> &TerrainDesc {
        self.coverage.description()
    }
    pub fn assets(&self) -> &Path {
        &self.assets
    }
    pub(super) fn with_settings(
        &self,
        settings: TerrainDesc,
        restoring: bool,
    ) -> Result<Self, String> {
        let current = self.desc();
        if !restoring
            && (current
                .layers
                .iter()
                .any(|l| settings.layer(l.id).is_none())
                || current
                    .foliage_types
                    .iter()
                    .any(|t| settings.foliage_type(t.id).is_none()))
        {
            return Err(
                "remove terrain layers or foliage types through their dedicated operation".into(),
            );
        }
        let coverage = self
            .coverage
            .with_settings(settings)
            .map_err(|e| e.to_string())?;
        let d = coverage.description();
        let area = if d.cell_size == current.cell_size && radius(d) == radius(current) {
            self.area.clone()
        } else {
            Arc::new(StreamArea::new(d, radius(d)))
        };
        Ok(Self {
            coverage,
            area,
            queries: Arc::default(),
            ..self.clone()
        })
    }
    pub fn with_desc(&self, desc: TerrainDesc) -> Result<Self, String> {
        let (coverage, area) = index(desc)?;
        Ok(Self {
            coverage,
            area,
            queries: Arc::default(),
            ..self.clone()
        })
    }
    pub fn contains(&self, c: ChunkCoord) -> bool {
        self.coverage.contains(c)
    }
    fn known(&self, c: ChunkCoord) -> Option<Arc<Record>> {
        self.edits
            .get(&c)
            .cloned()
            .unwrap_or_else(|| self.sources.index.lock().ok()?.records.get(&c).cloned())
    }
    pub fn relocated(&self, manifest: &VirtualPath) {
        // Only unresolved entries follow an acknowledged internal move. The
        // bytes of every already pinned record stay in its version file.
        *self
            .sources
            .manifest
            .write()
            .unwrap_or_else(|e| e.into_inner()) = manifest.clone();
    }
    fn load_source(&self, c: ChunkCoord) -> Result<Arc<Record>, String> {
        let manifest = self
            .sources
            .manifest
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let frozen = self
            .sources
            .index
            .lock()
            .map_err(|_| "terrain source lock failed")?
            .frozen
            .get(&c)
            .cloned();
        let bytes = match &frozen {
            Some(raw) => raw.bytes()?,
            None => read_source(&self.assets, &manifest, c)?,
        };
        self.cache.reads.fetch_add(1, Ordering::Relaxed);
        self.cache
            .bytes
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        let path = TerrainDesc::chunk_path(&manifest, c).map_err(|e| e.to_string())?;
        let chunk = TerrainChunk::decode(&bytes, c)
            .and_then(|chunk| {
                self.desc().validate_chunk(&chunk)?;
                Ok(Arc::new(chunk))
            })
            .map_err(|e| format!("{}: {e}", path.as_str()))?;
        let record = match frozen {
            Some(raw) => raw.verified(&chunk),
            None => {
                if self.sources.file.get().is_none() {
                    let _ = self.sources.file.set(VersionFile::create(&self.assets)?);
                }
                self.sources.file.get().unwrap().append(&chunk, &bytes)?
            }
        };
        let mut index = self
            .sources
            .index
            .lock()
            .map_err(|_| "terrain source lock failed")?;
        if let Some(current) = index.records.get(&c) {
            if current.fingerprint() != record.fingerprint() {
                return Err(format!(
                    "{}: terrain source changed during read",
                    path.as_str()
                ));
            }
            return Ok(current.clone());
        }
        // A Play snapshot could have completed while this read was in flight.
        if index
            .frozen
            .get(&c)
            .is_some_and(|raw| &raw.fingerprint != record.fingerprint())
        {
            return Err(format!(
                "{}: terrain source changed during read",
                path.as_str()
            ));
        }
        for n in self.area.neighbors(c) {
            if let Some(other) = self
                .edits
                .get(&n)
                .map_or_else(|| index.records.get(&n), Option::as_ref)
            {
                record
                    .seams
                    .validate(&other.seams)
                    .map_err(|e| format!("{}: {e}", path.as_str()))?;
            }
        }
        index.frozen.remove(&c);
        index.records.insert(c, record.clone());
        drop(index);
        self.cache.put(record.clone(), chunk);
        Ok(record)
    }
    #[cfg(test)]
    pub fn unsaved_edits(&self) -> usize {
        self.edits.len()
    }
    #[cfg(test)]
    pub fn lookups(&self) -> u64 {
        self.cache.lookups.load(Ordering::Relaxed)
    }
    pub(super) fn record(&self, c: ChunkCoord) -> Result<Arc<Record>, String> {
        #[cfg(test)]
        self.cache.lookups.fetch_add(1, Ordering::Relaxed);
        if !self.contains(c) {
            return Err(format!("terrain chunk {c} is outside coverage"));
        }
        self.known(c).map_or_else(|| self.load_source(c), Ok)
    }
    pub(crate) fn pinned_source(&self, c: ChunkCoord) -> Option<TerrainFarSource> {
        self.known(c).map(|record| record.source)
    }

    pub fn source(&self, c: ChunkCoord) -> Result<TerrainFarSource, String> {
        Ok(self.record(c)?.source)
    }
    pub fn read(&self, c: ChunkCoord) -> Result<Arc<TerrainChunk>, String> {
        let record = self.record(c)?;
        if let Some(chunk) = self.cache.get(&record) {
            return Ok(chunk);
        }
        let chunk = Arc::new(
            TerrainChunk::decode(&record.bytes()?, c).map_err(|e| format!("version {c}: {e}"))?,
        );
        self.cache.put(record, chunk.clone());
        Ok(chunk)
    }
    pub fn resident(&self, c: ChunkCoord) -> Option<Arc<TerrainChunk>> {
        self.contains(c)
            .then(|| self.known(c).and_then(|r| self.cache.get(&r)))?
    }
    /// Capture the encoded inputs before committing a Play scene. Already
    /// verified editor, navigation and network snapshots need no copying.
    /// A failed copy must never expose a partially frozen source index.
    pub(crate) fn freeze_for_play(&self) -> Result<(), String> {
        let bytes = self.storage_to_pin(&|| false)?;
        let manifest = self
            .sources
            .manifest
            .read()
            .map_err(|_| "terrain manifest lock failed")?
            .clone();
        let mut file = None;
        let mut staged = BTreeMap::new();
        for &coord in &self.desc().chunks {
            if self.already_pinned(coord)? {
                continue;
            }
            if file.is_none() {
                ensure_space(&self.assets, bytes)?;
                file = Some(VersionFile::create(&self.assets)?);
            }
            let bytes = read_source(&self.assets, &manifest, coord)?;
            staged.insert(coord, file.as_ref().unwrap().store(&bytes)?);
        }
        let Some(file) = file else { return Ok(()) };
        file.seal()?;
        let mut index = self
            .sources
            .index
            .lock()
            .map_err(|_| "terrain source lock failed")?;
        for (&coord, raw) in &staged {
            let current = index
                .records
                .get(&coord)
                .map(|r| r.fingerprint())
                .or_else(|| index.frozen.get(&coord).map(|r| &r.fingerprint));
            if current.is_some_and(|f| f != &raw.fingerprint) {
                return Err(format!(
                    "{}: terrain chunk {coord} changed during Play preparation",
                    manifest.as_str()
                ));
            }
        }
        staged.retain(|c, _| !index.records.contains_key(c));
        index.frozen.append(&mut staged);
        Ok(())
    }

    fn already_pinned(&self, c: ChunkCoord) -> Result<bool, String> {
        if let Some(edit) = self.edits.get(&c) {
            return Ok(edit.is_some());
        }
        let index = self
            .sources
            .index
            .lock()
            .map_err(|_| "terrain source lock failed")?;
        Ok(index.records.contains_key(&c) || index.frozen.contains_key(&c))
    }

    /// Size hints only. Source identity still comes from decoding and hashing.
    pub(crate) fn storage_to_pin(&self, cancelled: &dyn Fn() -> bool) -> Result<u64, String> {
        let manifest = self
            .sources
            .manifest
            .read()
            .map_err(|_| "terrain manifest lock failed")?
            .clone();
        let mut bytes = 0u64;
        for &c in &self.desc().chunks {
            if cancelled() {
                return Err("terrain generation cancelled".into());
            }
            if self.already_pinned(c)? {
                continue;
            }
            let path = TerrainDesc::chunk_path(&manifest, c).map_err(|e| e.to_string())?;
            let name = path.as_str().trim_start_matches('/');
            let file = super::checked_target(&self.assets, name)?;
            let n = fs::metadata(&file)
                .map_err(|e| format!("{name}: {e}"))?
                .len();
            if n > MAX_STREAMED_CHUNK_BYTES {
                return Err(format!(
                    "{name}: terrain chunk exceeds {MAX_STREAMED_CHUNK_BYTES} bytes"
                ));
            }
            bytes = bytes
                .checked_add(n)
                .ok_or("terrain snapshot size overflow")?;
        }
        Ok(bytes)
    }
    pub fn pin(&self, cancel: &dyn Fn() -> bool) -> Result<usize, String> {
        let mut total = 0usize;
        for &c in &self.desc().chunks {
            if cancel() {
                return Err("terrain snapshot cancelled".into());
            }
            total = total
                .checked_add(self.record(c)?.fingerprint().len)
                .ok_or("terrain version too large")?;
        }
        Ok(total)
    }
    pub fn heights_hash(&self, c: ChunkCoord) -> Result<[u8; 32], String> {
        Ok(self.record(c)?.heights)
    }
    pub fn window(&self, core: impl IntoIterator<Item = ChunkCoord>) -> Result<Terrain, String> {
        let mut coords = BTreeSet::new();
        for c in core {
            if self.contains(c) {
                coords.insert(c);
            }
            coords.extend(self.area.neighbors(c));
        }
        let mut desc = header(self.desc());
        desc.chunks.extend(coords);
        let chunks = desc
            .chunks
            .iter()
            .map(|&c| self.read(c).map(|v| (*v).clone()))
            .collect::<Result<_, _>>()?;
        Terrain::from_parts(desc, chunks).map_err(|e| e.to_string())
    }
    pub fn replace<'a>(
        &self,
        chunks: impl IntoIterator<Item = &'a TerrainChunk>,
    ) -> Result<Self, String> {
        let mut staged = BTreeMap::new();
        let file = VersionFile::create(&self.assets)?;
        for chunk in chunks {
            let c = chunk.coord();
            if !self.contains(c) {
                return Err(format!("terrain chunk {c} is outside coverage"));
            }
            self.desc()
                .validate_chunk(chunk)
                .map_err(|e| e.to_string())?;
            let bytes = chunk.encode().map_err(|e| e.to_string())?;
            staged.insert(c, file.append(chunk, &bytes)?);
        }
        for (&c, record) in &staged {
            for n in self.area.neighbors(c) {
                let other = match staged.get(&n) {
                    Some(r) => r.clone(),
                    None => self.record(n)?,
                };
                record
                    .seams
                    .validate(&other.seams)
                    .map_err(|e| e.to_string())?;
            }
        }
        file.seal()?;
        let mut result = self.clone();
        result.queries = Arc::default();
        result
            .edits
            .extend(staged.into_iter().map(|(c, r)| (c, Some(r))));
        Ok(result)
    }
    pub fn topology(
        &self,
        c: ChunkCoord,
        insert: bool,
        existing: Option<&TerrainChunk>,
    ) -> Result<Self, String> {
        let mut local = self.window([c])?;
        let mut desc = self.desc().clone();
        if insert {
            if let Some(chunk) = existing {
                local.insert_chunk(chunk.clone())
            } else {
                local.add_chunk(c)
            }
            .map_err(|e| e.to_string())?;
            desc.chunks.push(c);
            desc.chunks.sort_unstable();
            self.with_desc(desc)?.replace([local.chunk(c).unwrap()])
        } else {
            local.remove_chunk(c).map_err(|e| e.to_string())?;
            desc.chunks.retain(|&v| v != c);
            let mut next = self.with_desc(desc)?;
            next.edits.insert(c, None);
            Ok(next)
        }
    }
    #[cfg(test)]
    pub fn shares_cache(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cache, &other.cache)
    }
    #[cfg(test)]
    pub fn metrics(&self) -> (u64, u64, u64) {
        let load = |v: &AtomicU64| v.load(Ordering::Relaxed);
        (
            load(&self.cache.reads),
            load(&self.cache.bytes),
            load(&self.cache.high),
        )
    }
}

/// An unpublished generation. Dropping the writer on cancellation removes only
/// its own file. A completed version shares no mutable asset pathname.
pub(crate) struct VersionWriter {
    pages: Pages,
    file: Arc<VersionFile>,
    records: Records,
}
impl VersionWriter {
    pub fn new(assets: &Path, manifest: &str, desc: TerrainDesc) -> Result<Self, String> {
        let pages = Pages::open(
            assets,
            VirtualPath::parse(manifest).map_err(|e| e.to_string())?,
            desc,
        )?;
        Ok(Self {
            pages,
            file: VersionFile::create(assets)?,
            records: Records::new(),
        })
    }
    /// A generation kept for Undo must not keep a second decoded working set.
    /// Cache keys are record identities, including after an asset replacement.
    pub fn share_cache(&mut self, previous: &Pages) {
        self.pages.cache = previous.cache.clone();
        self.pages.queue = previous.queue.clone();
    }
    pub fn push(&mut self, chunk: &TerrainChunk) -> Result<(), String> {
        let c = chunk.coord();
        if !self.pages.contains(c) || self.records.contains_key(&c) {
            return Err(format!("unexpected terrain chunk {c} in generated version"));
        }
        self.pages
            .desc()
            .validate_chunk(chunk)
            .map_err(|e| e.to_string())?;
        let bytes = chunk.encode().map_err(|e| e.to_string())?;
        let record = self.file.append(chunk, &bytes)?;
        for n in self.pages.area.neighbors(c) {
            if let Some(other) = self.records.get(&n) {
                record
                    .seams
                    .validate(&other.seams)
                    .map_err(|e| e.to_string())?;
            }
        }
        self.records.insert(c, record);
        Ok(())
    }
    pub fn finish(self) -> Result<Pages, String> {
        if self.records.len() != self.pages.desc().chunks.len() {
            return Err("incomplete terrain version".into());
        }
        self.file.seal()?;
        self.pages
            .sources
            .index
            .lock()
            .map_err(|_| "terrain version lock failed")?
            .records = self.records;
        Ok(self.pages)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum TerrainData {
    Full(Arc<Terrain>),
    Paged(Arc<Pages>),
}
impl From<Terrain> for TerrainData {
    fn from(t: Terrain) -> Self {
        Self::Full(Arc::new(t))
    }
}
impl From<Arc<Terrain>> for TerrainData {
    fn from(t: Arc<Terrain>) -> Self {
        Self::Full(t)
    }
}
impl TerrainData {
    pub fn desc(&self) -> &TerrainDesc {
        match self {
            Self::Full(t) => t.desc(),
            Self::Paged(p) => p.desc(),
        }
    }
    pub fn full(&self) -> Option<&Arc<Terrain>> {
        match self {
            Self::Full(t) => Some(t),
            Self::Paged(_) => None,
        }
    }
    pub fn pages(&self) -> Option<&Arc<Pages>> {
        match self {
            Self::Paged(p) => Some(p),
            Self::Full(_) => None,
        }
    }
    pub fn with_desc(&self, desc: TerrainDesc) -> Result<Self, String> {
        match self {
            Self::Full(t) => Ok(super::terrain_with_desc(t, desc)?.into()),
            Self::Paged(p) => {
                if p.desc().chunks != desc.chunks {
                    return Err(
                        "terrain topology must be edited through Add or Remove Chunk".into(),
                    );
                }
                Ok(Self::Paged(Arc::new(
                    p.with_settings(header(&desc), false)?,
                )))
            }
        }
    }
    pub fn read(&self, c: ChunkCoord) -> Result<Arc<TerrainChunk>, String> {
        match self {
            Self::Full(t) => t
                .chunk(c)
                .cloned()
                .map(Arc::new)
                .ok_or_else(|| format!("terrain chunk {c} is outside coverage")),
            Self::Paged(p) => p.read(c),
        }
    }
    pub fn contains(&self, c: ChunkCoord) -> bool {
        match self {
            Self::Full(t) => t.chunk(c).is_some(),
            Self::Paged(p) => p.contains(c),
        }
    }
    pub fn bounds(&self) -> Option<(ChunkCoord, ChunkCoord)> {
        match self {
            Self::Full(t) => {
                let mut it = t.desc().chunks.iter().copied();
                let first = it.next()?;
                Some(it.fold((first, first), |(lo, hi), c| {
                    (
                        ChunkCoord::new(lo.x.min(c.x), lo.z.min(c.z)),
                        ChunkCoord::new(hi.x.max(c.x), hi.z.max(c.z)),
                    )
                }))
            }
            Self::Paged(p) => p.area.bounds(),
        }
    }
    pub fn query(
        &self,
        min: [f64; 2],
        max: [f64; 2],
        limit: usize,
        mut visitor: impl FnMut(ChunkCoord),
    ) {
        match self {
            Self::Paged(p) => p.area.query(min, max, limit, visitor),
            Self::Full(t) => {
                let side = t.desc().cell_size * 256.;
                for &c in t
                    .desc()
                    .chunks
                    .iter()
                    .filter(|c| {
                        let (x, z) = (f64::from(c.x) * side, f64::from(c.z) * side);
                        x <= max[0] && z <= max[1] && x + side >= min[0] && z + side >= min[1]
                    })
                    .take(limit)
                {
                    visitor(c);
                }
            }
        }
    }
    pub fn promote(&mut self, assets: &Path, manifest: &str) -> Result<(), String> {
        let Self::Full(t) = self else { return Ok(()) };
        let mut writer = VersionWriter::new(assets, manifest, t.desc().clone())?;
        for (_, chunk) in t.chunks() {
            writer.push(chunk)?;
        }
        *self = Self::Paged(Arc::new(writer.finish()?));
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Delta(BTreeMap<ChunkCoord, Arc<Record>>);

impl Delta {
    /// Generation or creation history can restore an eager terrain after
    /// a transient topology change promoted the original to pages.
    pub(super) fn decode(&self) -> Result<Vec<TerrainChunk>, String> {
        self.0
            .iter()
            .map(|(&coord, record)| {
                TerrainChunk::decode(&record.bytes()?, coord).map_err(|e| e.to_string())
            })
            .collect()
    }
}

impl Pages {
    pub fn delta(&self, coords: &BTreeSet<ChunkCoord>) -> Delta {
        Delta(
            coords
                .iter()
                .map(|&c| {
                    (
                        c,
                        self.known(c)
                            .expect("a successful dab pins every affected version"),
                    )
                })
                .collect(),
        )
    }
    pub fn apply_delta(&self, delta: &Delta) -> Result<Self, String> {
        for (&c, record) in &delta.0 {
            if !self.contains(c) {
                return Err(format!("missing terrain chunk {c}"));
            }
            // Verify the private bytes even if the decoded value is still resident.
            record.bytes()?;
            for n in self.area.neighbors(c) {
                let other = match delta.0.get(&n) {
                    Some(r) => r.clone(),
                    None => self.record(n)?,
                };
                record
                    .seams
                    .validate(&other.seams)
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut result = self.clone();
        result.queries = Arc::default();
        result
            .edits
            .extend(delta.0.iter().map(|(&c, r)| (c, Some(r.clone()))));
        Ok(result)
    }
    /// Publish only the changed branches into a new pinned base. Saved and
    /// retained versions can still disagree on the same coordinate.
    pub(super) fn accept_edits(pages: &mut Arc<Self>) {
        if pages.edits.is_empty() {
            return;
        }
        let pages = Arc::make_mut(pages);
        // Queued picks use a Weak to the previous Arc. Never inherit their
        // pending flags when the previous owner can disappear.
        pages.queries = Arc::default();
        let mut records = pages
            .sources
            .index
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .records
            .clone();
        for (coord, record) in std::mem::take(&mut pages.edits) {
            if let Some(record) = record {
                records.insert(coord, record);
            } else {
                records.remove(&coord);
            }
        }
        let manifest = pages
            .sources
            .manifest
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        pages.sources = Arc::new(Sources {
            manifest: std::sync::RwLock::new(manifest),
            index: Mutex::new(SourceIndex {
                records,
                ..Default::default()
            }),
            file: OnceLock::new(),
        });
    }

    pub(super) fn saved_fingerprint(&self, c: ChunkCoord) -> Option<WriteFingerprint> {
        self.known(c).map(|r| r.fingerprint().clone())
    }
    pub fn rewrite(
        &self,
        manifest: &str,
        change: impl Fn(&mut Terrain) -> Result<(), engine_terrain::TerrainError>,
    ) -> Result<Self, String> {
        self.rewrite_with_progress(manifest, change, |_| Ok(()))
    }
    pub fn rewrite_with_progress(
        &self,
        manifest: &str,
        change: impl Fn(&mut Terrain) -> Result<(), engine_terrain::TerrainError>,
        mut progress: impl FnMut(f32) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut empty = Terrain::new(header(self.desc())).map_err(|e| e.to_string())?;
        change(&mut empty).map_err(|e| e.to_string())?;
        let mut desc = empty.desc().clone();
        desc.chunks.clone_from(&self.desc().chunks);
        ensure_space(
            &self.assets,
            (desc.chunks.len() as u64).saturating_mul(819_200),
        )?;
        let mut writer = VersionWriter::new(&self.assets, manifest, desc)?;
        writer.share_cache(self);
        for (i, &c) in self.desc().chunks.iter().enumerate() {
            progress(i as f32 / self.desc().chunks.len() as f32)?;
            let mut desc = header(self.desc());
            desc.chunks.push(c);
            let mut t = Terrain::from_parts(desc, vec![(*self.read(c)?).clone()])
                .map_err(|e| e.to_string())?;
            change(&mut t).map_err(|e| e.to_string())?;
            writer.push(t.chunk(c).unwrap())?;
        }
        writer.finish()
    }
}
