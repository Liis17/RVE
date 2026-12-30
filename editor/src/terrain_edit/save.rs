//! The journal contains names only. Prepare one encoded file at a time and retain
//! just its fingerprint until the transaction has either committed or rolled back.
use super::*;
use engine_terrain::{FarRegionCoord, MAX_FAR_CHUNKS, TerrainError};
use std::sync::atomic::AtomicU8;

const PREPARING: u8 = 0;
const CANCELLED: u8 = 1;
const COMMITTING: u8 = 2;

#[derive(Default)]
pub(crate) struct SaveControl {
    state: AtomicU8,
    done: AtomicU64,
    total: AtomicU64,
    request: Option<Arc<engine_mcp::ToolCall>>,
}
impl SaveControl {
    pub fn new(request: Option<Arc<engine_mcp::ToolCall>>) -> Self {
        Self {
            request,
            ..Default::default()
        }
    }
    pub fn cancel(&self) -> bool {
        self.state
            .compare_exchange(PREPARING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub fn committing(&self) -> bool {
        self.state.load(Ordering::Acquire) == COMMITTING
    }
    pub fn progress(&self) -> f32 {
        (self.done.load(Ordering::Relaxed) as f32
            / self.total.load(Ordering::Relaxed).max(1) as f32)
            .min(1.)
    }
    pub(super) fn check(&self) -> Result<(), String> {
        if self.request.as_ref().is_some_and(|r| r.is_abandoned()) {
            self.cancel();
        }
        if self.state.load(Ordering::Acquire) == CANCELLED {
            return Err("terrain Save cancelled before commit".into());
        }
        Ok(())
    }
    pub(super) fn step(&self) -> Result<(), String> {
        self.check()?;
        self.done.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    pub(crate) fn commit(&self) -> Result<(), String> {
        self.check()?;
        match self.state.compare_exchange(
            PREPARING,
            COMMITTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) | Err(COMMITTING) => Ok(()),
            _ => Err("terrain Save cancelled before commit".into()),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Disk {
    pub(super) manifest: Option<WriteFingerprint>,
    known: Arc<BTreeMap<ChunkCoord, WriteFingerprint>>,
    pub original: Option<Arc<Pages>>,
    /// None means that a whole version was replaced.
    pub(super) changed: Option<imbl::OrdSet<ChunkCoord>>,
    pub(super) manifest_changed: bool,
    verified: bool,
}
impl Disk {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn loaded(source: &str) -> Self {
        Self {
            manifest: Some(WriteFingerprint::new(source.as_bytes())),
            changed: Some(Default::default()),
            ..Default::default()
        }
    }
    pub fn mark(&mut self, coords: impl IntoIterator<Item = ChunkCoord>) {
        if let Some(set) = &mut self.changed {
            set.extend(coords);
        }
    }
    pub fn all(&mut self) {
        self.manifest_changed = true;
        self.changed = None;
    }
    pub fn remember(&mut self, c: ChunkCoord, bytes: &[u8]) {
        Arc::make_mut(&mut self.known).insert(c, WriteFingerprint::new(bytes));
    }
    pub fn fingerprint(&self, c: ChunkCoord) -> Option<WriteFingerprint> {
        self.known
            .get(&c)
            .cloned()
            .or_else(|| self.original.as_ref()?.saved_fingerprint(c))
    }
    fn requested(&self, c: ChunkCoord) -> bool {
        self.changed.as_ref().is_none_or(|set| set.contains(&c))
    }
    pub(super) fn accepted(
        &mut self,
        entry: &EditorTerrain,
        expected: &imbl::OrdMap<String, Option<WriteFingerprint>>,
    ) {
        let key = entry.path.trim_start_matches('/');
        if let Some(f) = expected.get(key) {
            self.manifest = f.clone();
        }
        self.changed = Some(Default::default());
        self.manifest_changed = false;
        self.verified = true;
        let previous = std::mem::replace(&mut self.original, entry.pages().cloned());
        if self.original.is_some() {
            self.known = Arc::default();
        } else {
            let path = VirtualPath::parse(key).unwrap();
            let map = Arc::make_mut(&mut self.known);
            map.retain(|c, _| entry.data().contains(*c));
            for &c in &entry.desc().chunks {
                let p = chunk_name(&path, c).unwrap();
                if let Some(Some(f)) = expected.get(&p) {
                    map.insert(c, f.clone());
                } else if let Some(f) = previous.as_ref().and_then(|old| old.saved_fingerprint(c)) {
                    // A generated small version can reuse a former paged source.
                    map.insert(c, f);
                }
            }
        }
    }
}

fn chunk_name(path: &VirtualPath, c: ChunkCoord) -> Result<String, String> {
    TerrainDesc::chunk_path(path, c)
        .map(|p| p.as_str().trim_start_matches('/').to_owned())
        .map_err(|e| e.to_string())
}
fn region_name(path: &VirtualPath, r: FarRegionCoord) -> Result<String, String> {
    TerrainDesc::far_region_path(path, r)
        .map(|p| p.as_str().trim_start_matches('/').to_owned())
        .map_err(|e| e.to_string())
}

#[derive(Clone)]
pub(super) enum Payload {
    Bytes(Vec<u8>),
    Chunk(TerrainData, ChunkCoord),
    Legacy(
        TerrainData,
        BTreeMap<ChunkCoord, TerrainFarSource>,
        VirtualPath,
    ),
    Region(Arc<Pages>, FarRegionCoord),
}
impl Payload {
    pub fn encode(&self, root: &Path, control: &SaveControl) -> Result<Vec<u8>, String> {
        match self {
            Self::Bytes(bytes) => Ok(bytes.clone()),
            Self::Chunk(TerrainData::Paged(p), c) => p.record(*c)?.bytes(),
            Self::Chunk(TerrainData::Full(t), c) => {
                t.chunk(*c).unwrap().encode().map_err(|e| e.to_string())
            }
            Self::Legacy(data, sources, path) => {
                let previous = read_far(root, path);
                TerrainFar::from_sources(data.desc(), previous.as_ref(), sources, |c| {
                    control
                        .check()
                        .and_then(|_| data.read(c))
                        .map_err(TerrainError::InvalidChunkFile)
                })
                .and_then(|far| far.encode())
                .map_err(|e| e.to_string())
            }
            Self::Region(p, r) => p.region_bytes(*r, &|| control.check()),
        }
    }
    fn estimate(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            Self::Chunk(TerrainData::Paged(p), c) => {
                p.saved_fingerprint(*c).map_or(819_200, |f| f.len as u64)
            }
            Self::Chunk(..) => 819_200,
            Self::Legacy(_, sources, _) => sources.len() as u64 * 53_248 + 4096,
            Self::Region(p, r) => p.coverage.region_chunks(*r).len() as u64 * 53_248 + 4096,
        }
    }
}

impl Pages {
    pub fn region_bytes(
        &self,
        r: FarRegionCoord,
        check: &dyn Fn() -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        self.coverage
            .build_region(r, |c| {
                check().map_err(TerrainError::InvalidChunkFile)?;
                let record = self.record(c).map_err(TerrainError::InvalidChunkFile)?;
                let chunk = self.read(c).map_err(TerrainError::InvalidChunkFile)?;
                Ok(((*chunk).clone(), record.source.file_len))
            })
            .map_err(|e| e.to_string())
    }
    /// A complete checked source set is required before a derived region can
    /// be reused. The index alone cannot detect same-length replacements.
    fn stale_members(&self, r: FarRegionCoord, path: &Path) -> Option<Vec<ChunkCoord>> {
        use std::io::Read;
        let mut stale = Vec::new();
        let file = fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let range = self.coverage.region_prefix_range(r, len).ok()?;
        let mut bytes = Vec::new();
        file.take(len + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 != len {
            return None;
        }
        let index = self
            .coverage
            .decode_region_prefix(r, len, bytes.get(..range.end as usize)?)
            .ok()?;
        for e in index.entries() {
            let record = self.record(e.coord).ok()?;
            if record.source.file_len != e.file_len
                || record.source.content_hash != e.content_hash
                || record.heights != e.heights_hash
            {
                stale.push(e.coord);
            }
            index
                .decode_chunk(
                    e.coord,
                    bytes.get(e.range.start as usize..e.range.end as usize)?,
                )
                .ok()?;
        }
        Some(stale)
    }
}

pub(super) type SerializedChanges = (
    Vec<(String, Payload)>,
    Vec<String>,
    Arc<BTreeSet<ChunkCoord>>,
);

#[cfg(test)]
pub(super) fn serialized_changes(
    root: &Path,
    entry: &EditorTerrain,
) -> Result<SerializedChanges, String> {
    prepare(root, entry, &SaveControl::default())
}

fn prepare(
    root: &Path,
    entry: &EditorTerrain,
    control: &SaveControl,
) -> Result<SerializedChanges, String> {
    let path = VirtualPath::parse(&entry.path).map_err(|e| e.to_string())?;
    let manifest = path.as_str().trim_start_matches('/').to_owned();
    // Only topology edits can change the set of manifest coordinates. A
    // brush, material change or generator settings edit shares the old set.
    let same_members = entry.disk_chunks.len() == entry.desc().chunks.len()
        && entry.disk.changed.as_ref().is_some_and(|set| {
            set.iter()
                .all(|c| entry.disk_chunks.contains(c) == entry.data().contains(*c))
        });
    let current = if same_members {
        entry.disk_chunks.clone()
    } else {
        Arc::new(entry.desc().chunks.iter().copied().collect())
    };
    let mut writes = Vec::new();
    let mut deletes = BTreeSet::new();
    let mut changed = BTreeSet::new();
    let mut sources = BTreeMap::new();
    let legacy = current.len() <= MAX_FAR_CHUNKS;
    let cold = entry.pages().is_some() && !entry.disk.verified;
    if entry.dirty || entry.far_outdated || cold {
        let old_legacy = entry.disk_chunks.len() <= MAX_FAR_CHUNKS;
        // A legacy file stores all sources. Transitions, full replacement and
        // a lost disk proof also require a complete pass. Otherwise the delta
        // is sufficient for both additions and removals.
        let local = entry
            .disk
            .changed
            .as_ref()
            .filter(|_| !legacy && !old_legacy && entry.disk.verified && !entry.far_outdated);
        let candidates: Box<dyn Iterator<Item = &ChunkCoord>> = match local {
            Some(coords) => Box::new(coords.iter().filter(|c| current.contains(*c))),
            None => Box::new(current.iter()),
        };
        for &c in candidates {
            control.step()?;
            let requested =
                entry.dirty && (entry.disk.requested(c) || !entry.disk_chunks.contains(&c));
            let source = if let Some(p) = entry.pages() {
                let record = p.record(c)?;
                if requested && entry.disk.fingerprint(c).as_ref() != Some(record.fingerprint()) {
                    changed.insert(c);
                }
                record.source
            } else {
                let chunk = entry.small().unwrap().chunk(c).unwrap();
                let previous = entry.disk.fingerprint(c);
                let file_len = if let Some(known) = previous.as_ref().filter(|_| !requested) {
                    known.len
                } else {
                    let bytes = chunk.encode().map_err(|e| e.to_string())?;
                    if requested && previous.as_ref() != Some(&WriteFingerprint::new(&bytes)) {
                        changed.insert(c);
                    }
                    bytes.len()
                };
                TerrainFarSource {
                    file_len: file_len as u64,
                    content_hash: chunk.content_hash(),
                }
            };
            if changed.contains(&c) {
                writes.push((
                    chunk_name(&path, c)?,
                    Payload::Chunk(entry.data().clone(), c),
                ));
            }
            if legacy {
                sources.insert(c, source);
            }
        }
        let removed: Box<dyn Iterator<Item = &ChunkCoord>> = match local {
            Some(coords) => Box::new(
                coords
                    .iter()
                    .filter(|c| entry.disk_chunks.contains(*c) && !current.contains(*c)),
            ),
            None => Box::new(entry.disk_chunks.difference(&current)),
        };
        for &c in removed {
            control.check()?;
            // Pin the old value before removing its only source.
            if let Some(old) = &entry.disk.original {
                old.record(c)?;
            }
            deletes.insert(chunk_name(&path, c)?);
            changed.insert(c);
        }
        let old_regions = || {
            entry
                .disk_chunks
                .iter()
                .copied()
                .map(FarRegionCoord::of)
                .collect::<BTreeSet<_>>()
        };
        let legacy_path = far_relative_path(&path)?;
        if legacy {
            let needs_legacy = entry.far_outdated
                || !old_legacy
                || !changed.is_empty()
                || !root.join(&legacy_path).is_file()
                || (cold
                    && !read_far(root, &path).is_some_and(|far| {
                        far.is_current(entry.desc(), |c| sources.get(&c).map(|s| s.file_len))
                            && sources.iter().all(|(c, s)| {
                                far.chunk(*c)
                                    .is_some_and(|f| *f.content_hash() == s.content_hash)
                            })
                    }));
            if needs_legacy {
                writes.push((
                    legacy_path,
                    Payload::Legacy(entry.data().clone(), sources, path.clone()),
                ));
            }
            for r in old_regions() {
                let name = region_name(&path, r)?;
                if root.join(&name).is_file() {
                    deletes.insert(name);
                }
            }
        } else {
            let pages = entry.pages().ok_or("large terrain needs a paged source")?;
            let coverage = &pages.coverage;
            if root.join(&legacy_path).is_file() {
                deletes.insert(legacy_path);
            }
            let mut affected = BTreeSet::new();
            for c in changed {
                affected.extend(coverage.affected_regions(c));
            }
            if local.is_none() {
                for r in old_regions() {
                    if coverage.region_chunks(r).is_empty() {
                        affected.insert(r);
                    }
                }
                if old_legacy || entry.far_outdated || cold {
                    for (r, members) in coverage.regions() {
                        control.check()?;
                        if old_legacy || entry.far_outdated {
                            affected.insert(r);
                        } else {
                            // A different changed member on the opposite edge
                            // may independently invalidate its adjacent halo.
                            let file = checked_target(root, &region_name(&path, r)?)?;
                            let stale = pages.stale_members(r, &file);
                            for &c in stale.as_deref().unwrap_or(members) {
                                affected.extend(coverage.affected_regions(c));
                            }
                        }
                    }
                }
            }
            for r in affected {
                let name = region_name(&path, r)?;
                if !coverage.region_chunks(r).is_empty() {
                    writes.push((name, Payload::Region(pages.clone(), r)));
                } else if root.join(&name).is_file() {
                    deletes.insert(name);
                }
            }
        }
    }
    if entry.dirty
        && (entry.disk.manifest.is_none() || entry.disk.manifest_changed || !same_members)
    {
        writes.push((
            manifest,
            Payload::Bytes(
                entry
                    .desc()
                    .to_toml()
                    .map_err(|e| e.to_string())?
                    .into_bytes(),
            ),
        ));
    }
    if entry.dirty {
        writes.extend(entry.created_files.iter().map(|(p, b)| {
            (
                p.trim_start_matches('/').to_owned(),
                Payload::Bytes(b.clone()),
            )
        }));
    }
    if entry.generator_is_dirty() {
        match &entry.generator {
            GeneratorState::Missing => {
                deletes.insert(generator_path(&entry.path));
            }
            GeneratorState::Loaded(settings) => writes.push((
                generator_path(&entry.path),
                Payload::Bytes(settings.to_toml()?.into_bytes()),
            )),
            GeneratorState::Invalid(_) => {}
        }
    }
    Ok((writes, deletes.into_iter().collect(), current))
}

impl EditorTerrain {
    pub(crate) fn recheck_sources(&mut self) {
        self.disk.verified = false;
        if self.pages().is_none() {
            self.far_outdated = true;
        }
    }

    pub(crate) fn needs_save(&self) -> bool {
        self.is_dirty() || self.far_outdated || (self.pages().is_some() && !self.disk.verified)
    }
    pub(super) fn matches_disk(&self, root: &Path) -> bool {
        self.check_disk(root, &SaveControl::default()).is_ok()
    }
    fn check_disk(&self, root: &Path, control: &SaveControl) -> Result<(), String> {
        let name = self.path.trim_start_matches('/');
        if !expected_write_matches(&self.disk.manifest, &checked_target(root, name)?) {
            return Err(format!(
                "{name}: terrain manifest changed externally during Save"
            ));
        }
        let path = VirtualPath::parse(&self.path).map_err(|e| e.to_string())?;
        // A directory event may be the only notification for an external
        // file at a newly added coordinate. It is not in disk_chunks yet.
        if self.dirty {
            let check_new = |&c: &ChunkCoord| -> Result<(), String> {
                control.check()?;
                if !self.disk_chunks.contains(&c) && self.data().contains(c) {
                    let target = chunk_name(&path, c)?;
                    if !expected_write_matches(&None, &checked_target(root, &target)?) {
                        return Err(format!("{target}: terrain target added externally"));
                    }
                }
                Ok(())
            };
            match &self.disk.changed {
                Some(changed) => changed.iter().try_for_each(check_new)?,
                None => self.desc().chunks.iter().try_for_each(check_new)?,
            }
        }
        for &c in self.disk_chunks.iter() {
            control.check()?;
            let Some(expected) = self.disk.fingerprint(c) else {
                let old = self
                    .disk
                    .original
                    .as_ref()
                    .ok_or_else(|| format!("{name}: unverified source {c}"))?;
                old.record(c)?;
                continue;
            };
            let source = chunk_name(&path, c)?;
            if !expected_write_matches(&Some(expected), &checked_target(root, &source)?) {
                return Err(format!(
                    "{source}: terrain source changed externally during Save"
                ));
            }
        }
        Ok(())
    }
}

impl EditorTerrains {
    pub fn accept_save(&mut self, mut saved: Self) -> Result<(), String> {
        if self.registry_id != saved.registry_id
            || self.entries.len() != saved.entries.len()
            || self.entries.iter().any(|(slot, e)| {
                saved
                    .entries
                    .get(slot)
                    .is_none_or(|s| s.revision != e.revision || s.path != e.path)
            })
        {
            return Err("terrain document changed during Save".into());
        }
        self.root = saved.root.take();
        self.expected_writes = saved.expected_writes;
        self.expected_temporary = saved.expected_temporary;
        for (slot, s) in saved.entries {
            let entry = self.entries.get_mut(&slot).unwrap();
            entry.disk = s.disk;
            entry.disk_chunks = s.disk_chunks;
            entry.terrain = s.terrain;
            entry.dirty = s.dirty;
            entry.far_outdated = s.far_outdated;
            entry.created_files = s.created_files;
            entry.saved_generator = s.saved_generator;
        }
        Ok(())
    }
    pub fn save_dirty(&mut self, root: &Path) -> Result<(), String> {
        self.save_controlled(root, Arc::default())
    }
    pub fn save_controlled(
        &mut self,
        root: &Path,
        control: Arc<SaveControl>,
    ) -> Result<(), String> {
        self.root = Some(Arc::new(root.to_owned()));
        let dirty: Vec<_> = self
            .iter()
            .filter(|e| e.needs_save())
            .map(EditorTerrain::slot)
            .collect();
        let total = dirty
            .iter()
            .map(|s| self.entries[s].desc().chunks.len() as u64 * 3 + 2)
            .sum::<u64>();
        control.total.store(total, Ordering::Relaxed);
        // Transaction-specific names never recur. Keep only the most recent
        // batch, delayed directory events are reconciled against the sources.
        if !dirty.is_empty() {
            self.expected_temporary = Arc::default();
        }
        for slot in dirty {
            control.check()?;
            let entry = self.entries.get_mut(&slot).unwrap();
            if entry.desc().chunks.len() > EAGER {
                entry.terrain.promote(root, &entry.path)?;
            }
            let (writes, deletes, current) = prepare(root, entry, &control)?;
            if entry.disk.manifest.is_some() && !entry.disk.verified {
                entry.check_disk(root, &control)?;
            }
            if !writes.is_empty() || !deletes.is_empty() {
                let needed = writes.iter().fold(0_u64, |n, (path, payload)| {
                    n.saturating_add(
                        payload
                            .estimate()
                            .saturating_add(8192 + path.len() as u64 * 6),
                    )
                });
                pages::ensure_space(root, needed)?;
                let mut ops = FileOps::new(None);
                ops.control = control.clone();
                let manifest = VirtualPath::parse(&entry.path).map_err(|e| e.to_string())?;
                if let Some(fp) = &entry.disk.manifest {
                    ops.guards.insert(
                        entry.path.trim_start_matches('/').to_owned(),
                        Some(fp.clone()),
                    );
                }
                let mut guarded = BTreeSet::new();
                if let Some(coords) = &entry.disk.changed {
                    guarded.extend(coords.iter().copied());
                    // Rebuilding a region also consumes unchanged sources on
                    // the opposite edge and in its one-chunk halo.
                    for (_, payload) in &writes {
                        if let Payload::Region(pages, r) = payload {
                            for &c in pages.coverage.region_chunks(*r) {
                                guarded.insert(c);
                                guarded.extend(pages.area.neighbors(c));
                            }
                        }
                    }
                } else {
                    guarded.extend(entry.disk_chunks.iter().copied());
                }
                for c in guarded {
                    if entry.disk_chunks.contains(&c) {
                        let fp = entry
                            .disk
                            .fingerprint(c)
                            .ok_or_else(|| format!("{}: unverified source {c}", entry.path()))?;
                        ops.guards.insert(chunk_name(&manifest, c)?, Some(fp));
                    }
                }
                for (name, payload) in &writes {
                    if matches!(payload, Payload::Chunk(..))
                        || entry.created_files.contains_key(name)
                        || name == entry.path.trim_start_matches('/')
                    {
                        // Existing sources have a disk guard above. Every new
                        // authoring target must be absent, even on a retry.
                        ops.guards.entry(name.clone()).or_insert(None);
                    }
                }
                if entry.generator_is_dirty() {
                    let path = generator_path(&entry.path);
                    let file = checked_target(root, &path)?;
                    if load_generator(root, &entry.path) != entry.saved_generator {
                        return Err(format!(
                            "{path}: generator source changed externally during Save"
                        ));
                    }
                    let fp = fs::read(&file).ok().map(|b| WriteFingerprint::new(&b));
                    ops.guards.insert(path, fp);
                }
                let journal = journal_path(&entry.path)?;
                // Temporary names are expected only while absent. A failed
                // transaction (including rollback) leaves prior target proofs
                // intact. Never infer ownership by reading a failed target.
                let mut auxiliary = Vec::new();
                let result = write_transaction_with_ops(
                    root,
                    &journal,
                    writes,
                    &deletes,
                    &mut ops,
                    &mut auxiliary,
                );
                for path in auxiliary {
                    if is_save_temporary(&path) {
                        Arc::make_mut(&mut self.expected_temporary).insert(path);
                    } else {
                        // The journal and commit marker have stable names.
                        self.expected_writes.insert(path, None);
                    }
                }
                result.map_err(|error| format!("{}: {error}", entry.path))?;
                self.expected_writes
                    .extend(deletes.into_iter().map(|p| (p, None)));
                self.expected_writes
                    .extend(ops.fingerprints.into_iter().map(|(p, f)| (p, Some(f))));
            }
            if let TerrainData::Paged(pages) = &mut entry.terrain {
                Pages::accept_edits(pages);
            }
            let mut disk = std::mem::take(&mut entry.disk);
            disk.accepted(entry, &self.expected_writes);
            entry.disk = disk;
            entry.disk_chunks = current;
            entry.dirty = false;
            entry.far_outdated = false;
            entry.saved_generator = entry.generator.clone();
            entry.created_files.clear();
        }
        control.done.store(total, Ordering::Relaxed);
        control.check()
    }
}
