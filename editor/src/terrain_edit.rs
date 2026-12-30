//! Terrain data owned by the open editor scene and its transactional file persistence.

pub(crate) mod pages;
mod picking;
mod save;
#[cfg(test)]
pub(crate) mod streaming_tests;
use crate::asset_watch::AssetChanges;
use crate::assets_fs::checked_target;
use engine_files::VirtualPath;
use engine_scene::SceneDocument;
use engine_terrain::{
    ChunkCoord, Terrain, TerrainChunk, TerrainDesc, TerrainFar, TerrainFarSource,
};
use engine_terrain_gen::GeneratorSettings;
pub(crate) use pages::TerrainData;
use pages::{EAGER, Pages};
pub(crate) use save::SaveControl;
#[cfg(test)]
use save::serialized_changes;
use save::{Disk, Payload};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WriteFingerprint {
    len: usize,
    hash: blake3::Hash,
}
impl WriteFingerprint {
    fn new(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len(),
            hash: blake3::hash(bytes),
        }
    }
}

const SAVE_JOURNAL: &str = ".save-journal";

// Detached retirement owns CPU data only. A destructor panic must not be lost.
pub(crate) fn release_generated_data<T: Send + 'static>(data: T) {
    std::thread::spawn(move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(data))).is_err() {
            std::process::abort();
        }
    });
}
pub(crate) const LEGACY_GPU_SLOTS: usize = 1024;
static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn grey_albedo_png() -> Result<Vec<u8>, String> {
    const SIZE: u32 = 256;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let value = if x % 32 == 0 || y % 32 == 0 { 96 } else { 128 };
            rgba.extend_from_slice(&[value, value, value, 255]);
        }
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, SIZE, SIZE);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        writer
            .write_image_data(&rgba)
            .map_err(|error| error.to_string())?;
    }
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum GeneratorState {
    #[default]
    Missing,
    Loaded(GeneratorSettings),
    Invalid(String),
}

impl GeneratorState {
    pub fn settings(&self) -> Result<GeneratorSettings, String> {
        match self {
            Self::Missing => Ok(GeneratorSettings::default()),
            Self::Loaded(settings) => Ok(settings.clone()),
            Self::Invalid(error) => Err(error.clone()),
        }
    }
}

pub fn generator_path(path: &str) -> String {
    Path::new(path)
        .with_extension("rveterraingen")
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_owned()
}

fn load_generator(root: &Path, path: &str) -> GeneratorState {
    let path = generator_path(path);
    match fs::read_to_string(root.join(&path)) {
        Ok(text) => match GeneratorSettings::from_toml(&text) {
            Ok(settings) => GeneratorState::Loaded(settings),
            Err(error) => GeneratorState::Invalid(format!("{path}: {error}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => GeneratorState::Missing,
        Err(error) => GeneratorState::Invalid(format!("{path}: {error}")),
    }
}

pub(crate) fn remap_generator(
    state: &mut GeneratorState,
    remap: &crate::asset_refs::PathRemap,
) -> bool {
    let GeneratorState::Loaded(settings) = state else {
        return false;
    };
    let heightmap = match &mut settings.base {
        engine_terrain_gen::BaseSettings::Heightmap(base) => Some(&mut base.path),
        _ => None,
    };
    let geo = settings.geo.as_mut().map(|geo| &mut geo.path);
    let mut changed = false;
    for path in heightmap.into_iter().chain(geo) {
        if let Some(mapped) = remap.map_asset_path(path.as_str()) {
            *path = VirtualPath::parse(&mapped).expect("remapped virtual path");
            changed = true;
        }
    }
    changed
}

/// Immutable encoded chunks; manifests stay separate so reference remaps need no decoding.
#[derive(Debug)]
pub enum TerrainSnapshot {
    Memory(Vec<(ChunkCoord, Vec<u8>)>),
    Disk { pages: Arc<Pages>, bytes: usize },
}

impl TerrainSnapshot {
    pub fn capture(terrain: &Terrain) -> Result<Arc<Self>, String> {
        let chunks = terrain.chunks().collect::<Vec<_>>();
        Ok(Arc::new(Self::Memory(parallel_map(
            &chunks,
            |(coord, chunk)| Ok((**coord, chunk.encode().map_err(|e| e.to_string())?)),
        )?)))
    }

    pub fn capture_data(
        data: &TerrainData,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Arc<Self>, String> {
        match data {
            TerrainData::Full(t) => Self::capture(t),
            TerrainData::Paged(pages) => Ok(Arc::new(Self::Disk {
                pages: pages.clone(),
                bytes: pages.pin(cancel)?,
            })),
        }
    }
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Memory(records) => records.iter().map(|(_, bytes)| bytes.len()).sum(),
            Self::Disk { bytes, .. } => *bytes,
        }
    }
    fn restore(&self, desc: TerrainDesc) -> Result<TerrainData, String> {
        match self {
            Self::Memory(records) => {
                let chunks = parallel_map(records, |(coord, bytes)| {
                    TerrainChunk::decode(bytes, *coord).map_err(|e| e.to_string())
                })?;
                Terrain::from_parts(desc, chunks)
                    .map(Into::into)
                    .map_err(|e| e.to_string())
            }
            Self::Disk { pages, .. } => {
                for &c in &desc.chunks {
                    pages.record(c)?.bytes()?;
                }
                let result = TerrainData::Paged(pages.clone());
                if &desc == pages.desc() {
                    Ok(result)
                } else {
                    result.with_desc(desc)
                }
            }
        }
    }
}

fn parallel_map<T: Sync, U: Send>(
    items: &[T],
    f: impl Fn(&T) -> Result<U, String> + Sync,
) -> Result<Vec<U>, String> {
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(16);
    let size = items.len().div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        let handles = items
            .chunks(size)
            .map(|part| {
                let f = &f;
                scope.spawn(move || part.iter().map(f).collect::<Result<Vec<_>, _>>())
            })
            .collect::<Vec<_>>();
        let mut result = Vec::with_capacity(items.len());
        for handle in handles {
            result.extend(
                handle
                    .join()
                    .map_err(|_| "terrain worker panicked".to_owned())??,
            );
        }
        Ok(result)
    })
}

#[derive(Clone, Debug)]
pub enum TerrainEdit {
    Generate {
        slot: u64,
        before_manifest: TerrainDesc,
        after_manifest: TerrainDesc,
        before: Arc<TerrainSnapshot>,
        after: Arc<TerrainSnapshot>,
    },
    SetGenerator {
        slot: u64,
        before: GeneratorState,
        after: GeneratorState,
    },
    PagedStroke {
        slot: u64,
        before: pages::Delta,
        after: pages::Delta,
        changes: crate::terrain_brush::Changes,
    },
    Stroke {
        slot: u64,
        before: Vec<(ChunkCoord, Vec<u8>)>,
        after: Vec<(ChunkCoord, Vec<u8>)>,
        changes: crate::terrain_brush::Changes,
    },
    RemoveFoliageType {
        slot: u64,
        before: TerrainDesc,
        chunks: Vec<TerrainChunk>,
        type_id: u8,
    },
    CreateTerrain {
        entry: Box<EditorTerrain>,
    },
    AddChunk {
        slot: u64,
        coord: ChunkCoord,
    },
    RemoveChunk {
        slot: u64,
        chunk: TerrainChunk,
    },
    SetManifest {
        slot: u64,
        before: TerrainDesc,
        after: TerrainDesc,
    },
    #[allow(dead_code)]
    RemoveLayer {
        slot: u64,
        before: TerrainDesc,
        chunks: Vec<TerrainChunk>,
        layer_id: u8,
    },
}

impl TerrainEdit {
    pub fn slot(&self) -> u64 {
        match self {
            Self::Generate { slot, .. }
            | Self::SetGenerator { slot, .. }
            | Self::PagedStroke { slot, .. }
            | Self::Stroke { slot, .. }
            | Self::RemoveFoliageType { slot, .. }
            | Self::AddChunk { slot, .. }
            | Self::RemoveChunk { slot, .. }
            | Self::SetManifest { slot, .. }
            | Self::RemoveLayer { slot, .. } => *slot,
            Self::CreateTerrain { entry } => entry.slot,
        }
    }
}

/// Each live document owns its pending publication. A worker clone, an undo
/// checkpoint or a save snapshot must never cancel the live document on drop.
#[derive(Debug, Default)]
struct UploadOwner(engine_render::TerrainUploadGuard);
impl Clone for UploadOwner {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl Drop for UploadOwner {
    fn drop(&mut self) {
        self.0.invalidate();
    }
}

#[derive(Clone, Debug)]
pub struct EditorTerrain {
    upload: UploadOwner,
    slot: u64,
    path: String,
    terrain: TerrainData,
    dirty: bool,
    generator: GeneratorState,
    saved_generator: GeneratorState,
    revision: u64,
    generation_snapshot: Option<(u64, Arc<TerrainSnapshot>)>,
    render_error: Option<String>,
    disk_chunks: Arc<BTreeSet<ChunkCoord>>,
    disk: Disk,
    created_files: BTreeMap<String, Vec<u8>>,
    /// The derived far data file is missing or was not built from the chunk files on disk.
    far_outdated: bool,
    manifest_render_dirty: bool,
    changed_chunks: imbl::OrdSet<ChunkCoord>,
    brush_changes: SurfaceChanges,
}

/// A paged stroke pins its previous pages. An eager stroke already keeps
/// the touched chunks in Stroke::before, so retaining an Arc<Terrain> here
/// would copy the whole resource on the next dab.
pub(crate) struct StrokeCheckpoint {
    pub pages: Option<Arc<Pages>>,
    dirty: bool,
    disk_changes: Option<imbl::OrdSet<ChunkCoord>>,
    generation: Option<Arc<TerrainSnapshot>>,
    render_error: Option<String>,
    changed_chunks: imbl::OrdSet<ChunkCoord>,
    brush_changes: SurfaceChanges,
}

#[derive(Clone, Debug, Default)]
pub struct SurfaceChanges {
    pub heights: BTreeMap<ChunkCoord, engine_terrain::GridRect>,
    pub weights: BTreeMap<ChunkCoord, engine_terrain::GridRect>,
    pub foliage: BTreeMap<ChunkCoord, engine_terrain::GridRect>,
}

impl SurfaceChanges {
    fn merge(&mut self, changes: &crate::terrain_brush::Changes) {
        for (target, source) in [
            (&mut self.heights, &changes.heights),
            (&mut self.weights, &changes.weights),
            (&mut self.foliage, &changes.foliage),
        ] {
            for (&coord, &rect) in source {
                target
                    .entry(coord)
                    .and_modify(|r| {
                        r.min_x = r.min_x.min(rect.min_x);
                        r.min_z = r.min_z.min(rect.min_z);
                        r.max_x = r.max_x.max(rect.max_x);
                        r.max_z = r.max_z.max(rect.max_z);
                    })
                    .or_insert(rect);
            }
        }
    }
}

pub enum TerrainPublication<T> {
    Deferred,
    Published { resource: T, complete: bool },
}

impl EditorTerrain {
    pub(crate) fn remap_creation(
        &mut self,
        remap: &crate::asset_refs::PathRemap,
    ) -> Result<bool, String> {
        let Self {
            path,
            terrain,
            created_files,
            ..
        } = self;
        let mut changed = false;
        if let Some(mapped) = remap.map_asset_path(path) {
            *path = mapped;
            changed = true;
        }
        let mut desc = terrain.desc().clone();
        changed |= remap_terrain_desc_paths(&mut desc, remap);
        if desc != *terrain.desc() {
            *terrain = terrain.with_desc(desc)?;
            changed = true;
        }
        let mut remapped_files = BTreeMap::new();
        let mut files_changed = false;
        for (path, bytes) in std::mem::take(created_files) {
            let mapped = remap.map_asset_path(&path).unwrap_or_else(|| path.clone());
            files_changed |= mapped != path;
            let path = mapped;
            remapped_files.insert(path, bytes);
        }
        *created_files = remapped_files;
        changed |= files_changed;
        Ok(changed)
    }

    pub(crate) fn begin_upload(&mut self) -> engine_render::TerrainUploadGuard {
        self.upload = UploadOwner::default();
        self.upload.0.clone()
    }

    fn set_revision(&mut self, revision: u64) {
        self.upload = UploadOwner::default();
        self.revision = revision;
    }

    pub(crate) fn preview_entry(&self, terrain: Terrain, revision: u64) -> Self {
        let mut entry = self.clone();
        entry.terrain = terrain.into();
        entry.set_revision(revision);
        entry.render_error = None;
        entry
    }

    pub fn slot(&self) -> u64 {
        self.slot
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn stroke_checkpoint(&self) -> StrokeCheckpoint {
        StrokeCheckpoint {
            pages: self.pages().cloned(),
            dirty: self.dirty,
            disk_changes: self.disk.changed.clone(),
            generation: self.generation_snapshot(),
            render_error: self.render_error.clone(),
            changed_chunks: self.changed_chunks.clone(),
            brush_changes: self.brush_changes.clone(),
        }
    }

    pub fn generation_snapshot(&self) -> Option<Arc<TerrainSnapshot>> {
        self.generation_snapshot
            .as_ref()
            .filter(|(revision, _)| *revision == self.revision)
            .map(|(_, snapshot)| snapshot.clone())
    }

    pub fn data(&self) -> &TerrainData {
        &self.terrain
    }
    pub fn desc(&self) -> &TerrainDesc {
        self.terrain.desc()
    }
    pub fn pages(&self) -> Option<&Arc<Pages>> {
        self.terrain.pages()
    }
    pub fn small(&self) -> Option<&Terrain> {
        self.terrain.full().map(AsRef::as_ref)
    }
    #[cfg(test)]
    pub fn terrain_arc(&self) -> Arc<Terrain> {
        self.terrain.full().expect("eager fixture").clone()
    }
    #[cfg(test)]
    pub fn terrain(&self) -> &Terrain {
        self.small().expect("eager fixture")
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty || self.generator_is_dirty()
    }

    pub fn generator(&self) -> &GeneratorState {
        &self.generator
    }

    pub fn generator_is_dirty(&self) -> bool {
        self.generator != self.saved_generator
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn manifest_render_dirty(&self) -> bool {
        self.manifest_render_dirty
    }

    pub fn brush_changes(&self) -> &SurfaceChanges {
        &self.brush_changes
    }

    pub fn supports_surface_brushes(&self) -> bool {
        !self.desc().chunks.is_empty()
    }

    pub fn changed_chunks(&self) -> &imbl::OrdSet<ChunkCoord> {
        &self.changed_chunks
    }

    pub fn created_file(&self, relative_path: &str) -> Option<&[u8]> {
        self.created_files
            .get(relative_path.trim_start_matches('/'))
            .map(Vec::as_slice)
    }

    pub fn render_error(&self) -> Option<&str> {
        self.render_error.as_deref()
    }

    pub fn retry_render(&mut self) {
        if let Some(p) = self.pages() {
            p.retry_queries();
        }
        self.render_error = None;
    }

    pub fn sync_render<T, E: std::fmt::Display>(
        &mut self,
        gpu_revision: Option<u64>,
        publish: impl FnOnce(&Self) -> Result<TerrainPublication<T>, E>,
    ) -> Result<Option<T>, E> {
        if self.render_error.is_some()
            || (!self.manifest_render_dirty
                && self.changed_chunks.is_empty()
                && gpu_revision.is_some())
        {
            return Ok(None);
        }
        let outcome = publish(self).inspect_err(|error| {
            // A failed dependency reload removes the upload but keeps the old GPU resource.
            // Retry must still replace it even if the manifest itself did not change.
            self.manifest_render_dirty |= gpu_revision.is_none();
            self.render_error = Some(error.to_string());
        })?;
        let TerrainPublication::Published { resource, complete } = outcome else {
            return Ok(None);
        };
        if !complete {
            return Ok(Some(resource));
        }
        self.manifest_render_dirty = false;
        self.changed_chunks.clear();
        self.brush_changes.heights.clear();
        self.brush_changes.weights.clear();
        self.brush_changes.foliage.clear();
        Ok(Some(resource))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct TerrainRegistryId(u64);

impl Default for TerrainRegistryId {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Default)]
pub struct EditorTerrains {
    pub(crate) registry_id: TerrainRegistryId,
    entries: BTreeMap<u64, EditorTerrain>,
    by_path: HashMap<String, u64>,
    expected_writes: imbl::OrdMap<String, Option<WriteFingerprint>>,
    expected_temporary: Arc<BTreeSet<String>>,
    root: Option<Arc<PathBuf>>,
    next_slot: u64,
    next_revision: u64,
}

fn is_save_temporary(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.contains(".save-tmp-") || name.contains(".save-bak-"))
}

impl EditorTerrains {
    pub fn load_for_document(
        document: &SceneDocument,
        assets_root: &Path,
    ) -> Result<(Self, Vec<String>), String> {
        let paths = document
            .objects
            .iter()
            .filter_map(|object| object.terrain.as_ref())
            .map(|terrain| terrain.terrain.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let mut result = Self {
            root: Some(Arc::new(assets_root.to_owned())),
            ..Self::default()
        };
        let mut warnings = Vec::new();
        for path in paths {
            let slot = result.next_slot;
            let (mut entry, recovered) = load_entry(assets_root, &path, slot)?;
            if recovered {
                warnings.push(format!("{}: восстановлен незавершённый Save тирейна", path));
            }
            if let GeneratorState::Invalid(error) = &entry.generator {
                warnings.push(error.clone());
            }
            entry.set_revision(result.allocate_revision());
            result.by_path.insert(path, entry.slot);
            result.entries.insert(entry.slot, entry);
            result.next_slot += 1;
        }
        Ok((result, warnings))
    }

    pub fn reload_for_document(
        &self,
        document: &SceneDocument,
        assets_root: &Path,
    ) -> Result<(Self, Vec<String>), String> {
        let paths = document
            .objects
            .iter()
            .filter_map(|object| object.terrain.as_ref())
            .map(|terrain| terrain.terrain.as_str().to_owned())
            .collect::<BTreeSet<_>>();
        let mut result = Self {
            registry_id: self.registry_id,
            root: Some(Arc::new(assets_root.to_owned())),
            expected_writes: self.expected_writes.clone(),
            expected_temporary: self.expected_temporary.clone(),
            next_slot: self.next_slot,
            next_revision: self.next_revision,
            ..Self::default()
        };
        let mut warnings = Vec::new();
        for path in paths {
            let previous = self
                .by_path
                .get(&path)
                .and_then(|slot| self.entries.get(slot));
            let slot = previous.map_or_else(
                || {
                    let slot = result.next_slot;
                    result.next_slot = result.next_slot.saturating_add(1);
                    slot
                },
                EditorTerrain::slot,
            );
            let (mut entry, recovered) = load_entry(assets_root, &path, slot)?;
            if recovered {
                warnings.push(format!("{}: восстановлен незавершённый Save тирейна", path));
            }
            if let GeneratorState::Invalid(error) = &entry.generator {
                warnings.push(error.clone());
            }
            entry.set_revision(result.allocate_revision());
            entry.dirty = false;
            result.by_path.insert(path, slot);
            result.entries.insert(slot, entry);
        }
        Ok((result, warnings))
    }

    pub fn iter(&self) -> impl Iterator<Item = &EditorTerrain> {
        self.entries.values()
    }

    pub fn is_dirty(&self) -> bool {
        self.iter().any(EditorTerrain::is_dirty)
    }

    #[allow(dead_code)]
    pub fn by_path(&self, path: &str) -> Option<&EditorTerrain> {
        let slot = self.by_path.get(path)?;
        self.entries.get(slot)
    }

    pub fn by_slot(&self, slot: u64) -> Option<&EditorTerrain> {
        self.entries.get(&slot)
    }

    pub fn bind_root(&mut self, root: &Path) {
        self.root.get_or_insert_with(|| Arc::new(root.to_owned()));
    }
    pub fn load_path(&mut self, assets_root: &Path, path: &str) -> Result<u64, String> {
        if let Some(slot) = self.by_path.get(path) {
            return Ok(*slot);
        }
        let slot = self.next_slot;
        let (mut entry, _) = load_entry(assets_root, path, slot)?;
        self.root = Some(Arc::new(assets_root.to_owned()));
        entry.set_revision(self.allocate_revision());
        let slot = entry.slot;
        self.by_path.insert(path.to_owned(), slot);
        self.entries.insert(slot, entry);
        self.next_slot = self.next_slot.saturating_add(1);
        Ok(slot)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut EditorTerrain> {
        self.entries.values_mut()
    }

    pub(crate) fn watch_in_background(&self, changes: &AssetChanges) -> bool {
        self.iter().any(|e| e.pages().is_some())
            || changes.paths.len() > pages::EAGER
            || ((!changes.directory_paths.is_empty() || changes.rescan)
                && self.expected_writes.len() > pages::EAGER)
    }

    pub fn take_expected_writes(&mut self) -> HashMap<String, Option<WriteFingerprint>> {
        std::mem::take(&mut self.expected_writes)
            .into_iter()
            .chain(
                Arc::unwrap_or_clone(std::mem::take(&mut self.expected_temporary))
                    .into_iter()
                    .map(|p| (p, None)),
            )
            .collect()
    }

    pub fn register_expected_writes(&mut self, writes: HashMap<String, Option<WriteFingerprint>>) {
        for (path, fp) in writes {
            if fp.is_none() && is_save_temporary(&path) {
                Arc::make_mut(&mut self.expected_temporary).insert(path);
            } else {
                self.expected_writes.insert(path, fp);
            }
        }
    }

    #[allow(dead_code)]
    pub fn slot_for_path(&self, path: &str) -> Option<u64> {
        self.by_path.get(path).copied()
    }

    pub fn undo_edit(&mut self, edit: &mut TerrainEdit) -> Result<(), String> {
        if let TerrainEdit::CreateTerrain { entry } = edit {
            // The asset may have been saved since creation. Redo must retain
            // the actual disk baseline even if intervening edits were undone.
            let current = self
                .by_slot(entry.slot)
                .ok_or("terrain slot is not loaded")?;
            entry.disk = current.disk.clone();
            entry.disk_chunks = current.disk_chunks.clone();
            entry.created_files.clone_from(&current.created_files);
            entry.dirty = current.dirty;
            entry.saved_generator = current.saved_generator.clone();
        }
        self.apply_edit(edit, false)
    }

    pub fn apply_edit(&mut self, edit: &TerrainEdit, forward: bool) -> Result<(), String> {
        if let TerrainEdit::CreateTerrain { entry } = edit {
            let slot = entry.slot;
            if forward {
                if self.by_path.contains_key(&entry.path) || self.entries.contains_key(&slot) {
                    return Err(format!("terrain asset {} is already loaded", entry.path));
                }
                let mut restored = entry.as_ref().clone();
                restored.set_revision(self.allocate_revision());
                restored.manifest_render_dirty = true;
                self.by_path.insert(restored.path.clone(), slot);
                self.entries.insert(slot, restored);
                self.next_slot = self.next_slot.max(slot.saturating_add(1));
            } else {
                let entry = self
                    .entries
                    .remove(&slot)
                    .ok_or_else(|| format!("terrain slot {slot} is not loaded"))?;
                self.by_path.remove(&entry.path);
            }
            return Ok(());
        }
        if let TerrainEdit::SetGenerator {
            slot,
            before,
            after,
        } = edit
        {
            let entry = self
                .entries
                .get_mut(slot)
                .ok_or("terrain slot is not loaded")?;
            entry.generator.settings()?;
            let target = if forward { after } else { before };
            target.settings()?.validate()?;
            entry.generator = target.clone();
            return Ok(());
        }
        if let TerrainEdit::Generate {
            slot,
            before_manifest,
            after_manifest,
            before,
            after,
        } = edit
        {
            let (snapshot, desc) = if forward {
                (after, after_manifest)
            } else {
                (before, before_manifest)
            };
            let terrain = snapshot.restore(desc.clone())?;
            return self.replace_generated(*slot, terrain, snapshot.clone());
        }
        let revision = self.allocate_revision();
        let entry = self
            .entries
            .get_mut(&edit.slot())
            .ok_or_else(|| format!("terrain slot {} is not loaded", edit.slot()))?;
        if matches!(
            edit,
            TerrainEdit::AddChunk { .. } | TerrainEdit::RemoveChunk { .. }
        ) && entry.desc().chunks.len() >= EAGER
            && let Some(root) = &self.root
        {
            entry.terrain.promote(root, &entry.path)?;
        }
        let steps = (entry.desc().cell_size, entry.desc().height_step);
        match &mut entry.terrain {
            TerrainData::Paged(pages) => {
                let updated = match edit {
                    TerrainEdit::AddChunk { coord, .. } => pages.topology(*coord, forward, None)?,
                    TerrainEdit::RemoveChunk { chunk, .. } => {
                        pages.topology(chunk.coord(), !forward, Some(chunk))?
                    }
                    TerrainEdit::PagedStroke { before, after, .. } => {
                        pages.apply_delta(if forward { after } else { before })?
                    }
                    TerrainEdit::Stroke { before, after, .. } => {
                        let encoded = if forward { after } else { before };
                        let chunks = encoded
                            .iter()
                            .map(|(c, b)| TerrainChunk::decode(b, *c))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| e.to_string())?;
                        pages.replace(&chunks)?
                    }
                    TerrainEdit::SetManifest { before, after, .. } => {
                        // Only an Undo of the matching settings may drop the
                        // just-added type. Later uses have already been undone.
                        if !forward && pages::header(pages.desc()) != *after {
                            return Err("terrain manifest history no longer matches".into());
                        }
                        pages
                            .with_settings(if forward { after } else { before }.clone(), !forward)?
                    }
                    TerrainEdit::RemoveLayer {
                        before,
                        chunks,
                        layer_id,
                        ..
                    } => {
                        if forward {
                            pages.rewrite(&entry.path, |t| t.remove_layer(*layer_id))?
                        } else {
                            restore_small_removal(pages, &entry.path, before, chunks)?
                        }
                    }
                    TerrainEdit::RemoveFoliageType {
                        before,
                        chunks,
                        type_id,
                        ..
                    } => {
                        if forward {
                            pages.rewrite(&entry.path, |t| t.remove_foliage_type(*type_id))?
                        } else {
                            restore_small_removal(pages, &entry.path, before, chunks)?
                        }
                    }
                    _ => unreachable!(),
                };
                *pages = Arc::new(updated);
            }
            TerrainData::Full(terrain) => match edit {
                TerrainEdit::AddChunk { coord, .. } if forward => {
                    Arc::make_mut(terrain)
                        .add_chunk(*coord)
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::AddChunk { coord, .. } => {
                    Arc::make_mut(terrain)
                        .remove_chunk(*coord)
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::RemoveChunk { chunk, .. } if forward => {
                    Arc::make_mut(terrain)
                        .remove_chunk(chunk.coord())
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::RemoveChunk { chunk, .. } => {
                    Arc::make_mut(terrain)
                        .insert_chunk(chunk.clone())
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::Stroke { before, after, .. } => {
                    let snapshots = if forward { after } else { before };
                    let chunks = snapshots
                        .iter()
                        .map(|(coord, bytes)| TerrainChunk::decode(bytes, *coord))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| e.to_string())?;
                    Arc::make_mut(terrain)
                        .replace_chunks(chunks)
                        .map_err(|e| e.to_string())?;
                }
                TerrainEdit::RemoveFoliageType { type_id, .. } if forward => {
                    Arc::make_mut(terrain)
                        .remove_foliage_type(*type_id)
                        .map_err(|e| e.to_string())?;
                }
                TerrainEdit::RemoveFoliageType { before, chunks, .. } => {
                    *terrain = Terrain::from_parts(before.clone(), chunks.clone())
                        .map(Arc::new)
                        .map_err(|e| e.to_string())?;
                }
                TerrainEdit::SetManifest { before, after, .. } => {
                    let mut desc = if forward { after } else { before }.clone();
                    desc.chunks.clone_from(&terrain.desc().chunks);
                    *terrain = Arc::new(terrain_with_desc(terrain, desc)?);
                }
                TerrainEdit::RemoveLayer { layer_id, .. } if forward => {
                    Arc::make_mut(terrain)
                        .remove_layer(*layer_id)
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::RemoveLayer { before, chunks, .. } => {
                    *terrain = Terrain::from_parts(before.clone(), chunks.clone())
                        .map(Arc::new)
                        .map_err(|error| error.to_string())?;
                }
                TerrainEdit::PagedStroke { before, after, .. } => {
                    let chunks = if forward { after } else { before }.decode()?;
                    Arc::make_mut(terrain)
                        .replace_chunks(chunks)
                        .map_err(|e| e.to_string())?;
                }
                TerrainEdit::Generate { .. }
                | TerrainEdit::CreateTerrain { .. }
                | TerrainEdit::SetGenerator { .. } => unreachable!(),
            },
        }
        if (entry.desc().cell_size, entry.desc().height_step) != steps {
            entry.far_outdated = true;
        }
        match edit {
            TerrainEdit::Stroke { changes, .. } | TerrainEdit::PagedStroke { changes, .. } => {
                entry.disk.mark(changes.coords());
                if entry.pages().is_none() {
                    entry.brush_changes.merge(changes);
                }
                entry.changed_chunks.extend(
                    changes
                        .heights
                        .keys()
                        .chain(changes.weights.keys())
                        .chain(changes.foliage.keys())
                        .copied(),
                );
            }
            TerrainEdit::RemoveFoliageType { .. } => {
                entry.manifest_render_dirty = true;
            }
            TerrainEdit::AddChunk { coord, .. } => {
                entry.disk.manifest_changed = true;
                entry.disk.mark([*coord]);
                entry.changed_chunks.insert(*coord);
                // Topology replaces the whole heightfield, including any pending brush region.
                entry
                    .brush_changes
                    .heights
                    .insert(*coord, engine_terrain::GridRect::new(0, 0, 257, 257));
            }
            TerrainEdit::RemoveChunk { chunk, .. } => {
                entry.disk.manifest_changed = true;
                entry.disk.mark([chunk.coord()]);
                entry.changed_chunks.insert(chunk.coord());
                entry
                    .brush_changes
                    .heights
                    .insert(chunk.coord(), engine_terrain::GridRect::new(0, 0, 257, 257));
            }
            TerrainEdit::SetManifest { .. } | TerrainEdit::RemoveLayer { .. } => {
                entry.disk.manifest_changed = true;
                entry.manifest_render_dirty = true;
            }
            TerrainEdit::Generate { .. }
            | TerrainEdit::CreateTerrain { .. }
            | TerrainEdit::SetGenerator { .. } => unreachable!(),
        }
        if matches!(
            edit,
            TerrainEdit::RemoveFoliageType { .. } | TerrainEdit::RemoveLayer { .. }
        ) {
            entry.disk.all();
        }
        entry.dirty = true;
        entry.set_revision(revision);
        entry.render_error = None;
        Ok(())
    }

    pub(crate) fn replace_generated(
        &mut self,
        slot: u64,
        terrain: TerrainData,
        snapshot: Arc<TerrainSnapshot>,
    ) -> Result<(), String> {
        if !self.entries.contains_key(&slot) {
            return Err("terrain slot is not loaded".into());
        }
        let revision = self.allocate_revision();
        let entry = self.entries.get_mut(&slot).unwrap();
        entry.disk.all();
        entry.changed_chunks = if terrain.pages().is_some() {
            Default::default()
        } else {
            terrain.desc().chunks.iter().copied().collect()
        };
        let old = std::mem::replace(&mut entry.terrain, terrain);
        let old_snapshot = entry.generation_snapshot.replace((revision, snapshot));
        release_generated_data((old, old_snapshot));
        entry.dirty = true;
        entry.set_revision(revision);
        entry.render_error = None;
        entry.manifest_render_dirty = true;
        entry.brush_changes = Default::default();
        Ok(())
    }

    pub fn update_stroke(
        &mut self,
        slot: u64,
        stroke: &mut crate::terrain_brush::Stroke,
        brush: crate::terrain_brush::Brush,
        point: [f64; 2],
    ) -> Result<crate::terrain_brush::Changes, String> {
        let revision = self.allocate_revision();
        let entry = self
            .entries
            .get_mut(&slot)
            .ok_or("terrain slot is not loaded")?;
        let changes = match &mut entry.terrain {
            TerrainData::Full(t) => stroke.update(Arc::make_mut(t), brush, point)?,
            TerrainData::Paged(pages) => {
                brush.validate_desc(pages.desc())?;
                if point
                    .iter()
                    .any(|&v| !(v / pages.desc().cell_size).is_finite())
                {
                    return Err("invalid brush center".into());
                }
                let mut core = Vec::new();
                pages.area.query(
                    point.map(|x| x - brush.radius),
                    point.map(|x| x + brush.radius),
                    65,
                    |c| core.push(c),
                );
                if core.is_empty() {
                    // A valid path can cross a deliberate gap between islands.
                    return Ok(crate::terrain_brush::Changes::default());
                }
                let mut local = pages.window(core.iter().copied())?;
                let changes = stroke.update_window(&mut local, brush, point, &core)?;
                let coords = changes.coords();
                if !coords.is_empty() {
                    *pages =
                        Arc::new(pages.replace(coords.iter().map(|c| local.chunk(*c).unwrap()))?);
                }
                changes
            }
        };
        if !changes.coords().is_empty() {
            entry.disk.mark(changes.coords());
            if entry.pages().is_none() {
                entry.brush_changes.merge(&changes);
            }
            entry.changed_chunks.extend(
                changes
                    .heights
                    .keys()
                    .chain(changes.weights.keys())
                    .chain(changes.foliage.keys())
                    .copied(),
            );
            entry.dirty = true;
            entry.set_revision(revision);
            entry.render_error = None;
        }
        Ok(changes)
    }

    pub fn rollback_stroke(
        &mut self,
        slot: u64,
        stroke: &crate::terrain_brush::Stroke,
        saved: &StrokeCheckpoint,
    ) -> Result<(), String> {
        let revision = self.allocate_revision();
        let entry = self
            .entries
            .get_mut(&slot)
            .ok_or("terrain slot is not loaded")?;
        match (&mut entry.terrain, &saved.pages) {
            (TerrainData::Paged(pages), Some(old)) => *pages = old.clone(),
            (TerrainData::Full(terrain), None) => {
                if !stroke.changes.coords().is_empty() {
                    stroke.restore(Arc::make_mut(terrain))?;
                }
            }
            _ => return Err("terrain storage changed during the stroke".into()),
        }
        entry.set_revision(revision);
        entry.dirty = saved.dirty;
        entry.disk.changed = saved.disk_changes.clone();
        entry.generation_snapshot = saved.generation.clone().map(|s| (revision, s));
        entry.render_error.clone_from(&saved.render_error);
        entry.changed_chunks = saved.changed_chunks.clone();
        entry.brush_changes.clone_from(&saved.brush_changes);
        entry.manifest_render_dirty = true;
        Ok(())
    }
    pub fn touched_by(&self, relative_path: &str) -> Vec<u64> {
        self.entries
            .values()
            .filter(|entry| entry_touches_path(entry, relative_path))
            .map(EditorTerrain::slot)
            .collect()
    }

    pub fn external_changes(&mut self, changes: &AssetChanges, root: &Path) -> AssetChanges {
        let mut external = changes.clone();
        external.paths.retain(|path| {
            let key = path.as_str().trim_start_matches('/');
            (!self.expected_writes.contains_key(key) && !self.expected_temporary.contains(key))
                || !self.is_expected_write(key, root)
        });
        external
            .directory_paths
            .retain(|path| !self.is_expected_write(path.as_str(), root));
        external
    }

    pub fn is_expected_write(&mut self, relative_path: &str, assets_root: &Path) -> bool {
        let key = relative_path.trim_start_matches('/').replace('\\', "/");
        if self.expected_temporary.contains(&key) {
            return expected_write_matches(&None, &assets_root.join(&key));
        }
        if let Some(expected) = self.expected_writes.get(&key) {
            let matches = expected_write_matches(expected, &assets_root.join(&key));
            if !matches {
                self.expected_writes.remove(&key);
            }
            return matches;
        }
        if key.ends_with(".rvetchunk")
            || key.ends_with(".rvetfar")
            || key.ends_with(".rveterrain")
            || key.ends_with(".rveterraingen")
        {
            return false;
        }
        let prefix = format!("{key}/");
        let descendants = self
            .expected_writes
            .iter()
            .filter(|(path, _)| path.starts_with(&prefix))
            .map(|(path, expected)| (path.clone(), expected.clone()))
            .collect::<Vec<_>>();
        if descendants.is_empty() {
            return false;
        }
        let mut all_match = true;
        for (path, expected) in descendants {
            if !expected_write_matches(&expected, &assets_root.join(&path)) {
                self.expected_writes.remove(&path);
                all_match = false;
            }
        }
        all_match
    }

    pub fn reload_generators(
        &mut self,
        changes: &AssetChanges,
        root: &Path,
    ) -> (bool, Vec<String>) {
        let mut reloaded = false;
        let mut warnings = Vec::new();
        let slots: Vec<_> = self.entries.keys().copied().collect();
        for slot in slots {
            let entry = &self.entries[&slot];
            let path = generator_path(&entry.path);
            let touched = changes.rescan
                || changes
                    .paths
                    .iter()
                    .chain(&changes.directory_paths)
                    .any(|p| {
                        path == p.as_str().trim_start_matches('/')
                            || path.starts_with(&format!("{}/", p.as_str().trim_start_matches('/')))
                    });
            if !touched || self.is_expected_write(&path, root) {
                continue;
            }
            let entry = self.entries.get_mut(&slot).expect("collected slot");
            let loaded = load_generator(root, &entry.path);
            if loaded == entry.saved_generator {
                continue;
            }
            if entry.generator_is_dirty() {
                warnings.push(format!(
                    "{path}: generator settings contain unsaved edits; external change ignored"
                ));
                continue;
            }
            if let GeneratorState::Invalid(error) = &loaded {
                warnings.push(error.clone());
            }
            entry.generator = loaded.clone();
            entry.saved_generator = loaded;
            reloaded = true;
        }
        (reloaded, warnings)
    }

    /// A directory event may combine our own write with an unrelated
    /// replacement. Verify the rest of its sources as well. Large directory
    /// notifications and rescans run on the verification worker.
    pub(crate) fn inspect_changes(
        &mut self,
        changes: &AssetChanges,
        root: &Path,
    ) -> (AssetChanges, BTreeSet<u64>, BTreeSet<u64>) {
        let mut external = self.external_changes(changes, root);
        let mut affected = BTreeSet::new();
        let mut derivatives = BTreeSet::new();
        for entry in self.iter() {
            let Ok(manifest) = VirtualPath::parse(&entry.path) else {
                continue;
            };
            let Ok(stem) = TerrainDesc::manifest_stem(&manifest) else {
                continue;
            };
            let chunks = format!("{stem}.chunks");
            let far = format!("{chunks}/far");
            let legacy = format!("{far}.rvetfar");
            let mut check = external.rescan;
            let mut derived = external.rescan;
            for path in external.paths.iter().chain(&external.directory_paths) {
                let path = path.as_str().trim_matches('/');
                if path == legacy
                    || path == far
                    || path.strip_prefix(&far).is_some_and(|s| s.starts_with('/'))
                {
                    derived = true;
                } else if path == manifest.as_str().trim_start_matches('/')
                    || path == chunks
                    || path
                        .strip_prefix(&chunks)
                        .is_some_and(|s| s.starts_with('/'))
                    || chunks
                        .strip_prefix(path)
                        .is_some_and(|s| s.starts_with('/'))
                {
                    check = true;
                }
            }
            let coalesced = || {
                changes.directory_paths.iter().filter(|dir| {
                    let parent = dir.as_str().trim_matches('/');
                    parent == chunks
                        || chunks
                            .strip_prefix(parent)
                            .is_some_and(|s| s.starts_with('/'))
                })
            };
            if (check || coalesced().next().is_some()) && !entry.matches_disk(root) {
                affected.insert(entry.slot);
                external.directory_paths.extend(coalesced().cloned());
            } else if derived || check {
                derivatives.insert(entry.slot);
            }
        }
        (external, affected, derivatives)
    }

    pub(crate) fn invalidate_derivatives(&mut self, slots: &BTreeSet<u64>) {
        for &slot in slots {
            if let Some(e) = self.entries.get_mut(&slot) {
                e.recheck_sources();
            }
        }
    }

    pub fn reload(&mut self, slot: u64, assets_root: &Path) -> Result<(), String> {
        let current = self
            .entries
            .get(&slot)
            .ok_or_else(|| format!("terrain slot {slot} is not loaded"))?;
        let path = current.path.clone();
        let (mut loaded, _) = load_entry(assets_root, &path, slot)?;
        loaded.set_revision(self.allocate_revision());
        loaded.manifest_render_dirty = true;
        if loaded.pages().is_none() {
            loaded
                .changed_chunks
                .extend(loaded.terrain.desc().chunks.iter().copied());
        }
        self.entries.insert(slot, loaded);
        Ok(())
    }

    pub fn creation_edit(
        &self,
        path: String,
        terrain: impl Into<TerrainData>,
        created_files: BTreeMap<String, Vec<u8>>,
    ) -> Result<TerrainEdit, String> {
        if self.by_path.contains_key(&path) {
            return Err(format!("terrain asset {path} is already loaded"));
        }
        let terrain = terrain.into();
        let changed_chunks = if terrain.pages().is_some() {
            Default::default()
        } else {
            terrain.desc().chunks.iter().copied().collect()
        };
        let mut entry = EditorTerrain {
            slot: self.next_slot,
            path,
            terrain,
            dirty: !created_files.is_empty(),
            revision: 0,
            upload: Default::default(),
            generation_snapshot: None,
            render_error: None,
            disk_chunks: Arc::default(),
            disk: Disk::new(),
            created_files,
            far_outdated: false,
            manifest_render_dirty: true,
            changed_chunks,
            brush_changes: Default::default(),
            generator: GeneratorState::Missing,
            saved_generator: GeneratorState::Missing,
        };
        // GameObject → Terrain registers the completed creation transaction
        // before attaching the object. Keep that same proof through Undo/Redo.
        if !entry.dirty
            && matches!(
                self.expected_writes.get(entry.path.trim_start_matches('/')),
                Some(Some(_))
            )
        {
            let mut disk = Disk::new();
            disk.accepted(&entry, &self.expected_writes);
            entry.disk = disk;
            entry.disk_chunks = Arc::new(entry.desc().chunks.iter().copied().collect());
        }
        Ok(TerrainEdit::CreateTerrain {
            entry: Box::new(entry),
        })
    }

    #[allow(dead_code)]
    pub fn remap_path(&mut self, old: &str, new: &str) -> Result<(), String> {
        let Some(slot) = self.by_path.get(old).copied() else {
            return Ok(());
        };
        if self.by_path.contains_key(new) {
            return Err(format!("terrain asset {new} is already open"));
        }
        self.by_path.remove(old);
        self.by_path.insert(new.to_owned(), slot);
        if let Some(entry) = self.entries.get_mut(&slot) {
            if let Some(p) = entry.pages() {
                p.relocated(&VirtualPath::parse(new).map_err(|e| e.to_string())?);
            }
            entry.path = new.to_owned();
        }
        Ok(())
    }

    pub fn remap_paths(&mut self, remap: &crate::asset_refs::PathRemap) -> Result<bool, String> {
        let mut by_path = HashMap::new();
        let mut updates = Vec::new();
        for entry in self.entries.values() {
            let path = remap
                .map_asset_path(&entry.path)
                .unwrap_or_else(|| entry.path.clone());
            if by_path.insert(path.clone(), entry.slot).is_some() {
                return Err(format!("terrain asset {path} is already open"));
            }
            let mut desc = entry.terrain.desc().clone();
            let manifest_changed = remap_terrain_desc_paths(&mut desc, remap);
            let mut created_files = BTreeMap::new();
            let mut files_changed = false;
            for (file, bytes) in &entry.created_files {
                let mapped = remap.map_asset_path(file).unwrap_or_else(|| file.clone());
                files_changed |= mapped != *file;
                if created_files
                    .insert(mapped.clone(), bytes.clone())
                    .is_some()
                {
                    return Err(format!("terrain layer file {mapped} is already registered"));
                }
            }
            let changed = path != entry.path || manifest_changed || files_changed;
            if !changed {
                continue;
            }
            let terrain = if manifest_changed {
                entry.terrain.with_desc(desc)?
            } else {
                entry.terrain.clone()
            };
            updates.push((entry.slot, path, terrain, created_files));
        }
        let mut generator_changed = false;
        for entry in self.entries.values_mut() {
            generator_changed |= remap_generator(&mut entry.generator, remap);
        }
        if updates.is_empty() {
            return Ok(generator_changed);
        }
        for (slot, path, terrain, created_files) in updates {
            let revision = self.allocate_revision();
            let entry = self.entries.get_mut(&slot).expect("entry was collected");
            if entry.path != path {
                let manifest = VirtualPath::parse(&path).map_err(|e| e.to_string())?;
                if let Some(p) = terrain.pages() {
                    p.relocated(&manifest);
                }
                if let Some(p) = &entry.disk.original {
                    p.relocated(&manifest);
                }
            }
            entry.path = path;
            entry.terrain = terrain;
            entry.created_files = created_files;
            entry.disk.manifest_changed = true;
            entry.dirty = true;
            entry.manifest_render_dirty = true;
            entry.set_revision(revision);
            entry.render_error = None;
        }
        self.by_path = by_path;
        Ok(true)
    }

    pub(crate) fn remap_saved_generators(
        &mut self,
        remap: &crate::asset_refs::PathRemap,
        written: &[crate::asset_refs::ReferenceSource],
        root: &Path,
    ) {
        for entry in self.entries.values_mut() {
            let name = entry.path.trim_start_matches('/').to_owned();
            if written.contains(&crate::asset_refs::ReferenceSource::Asset(name.clone()))
                && let Ok(bytes) = fs::read(root.join(&name))
            {
                let fingerprint = WriteFingerprint::new(&bytes);
                entry.disk.manifest = Some(fingerprint.clone());
                self.expected_writes.insert(name, Some(fingerprint));
            }
            let path = generator_path(&entry.path);
            if written.contains(&crate::asset_refs::ReferenceSource::Asset(path.clone())) {
                remap_generator(&mut entry.saved_generator, remap);
                if let Ok(bytes) = fs::read(root.join(&path)) {
                    self.expected_writes
                        .insert(path, Some(WriteFingerprint::new(&bytes)));
                }
            }
        }
    }

    #[allow(dead_code)]
    pub fn add_loaded(&mut self, path: String, terrain: Terrain) -> Result<u64, String> {
        if let Some(slot) = self.by_path.get(&path) {
            return Ok(*slot);
        }
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        let revision = self.allocate_revision();
        // In-memory imports have no verified on-disk source. Their first
        // Save guards newly created file names just like other new assets.
        let changed_chunks = terrain.desc().chunks.iter().copied().collect();
        self.entries.insert(
            slot,
            EditorTerrain {
                slot,
                path: path.clone(),
                terrain: terrain.into(),
                dirty: false,
                revision,
                upload: Default::default(),
                generation_snapshot: None,
                render_error: None,
                disk_chunks: Arc::default(),
                disk: Disk::new(),
                created_files: BTreeMap::new(),
                far_outdated: false,
                manifest_render_dirty: true,
                changed_chunks,
                brush_changes: Default::default(),
                generator: GeneratorState::Missing,
                saved_generator: GeneratorState::Missing,
            },
        );
        self.by_path.insert(path, slot);
        Ok(slot)
    }

    fn allocate_revision(&mut self) -> u64 {
        let revision = self.next_revision;
        self.next_revision = self.next_revision.saturating_add(1);
        revision
    }
}

fn restore_small_removal(
    pages: &Pages,
    manifest: &str,
    desc: &TerrainDesc,
    chunks: &[TerrainChunk],
) -> Result<Pages, String> {
    let mut writer = pages::VersionWriter::new(pages.assets(), manifest, desc.clone())?;
    for chunk in chunks {
        writer.push(chunk)?;
    }
    writer.finish()
}

fn terrain_with_desc(terrain: &Terrain, desc: TerrainDesc) -> Result<Terrain, String> {
    Terrain::from_parts(
        desc,
        terrain.chunks().map(|(_, chunk)| chunk.clone()).collect(),
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn remap_terrain_desc_paths(
    desc: &mut TerrainDesc,
    remap: &crate::asset_refs::PathRemap,
) -> bool {
    let mut changed = false;
    for layer in &mut desc.layers {
        changed |= remap_terrain_path(remap, &mut layer.albedo);
        if let Some(path) = &mut layer.normal {
            changed |= remap_terrain_path(remap, path);
        }
        if let Some(path) = &mut layer.height {
            changed |= remap_terrain_path(remap, path);
        }
    }
    for foliage in &mut desc.foliage_types {
        for path in foliage
            .texture
            .iter_mut()
            .chain(&mut foliage.model)
            .chain(&mut foliage.materials)
        {
            changed |= remap_terrain_path(remap, path);
        }
    }
    changed
}

fn remap_terrain_path(remap: &crate::asset_refs::PathRemap, path: &mut String) -> bool {
    let mapped = if path.starts_with('/') {
        remap.map(path)
    } else {
        remap.map_asset_path(path)
    };
    let Some(mapped) = mapped else {
        return false;
    };
    *path = mapped;
    true
}

fn entry_touches_path(entry: &EditorTerrain, path: &str) -> bool {
    let path = path.trim_start_matches('/').replace('\\', "/");
    if entry.path == path || entry.path.starts_with(&format!("{path}/")) {
        return true;
    }
    let Ok(virtual_path) = VirtualPath::parse(&entry.path) else {
        return false;
    };
    let Ok(stem) = TerrainDesc::manifest_stem(&virtual_path) else {
        return false;
    };
    // The far data file is derived from the chunks; losing it does not change the terrain.
    if far_relative_path(&virtual_path).is_ok_and(|far| far == path)
        || path == format!("{stem}.chunks/far")
        || path.starts_with(&format!("{stem}.chunks/far/"))
    {
        return false;
    }
    if path == format!("{stem}.chunks")
        || path.starts_with(&format!("{stem}.chunks/"))
        || format!("{stem}.chunks").starts_with(&format!("{path}/"))
    {
        return true;
    }
    entry.terrain.desc().layers.iter().any(|layer| {
        [
            Some(layer.albedo.as_str()),
            layer.normal.as_deref(),
            layer.height.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|texture| {
            let texture = texture.trim_start_matches('/');
            texture == path || texture.starts_with(&format!("{path}/"))
        })
    })
}

fn load_entry(assets_root: &Path, path: &str, slot: u64) -> Result<(EditorTerrain, bool), String> {
    let virtual_path = VirtualPath::parse(path).map_err(|error| format!("{path}: {error}"))?;
    let relative_path = virtual_path.as_str().trim_start_matches('/');
    let file = checked_target(assets_root, relative_path)?;
    let journal = journal_path(path)?;
    let journal_file = checked_target(assets_root, &journal)?;
    let recovered = if journal_file.exists() || commit_marker_path(&journal_file).exists() {
        recover_transaction(assets_root, &journal_file)?;
        true
    } else {
        false
    };
    let source = fs::read_to_string(&file).map_err(|error| format!("{path}: {error}"))?;
    let desc = TerrainDesc::from_toml(&source).map_err(|error| format!("{path}: {error}"))?;
    let disk_chunks = Arc::new(desc.chunks.iter().copied().collect());
    let mut disk = Disk::loaded(&source);
    let (terrain, far_outdated) = if desc.chunks.len() > EAGER {
        let pages = Arc::new(Pages::open(assets_root, virtual_path.clone(), desc)?);
        disk.original = Some(pages.clone());
        (TerrainData::Paged(pages), false)
    } else {
        let mut chunks = Vec::with_capacity(desc.chunks.len());
        for &coord in &desc.chunks {
            let bytes = pages::read_source(assets_root, &virtual_path, coord)?;
            disk.remember(coord, &bytes);
            chunks.push(TerrainChunk::decode(&bytes, coord).map_err(|e| {
                format!(
                    "{}: {e}",
                    TerrainDesc::chunk_path(&virtual_path, coord).unwrap()
                )
            })?);
        }
        let terrain = Terrain::from_parts(desc, chunks).map_err(|e| format!("{path}: {e}"))?;
        let outdated = !read_far(assets_root, &virtual_path).is_some_and(|far| {
            far.is_current(terrain.desc(), |coord| {
                disk.fingerprint(coord).map(|v| v.len as u64)
            }) && terrain.chunks().all(|(coord, chunk)| {
                far.chunk(*coord)
                    .is_some_and(|record| *record.content_hash() == chunk.content_hash())
            })
        });
        (terrain.into(), outdated)
    };
    let generator = load_generator(assets_root, path);
    Ok((
        EditorTerrain {
            slot,
            path: path.to_owned(),
            changed_chunks: if terrain.pages().is_some() {
                Default::default()
            } else {
                terrain.desc().chunks.iter().copied().collect()
            },
            brush_changes: Default::default(),
            generator: generator.clone(),
            saved_generator: generator.clone(),
            terrain,
            disk,
            dirty: false,
            upload: Default::default(),
            generation_snapshot: None,
            revision: 0,
            render_error: None,
            disk_chunks,
            created_files: BTreeMap::new(),
            far_outdated,
            manifest_render_dirty: true,
        },
        recovered,
    ))
}

fn far_relative_path(manifest_path: &VirtualPath) -> Result<String, String> {
    let path = TerrainDesc::far_path(manifest_path).map_err(|error| error.to_string())?;
    Ok(path.as_str().trim_start_matches('/').to_owned())
}

/// Reads the derived far data file; a missing or damaged file is rebuilt by the next Save.
fn read_far(assets_root: &Path, manifest_path: &VirtualPath) -> Option<TerrainFar> {
    use std::io::Read;
    // Canonical v1 stores fewer than 51 KiB per chunk before compression.
    // Ignore an oversized or linked derivative and rebuild from checked sources.
    const MAX_BYTES: u64 = engine_terrain::MAX_FAR_CHUNKS as u64 * (64 << 10);
    let path = far_relative_path(manifest_path).ok()?;
    let target = checked_target(assets_root, &path).ok()?;
    let file = fs::File::open(target).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    TerrainFar::decode(&bytes).ok()
}

fn expected_write_matches(expected: &Option<WriteFingerprint>, path: &Path) -> bool {
    match (expected, fs::symlink_metadata(path)) {
        (Some(fp), Ok(meta))
            if meta.is_file()
                && !crate::project_cache::is_link(&meta)
                && meta.len() == fp.len as u64 =>
        {
            use std::io::Read;
            let mut hasher = blake3::Hasher::new();
            let Ok(file) = fs::File::open(path) else {
                return false;
            };
            let mut reader = file.take(meta.len().saturating_add(1));
            let mut buf = [0; 16384];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => return hasher.finalize() == fp.hash,
                    Ok(n) => {
                        hasher.update(&buf[..n]);
                    }
                    Err(_) => return false,
                }
            }
        }
        (None, Err(error)) if error.kind() == std::io::ErrorKind::NotFound => true,
        _ => false,
    }
}

fn journal_path(manifest_path: &str) -> Result<String, String> {
    let virtual_path = VirtualPath::parse(manifest_path)
        .map_err(|_| format!("{manifest_path}: некорректный путь тирейна"))?;
    let stem = TerrainDesc::manifest_stem(&virtual_path)
        .map_err(|_| format!("{manifest_path}: некорректный путь тирейна"))?;
    Ok(format!("{stem}.chunks/{SAVE_JOURNAL}"))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Journal {
    entries: Vec<JournalEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct JournalEntry {
    target: String,
    temporary: Option<String>,
    backup: String,
    had_target: bool,
}

struct FileOps {
    control: Arc<SaveControl>,
    guards: BTreeMap<String, Option<WriteFingerprint>>,
    fingerprints: HashMap<String, WriteFingerprint>,
    fail_after: BTreeSet<usize>,
    failed_after: BTreeSet<usize>,
    fail_before: BTreeSet<usize>,
    failed_before: BTreeSet<usize>,
    fail_remove_file: bool,
    count: usize,
}

impl FileOps {
    fn new(fail_after: Option<usize>) -> Self {
        Self {
            control: Arc::default(),
            guards: Default::default(),
            fingerprints: Default::default(),
            fail_after: fail_after.into_iter().collect(),
            failed_after: BTreeSet::new(),
            fail_before: BTreeSet::new(),
            failed_before: BTreeSet::new(),
            fail_remove_file: false,
            count: 0,
        }
    }

    #[cfg(test)]
    fn with_before_failure(fail_after: usize, fail_before: usize) -> Self {
        Self {
            control: Arc::default(),
            guards: Default::default(),
            fingerprints: Default::default(),
            fail_after: BTreeSet::from([fail_after]),
            failed_after: BTreeSet::new(),
            fail_before: BTreeSet::from([fail_before]),
            failed_before: BTreeSet::new(),
            fail_remove_file: false,
            count: 0,
        }
    }

    #[cfg(test)]
    fn with_remove_failure() -> Self {
        let mut ops = Self::new(None);
        ops.fail_remove_file = true;
        ops
    }

    fn before(&mut self, operation: &str) -> Result<(), String> {
        self.count += 1;
        if self.fail_before.contains(&self.count) && self.failed_before.insert(self.count) {
            return Err(format!("injected failure before {operation}"));
        }
        Ok(())
    }

    fn after(&mut self, operation: &str) -> Result<(), String> {
        if self.fail_after.contains(&self.count) && self.failed_after.insert(self.count) {
            return Err(format!("injected failure after {operation}"));
        }
        Ok(())
    }

    fn create_dir_all(&mut self, path: &Path) -> Result<(), String> {
        self.before("create_dir_all")?;
        fs::create_dir_all(path).map_err(|error| format!("{}: {error}", path.display()))?;
        self.after("create_dir_all")
    }

    fn write(&mut self, path: &Path, contents: &[u8]) -> Result<(), String> {
        self.before("write")?;
        use std::io::Write;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
            .and_then(|mut f| f.write_all(contents))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        self.after("write")
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        self.before("rename")?;
        fs::rename(from, to)
            .map_err(|error| format!("{} → {}: {error}", from.display(), to.display()))?;
        self.after("rename")
    }

    fn remove_file(&mut self, path: &Path) -> Result<(), String> {
        self.before("remove_file")?;
        if self.fail_remove_file {
            return Err(format!("{}: injected remove failure", path.display()));
        }
        fs::remove_file(path).map_err(|error| format!("{}: {error}", path.display()))?;
        self.after("remove_file")
    }
}

fn validate_journal(root: &Path, journal: &Journal) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for entry in &journal.entries {
        let target = checked_target(root, &entry.target)?;
        if !seen.insert(entry.target.as_str()) {
            return Err("duplicate terrain journal target".into());
        }
        for (name, suffix) in [
            (Some(&entry.backup), ".save-bak-"),
            (entry.temporary.as_ref(), ".save-tmp-"),
        ] {
            let Some(name) = name else {
                continue;
            };
            let temp = checked_target(root, name)?;
            if !seen.insert(name.as_str())
                || target.parent() != temp.parent()
                || !name.starts_with(&format!("{}{suffix}", entry.target))
            {
                return Err(format!("unsafe temporary terrain journal path {name}"));
            }
        }
    }
    Ok(())
}

fn write_transaction_with_ops(
    assets_root: &Path,
    journal_relative: &str,
    writes: Vec<(String, Payload)>,
    deletes: &[String],
    ops: &mut FileOps,
    auxiliary: &mut Vec<String>,
) -> Result<(), String> {
    let journal_file = checked_target(assets_root, journal_relative)?;
    let commit_marker = commit_marker_path(&journal_file);
    if journal_file.exists() || commit_marker.exists() {
        return Err(format!(
            "{}: незавершённый Save требует восстановления",
            journal_file.display(),
        ));
    }
    let transaction_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let mut content = BTreeMap::<String, Payload>::new();
    for (path, bytes) in writes {
        if content.insert(path.clone(), bytes).is_some() {
            return Err(format!("duplicate terrain Save path {path}"));
        }
    }
    if deletes.iter().any(|path| content.contains_key(path)) {
        return Err("terrain Save both replaces and deletes a file".to_owned());
    }

    let mut entries = Vec::with_capacity(content.len() + deletes.len());
    for target in content.keys().chain(deletes.iter()) {
        ops.control.check()?;
        let file = checked_target(assets_root, target)?;
        let parent = file
            .parent()
            .ok_or_else(|| format!("{}: нет родительского каталога", file.display()))?;
        let suffix = format!("{}.{}", std::process::id(), transaction_id);
        let temporary = content
            .contains_key(target)
            .then(|| sibling_name(&file, &format!("save-tmp-{suffix}")));
        let backup = sibling_name(&file, &format!("save-bak-{suffix}"));
        if backup.exists() || temporary.as_ref().is_some_and(|path| path.exists()) {
            return Err(format!("{}: временный путь уже существует", file.display()));
        }
        entries.push(JournalEntry {
            target: target.clone(),
            temporary: temporary
                .map(|path| relative_to_root(assets_root, &path))
                .transpose()?,
            backup: relative_to_root(assets_root, &backup)?,
            had_target: file.exists(),
        });
        if !parent.exists() {
            // Parent directories are created before the journal; an interrupted directory creation
            // cannot have changed any terrain file.
        }
    }
    let journal = Journal { entries };
    validate_journal(assets_root, &journal)?;
    let journal_text = serde_json::to_vec(&journal).map_err(|error| error.to_string())?;
    let journal_tmp = sibling_name(
        &journal_file,
        &format!("save-tmp-{}.{}", std::process::id(), transaction_id),
    );
    auxiliary.push(journal_relative.replace('\\', "/"));
    auxiliary.push(relative_to_root(assets_root, &commit_marker)?);
    auxiliary.push(relative_to_root(assets_root, &journal_tmp)?);
    for entry in &journal.entries {
        auxiliary.push(entry.backup.clone());
        if let Some(temporary) = &entry.temporary {
            auxiliary.push(temporary.clone());
        }
    }
    let mut installed = false;
    let operation = (|| {
        for entry in &journal.entries {
            let target = assets_root.join(&entry.target);
            let parent = target
                .parent()
                .ok_or_else(|| "missing parent directory".to_owned())?;
            if !parent.exists() {
                ops.create_dir_all(parent)?;
            }
        }
        for entry in &journal.entries {
            if let (Some(temporary), Some(contents)) =
                (&entry.temporary, content.get(&entry.target))
            {
                ops.control.step()?;
                let bytes = contents.encode(assets_root, &ops.control)?;
                ops.write(&assets_root.join(temporary), &bytes)?;
                ops.fingerprints
                    .insert(entry.target.clone(), WriteFingerprint::new(&bytes));
            }
        }
        if let Some(parent) = journal_file.parent()
            && !parent.exists()
        {
            ops.create_dir_all(parent)?;
        }
        ops.control.check()?;
        for (path, fp) in &ops.guards {
            ops.control.check()?;
            if !expected_write_matches(fp, &checked_target(assets_root, path)?) {
                return Err(format!(
                    "{path}: terrain source changed externally during Save"
                ));
            }
        }
        for entry in &journal.entries {
            if checked_target(assets_root, &entry.target)?.exists() != entry.had_target {
                return Err(format!(
                    "{}: terrain target changed during Save",
                    entry.target
                ));
            }
        }
        ops.control.commit()?;
        ops.write(&journal_tmp, &journal_text)?;
        ops.rename(&journal_tmp, &journal_file)?;
        for entry in &journal.entries {
            if entry.had_target {
                ops.rename(
                    &assets_root.join(&entry.target),
                    &assets_root.join(&entry.backup),
                )?;
            }
        }
        for entry in &journal.entries {
            if let Some(temporary) = &entry.temporary {
                ops.rename(
                    &assets_root.join(temporary),
                    &assets_root.join(&entry.target),
                )?;
            }
        }
        installed = true;
        ops.write(&commit_marker, b"committed")?;
        finalize_committed(assets_root, &journal, &journal_file, &commit_marker, ops)?;
        Ok(())
    })();
    if let Err(error) = operation {
        if commit_marker.exists()
            || (installed
                && !journal_file.exists()
                && transaction_matches(&ops.fingerprints, deletes, assets_root))
        {
            return match finalize_committed(
                assets_root,
                &journal,
                &journal_file,
                &commit_marker,
                ops,
            ) {
                Ok(()) => Ok(()),
                Err(cleanup_error) => Err(format!(
                    "{error}; завершающая очистка Save завершилась ошибкой: {cleanup_error}"
                )),
            };
        }
        if !journal_file.exists() && !installed {
            for temp in journal.entries.iter().filter_map(|e| e.temporary.as_ref()) {
                remove_if_exists(&assets_root.join(temp), ops)?;
            }
            remove_if_exists(&journal_tmp, ops)?;
            return Err(error);
        }
        let rollback = rollback(assets_root, &journal, &journal_file, &journal_tmp, ops);
        return match rollback {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(format!(
                "{error}; откат Save завершился ошибкой: {rollback_error}"
            )),
        };
    }
    Ok(())
}

fn transaction_matches(
    writes: &HashMap<String, WriteFingerprint>,
    deletes: &[String],
    assets_root: &Path,
) -> bool {
    writes.iter().all(|(path, expected)| {
        fs::read(assets_root.join(path))
            .is_ok_and(|actual| WriteFingerprint::new(&actual) == *expected)
    }) && deletes.iter().all(|path| !assets_root.join(path).exists())
}

fn commit_marker_path(journal_file: &Path) -> PathBuf {
    let name = journal_file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    journal_file.with_file_name(format!("{name}.commit"))
}

fn finalize_committed(
    assets_root: &Path,
    journal: &Journal,
    journal_file: &Path,
    commit_marker: &Path,
    ops: &mut FileOps,
) -> Result<(), String> {
    for entry in &journal.entries {
        remove_if_exists(&assets_root.join(&entry.backup), ops)?;
        if let Some(temporary) = &entry.temporary {
            remove_if_exists(&assets_root.join(temporary), ops)?;
        }
    }
    remove_if_exists(journal_file, ops)?;
    remove_if_exists(commit_marker, ops)
}

fn sibling_name(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{suffix}"));
    path.with_file_name(name)
}

fn relative_to_root(root: &Path, path: &Path) -> Result<String, String> {
    path.strip_prefix(root)
        .map_err(|_| format!("{} is outside Assets", path.display()))
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
}

fn rollback(
    assets_root: &Path,
    journal: &Journal,
    journal_file: &Path,
    journal_tmp: &Path,
    ops: &mut FileOps,
) -> Result<(), String> {
    let mut errors = Vec::new();
    for entry in journal.entries.iter().rev() {
        let target = assets_root.join(&entry.target);
        let backup = assets_root.join(&entry.backup);
        if backup.exists() {
            if target.exists()
                && let Err(error) = ops.remove_file(&target)
            {
                errors.push(format!("{}: {error}", target.display()));
                continue;
            }
            if let Err(error) = ops.rename(&backup, &target) {
                errors.push(format!(
                    "{} → {}: {error}",
                    backup.display(),
                    target.display()
                ));
            }
        } else if !entry.had_target
            && target.exists()
            && let Err(error) = ops.remove_file(&target)
        {
            errors.push(format!("{}: {error}", target.display()));
        }
        if let Some(temporary) = &entry.temporary {
            remove_if_exists_collect(&assets_root.join(temporary), ops, &mut errors);
        }
    }
    remove_if_exists_collect(journal_tmp, ops, &mut errors);
    if errors.is_empty() {
        match remove_if_exists(journal_file, ops) {
            Ok(()) => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        Err(errors.join("; "))
    }
}

fn remove_if_exists(path: &Path, ops: &mut FileOps) -> Result<(), String> {
    if path.exists() {
        ops.remove_file(path)
    } else {
        Ok(())
    }
}

fn remove_if_exists_collect(path: &Path, ops: &mut FileOps, errors: &mut Vec<String>) {
    if let Err(error) = remove_if_exists(path, ops) {
        errors.push(error);
    }
}

fn recover_transaction(assets_root: &Path, journal_file: &Path) -> Result<(), String> {
    let commit_marker = commit_marker_path(journal_file);
    if commit_marker.exists() {
        if journal_file.exists() {
            let bytes = fs::read(journal_file)
                .map_err(|error| format!("{}: {error}", journal_file.display()))?;
            let journal: Journal = serde_json::from_slice(&bytes).map_err(|error| {
                format!("{}: повреждён журнал Save: {error}", journal_file.display())
            })?;
            validate_journal(assets_root, &journal)?;
            return finalize_committed(
                assets_root,
                &journal,
                journal_file,
                &commit_marker,
                &mut FileOps::new(None),
            );
        }
        return remove_if_exists(&commit_marker, &mut FileOps::new(None));
    }
    if !journal_file.exists() {
        return Ok(());
    }
    let bytes =
        fs::read(journal_file).map_err(|error| format!("{}: {error}", journal_file.display()))?;
    let journal: Journal = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{}: повреждён журнал Save: {error}", journal_file.display()))?;
    validate_journal(assets_root, &journal)?;
    rollback(
        assets_root,
        &journal,
        journal_file,
        Path::new(""),
        &mut FileOps::new(None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::{TerrainLayer, TerrainRenderSettings};

    fn root(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rve-terrain-edit-{name}-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn terrain_large_open_and_brush_are_independent_of_legacy_gpu_slot_count() {
        let project = root("stream-open");
        let assets = project.join("Assets");
        fs::create_dir(&assets).unwrap();
        let mut desc = terrain().desc().clone();
        for count in [1008, 1009, 1024, 1025] {
            desc.chunks = (0..count).map(|x| ChunkCoord::new(x - 512, -3)).collect();
            fs::write(assets.join("World.rveterrain"), desc.to_toml().unwrap()).unwrap();
            // No full file exists. Opening is metadata-only, the precise error belongs to demand.
            let (entry, _) = load_entry(&assets, "World.rveterrain", 0).unwrap();
            assert!(entry.supports_surface_brushes());
            let pages = entry.pages().unwrap();
            assert_eq!(pages.metrics(), (0, 0, 0));
            assert!(pages.contains(ChunkCoord::new(-512, -3)));
            assert!(pages.resident(ChunkCoord::new(-512, -3)).is_none());
            assert!(
                pages
                    .read(ChunkCoord::new(-512, -3))
                    .unwrap_err()
                    .contains(".rvetchunk")
            );
            assert!(
                pages
                    .read(ChunkCoord::new(-513, -3))
                    .unwrap_err()
                    .contains("outside coverage")
            );
        }
        assert!(!project.join(".rve").exists());
        fs::remove_dir_all(project).unwrap();
    }

    fn terrain() -> Terrain {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Default", "default.png")]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        Terrain::new(desc).unwrap()
    }

    fn write_fixture(root: &Path, path: &str, terrain: &Terrain) {
        let manifest = terrain.desc().to_toml().unwrap();
        let virtual_path = VirtualPath::parse(path).unwrap();
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), manifest).unwrap();
        for (coord, chunk) in terrain.chunks() {
            let chunk_path = TerrainDesc::chunk_path(&virtual_path, *coord).unwrap();
            let file = root.join(chunk_path.as_str().trim_start_matches('/'));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, chunk.encode().unwrap()).unwrap();
        }
        let far = root.join(far_relative_path(&virtual_path).unwrap());
        fs::create_dir_all(far.parent().unwrap()).unwrap();
        fs::write(far, far_data(terrain).encode().unwrap()).unwrap();
    }

    fn far_data(terrain: &Terrain) -> TerrainFar {
        let mut builder = engine_terrain::TerrainFarBuilder::new(terrain.desc());
        for (_, chunk) in terrain.chunks() {
            builder
                .add(chunk, chunk.encode().unwrap().len() as u64)
                .unwrap();
        }
        builder.finish().unwrap()
    }

    #[test]
    fn save_repairs_same_length_chunk_replacement() {
        let root = root("same-length");
        let path = "island.rveterrain";
        let doc = SceneDocument::parse(
            "main.rvescene",
            r#"[[assets]]
path = "/island.rveterrain"
[[objects]]
id = "terrain"
static = true
[objects.terrain]
terrain = "/island.rveterrain"
[[objects]]
id = "camera"
[objects.camera]
"#,
        )
        .unwrap();
        let mut original = terrain();
        original.set_height_q(8, 8, 1).unwrap();
        write_fixture(&root, path, &original);
        let file = root.join(
            TerrainDesc::chunk_path(&VirtualPath::parse(path).unwrap(), ChunkCoord::new(0, 0))
                .unwrap()
                .as_str()
                .trim_start_matches('/'),
        );
        let mut replacement = terrain();
        replacement.set_height_q(8, 8, 2).unwrap();
        let bytes = replacement.chunks().next().unwrap().1.encode().unwrap();
        assert_eq!(bytes.len(), fs::read(&file).unwrap().len());
        fs::write(file, bytes).unwrap();
        let (mut loaded, _) = EditorTerrains::load_for_document(&doc, &root).unwrap();
        assert!(!loaded.is_dirty());
        loaded.save_dirty(&root).unwrap();
        let reopened = EditorTerrains::load_for_document(&doc, &root).unwrap().0;
        assert_eq!(
            read_far(&root, &VirtualPath::parse(path).unwrap())
                .unwrap()
                .chunks()[0]
                .content_hash(),
            &replacement.chunks().next().unwrap().1.content_hash()
        );
        assert!(
            !reopened
                .by_slot(reopened.slot_for_path(path).unwrap())
                .unwrap()
                .far_outdated
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_updates_far_data_and_restores_a_missing_or_stale_file() {
        let root = root("far-data");
        let path = "island.rveterrain";
        let far_file = root.join("island.chunks/far.rvetfar");
        let mut original = terrain();
        original.add_chunk(ChunkCoord::new(1, 0)).unwrap();
        write_fixture(&root, path, &original);
        let doc = SceneDocument::parse(
            "main.rvescene",
            "[[assets]]\npath = \"/island.rveterrain\"\n[[objects]]\nid = \"terrain\"\nstatic = true\n[objects.terrain]\nterrain = \"/island.rveterrain\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let read = || TerrainFar::decode(&fs::read(&far_file).unwrap()).unwrap();

        let (mut terrains, _) = EditorTerrains::load_for_document(&doc, &root).unwrap();
        let slot = terrains.slot_for_path(path).unwrap();
        terrains
            .apply_edit(
                &TerrainEdit::AddChunk {
                    slot,
                    coord: ChunkCoord::new(0, 1),
                },
                true,
            )
            .unwrap();
        terrains.save_dirty(&root).unwrap();
        let saved = terrains.by_slot(slot).unwrap().terrain().clone();
        assert_eq!(read(), far_data(&saved));
        assert!(terrains.is_expected_write("island.chunks/far.rvetfar", &root));

        // An unchanged terrain writes nothing while the file is current.
        fs::write(&far_file, b"marker").unwrap();
        terrains.save_dirty(&root).unwrap();
        assert_eq!(fs::read(&far_file).unwrap(), b"marker");

        for stale in [None, Some(far_data(&original).encode().unwrap())] {
            match stale {
                Some(bytes) => fs::write(&far_file, bytes).unwrap(),
                None => fs::remove_file(&far_file).unwrap(),
            }
            let (mut terrains, _) = EditorTerrains::load_for_document(&doc, &root).unwrap();
            assert!(!terrains.is_dirty());
            assert!(!entry_touches_path(
                terrains.by_slot(slot).unwrap(),
                "island.chunks/far.rvetfar"
            ));
            terrains.save_dirty(&root).unwrap();
            assert_eq!(read(), far_data(&saved));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generation_corrupt_snapshot_leaves_terrain_unchanged() {
        let mut entries = EditorTerrains::default();
        let terrain = crate::terrain_brush::tests::fixture(&[ChunkCoord::new(0, 0)]);
        let slot = entries
            .add_loaded("Terrain.rveterrain".into(), terrain.clone())
            .unwrap();
        let revision = entries.by_slot(slot).unwrap().revision();
        let valid = TerrainSnapshot::capture(&terrain).unwrap();
        let edit = TerrainEdit::Generate {
            slot,
            before_manifest: terrain.desc().clone(),
            after_manifest: terrain.desc().clone(),
            before: valid,
            after: Arc::new(TerrainSnapshot::Memory(vec![(
                ChunkCoord::new(0, 0),
                vec![0; 8],
            )])),
        };
        assert!(entries.apply_edit(&edit, true).is_err());
        assert_eq!(entries.by_slot(slot).unwrap().terrain(), &terrain);
        assert_eq!(entries.by_slot(slot).unwrap().revision(), revision);
    }

    #[cfg(unix)]
    #[test]
    fn terrain_legacy_cache_never_follows_a_link_outside_the_asset_root() {
        let root = root("far-link");
        let assets = root.join("Assets");
        let path = VirtualPath::parse("land.rveterrain").unwrap();
        let far = assets.join(far_relative_path(&path).unwrap());
        fs::create_dir_all(far.parent().unwrap()).unwrap();
        let outside = root.join("foreign");
        let bytes = far_data(&terrain()).encode().unwrap();
        fs::write(&outside, &bytes).unwrap();
        std::os::unix::fs::symlink(&outside, &far).unwrap();
        assert!(read_far(&assets, &path).is_none());
        assert_eq!(fs::read(outside).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loads_each_shared_path_once_and_recovers_a_save_journal() {
        let root = root("load");
        let path = "terrains/island.rveterrain";
        let original = terrain();
        write_fixture(&root, path, &original);
        let manifest = root.join(path);
        let backup = root.join("terrains/island.rveterrain.save-bak-test");
        fs::rename(&manifest, &backup).unwrap();
        let journal = Journal {
            entries: vec![JournalEntry {
                target: path.to_owned(),
                temporary: None,
                backup: "terrains/island.rveterrain.save-bak-test".to_owned(),
                had_target: true,
            }],
        };
        let journal_file = root.join(journal_path(path).unwrap());
        fs::create_dir_all(journal_file.parent().unwrap()).unwrap();
        fs::write(&journal_file, serde_json::to_vec(&journal).unwrap()).unwrap();
        let doc = SceneDocument::parse(
            "main.rvescene",
            &format!(
                "[[assets]]\npath = \"/{path}\"\n\n[[objects]]\nid = \"a\"\nstatic = true\n[objects.terrain]\nterrain = \"/{path}\"\n\n[[objects]]\nid = \"b\"\nstatic = true\n[objects.terrain]\nterrain = \"/{path}\"\n\n[[objects]]\nid = \"camera\"\n[objects.camera]\n"
            ),
        )
        .unwrap();
        let (loaded, warnings) = EditorTerrains::load_for_document(&doc, &root).unwrap();
        assert_eq!(loaded.iter().count(), 1);
        assert_eq!(loaded.by_path(path).unwrap().terrain(), &original);
        assert_eq!(warnings.len(), 1);
        assert!(!journal_file.exists());
        assert!(!backup.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn loads_saves_and_tracks_terrain_with_uppercase_extension() {
        let root = root("uppercase-extension");
        let path = "terrains/Upper-Island.RVETERRAIN";
        let original = terrain();
        write_fixture(&root, path, &original);

        let mut terrains = EditorTerrains::default();
        let slot = terrains.load_path(&root, path).unwrap();
        assert_eq!(terrains.touched_by("terrains/Upper-Island.chunks"), [slot]);
        let edit = TerrainEdit::AddChunk {
            slot,
            coord: ChunkCoord::new(1, 0),
        };
        terrains.apply_edit(&edit, true).unwrap();
        let expected = terrains.by_slot(slot).unwrap().terrain().clone();
        terrains.save_dirty(&root).unwrap();

        let (saved, _) = load_entry(&root, path, slot).unwrap();
        assert_ne!(saved.terrain(), &original);
        assert_eq!(saved.terrain(), &expected);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_save_after_each_file_operation_leaves_a_consistent_file_set() {
        for removing in [false, true] {
            let path = "island.rveterrain";
            let present = GeneratorState::Loaded(GeneratorSettings::default());
            let old_generator = if removing {
                present.clone()
            } else {
                GeneratorState::Missing
            };
            let new_generator = if removing {
                GeneratorState::Missing
            } else {
                present
            };
            let old = terrain();
            let mut new = terrain();
            new.remove_chunk(ChunkCoord::new(0, 0)).unwrap();
            new.add_chunk(ChunkCoord::new(0, 1)).unwrap();
            let entry = EditorTerrain {
                slot: 0,
                path: path.to_owned(),
                terrain: new.clone().into(),
                dirty: true,
                upload: Default::default(),
                generation_snapshot: None,
                revision: 1,
                render_error: None,
                disk_chunks: Arc::new(old.desc().chunks.iter().copied().collect()),
                disk: Disk::new(),
                created_files: BTreeMap::new(),
                far_outdated: false,
                manifest_render_dirty: false,
                changed_chunks: Default::default(),
                brush_changes: Default::default(),
                generator: new_generator.clone(),
                saved_generator: old_generator.clone(),
            };
            let (writes, deletes, _) =
                serialized_changes(Path::new("unused-assets-root"), &entry).unwrap();
            let probe_root = root("operation-count");
            write_fixture(&probe_root, path, &old);
            if let GeneratorState::Loaded(settings) = &old_generator {
                fs::write(
                    probe_root.join(generator_path(path)),
                    settings.to_toml().unwrap(),
                )
                .unwrap();
            }
            let mut probe_ops = FileOps::new(None);
            write_transaction_with_ops(
                &probe_root,
                &journal_path(path).unwrap(),
                writes.clone(),
                &deletes,
                &mut probe_ops,
                &mut Vec::new(),
            )
            .unwrap();
            let operation_count = probe_ops.count;
            fs::remove_dir_all(probe_root).unwrap();

            for fail_after in 1..=operation_count {
                let root = root(&format!("rollback-{fail_after}"));
                write_fixture(&root, path, &old);
                if let GeneratorState::Loaded(settings) = &old_generator {
                    fs::write(root.join(generator_path(path)), settings.to_toml().unwrap())
                        .unwrap();
                }
                let mut ops = FileOps::new(Some(fail_after));
                let mut auxiliary = Vec::new();
                let _ = write_transaction_with_ops(
                    &root,
                    &journal_path(path).unwrap(),
                    writes.clone(),
                    &deletes,
                    &mut ops,
                    &mut auxiliary,
                );
                assert!(ops.failed_after.contains(&fail_after));
                assert!(auxiliary.iter().all(|name| {
                    (is_save_temporary(name)
                        || name.ends_with(SAVE_JOURNAL)
                        || name.ends_with(".save-journal.commit"))
                        && !root.join(name).exists()
                }));
                let (reloaded, _) = load_entry(&root, path, 0).unwrap();
                assert!(
                    reloaded.terrain() == &old || reloaded.terrain() == &new,
                    "failure point {fail_after} left a mixed terrain file set"
                );
                assert_eq!(
                    fs::read(root.join("island.chunks/far.rvetfar")).unwrap(),
                    far_data(reloaded.terrain()).encode().unwrap(),
                    "failure point {fail_after} left far data of another version"
                );
                assert!(!reloaded.far_outdated);
                assert_eq!(
                    reloaded.generator(),
                    if reloaded.terrain() == &new {
                        &entry.generator
                    } else {
                        &old_generator
                    }
                );
                assert!(!root.join("island.chunks/.save-journal").exists());
                assert!(!root.join("island.chunks/.save-journal.commit").exists());
                fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[test]
    fn rollback_failure_keeps_the_journal_and_remaining_backups_for_recovery() {
        let path = "island.rveterrain";
        let old = terrain();
        let mut new = terrain();
        new.remove_chunk(ChunkCoord::new(0, 0)).unwrap();
        new.add_chunk(ChunkCoord::new(0, 1)).unwrap();
        let entry = EditorTerrain {
            slot: 0,
            path: path.to_owned(),
            terrain: new.into(),
            dirty: true,
            upload: Default::default(),
            generation_snapshot: None,
            revision: 1,
            render_error: None,
            disk_chunks: Arc::new(old.desc().chunks.iter().copied().collect()),
            disk: Disk::new(),
            created_files: BTreeMap::new(),
            far_outdated: false,
            manifest_render_dirty: false,
            changed_chunks: Default::default(),
            brush_changes: Default::default(),
            generator: GeneratorState::Missing,
            saved_generator: GeneratorState::Missing,
        };
        let (writes, deletes, _) =
            serialized_changes(Path::new("unused-assets-root"), &entry).unwrap();
        for fail_before in [12, 13, 14, 15, 16, 17, 18] {
            let root = root(&format!("rollback-failure-{fail_before}"));
            write_fixture(&root, path, &old);
            let mut ops = FileOps::with_before_failure(11, fail_before);
            let result = write_transaction_with_ops(
                &root,
                &journal_path(path).unwrap(),
                writes.clone(),
                &deletes,
                &mut ops,
                &mut Vec::new(),
            );
            assert!(result.is_err(), "rollback operation {fail_before}");
            assert!(ops.failed_after.contains(&11));
            assert!(ops.failed_before.contains(&fail_before));
            let journal_file = root.join("island.chunks/.save-journal");
            assert!(
                journal_file.exists(),
                "failed rollback operation {fail_before} must remain recoverable"
            );
            if fail_before == 12 {
                let has_backup = [&root, &root.join("island.chunks")]
                    .into_iter()
                    .any(|folder| {
                        fs::read_dir(folder).unwrap().any(|entry| {
                            entry
                                .unwrap()
                                .file_name()
                                .to_string_lossy()
                                .contains("save-bak-")
                        })
                    });
                assert!(has_backup);
            }

            let (reloaded, recovered) = load_entry(&root, path, 0).unwrap();
            assert!(recovered);
            assert_eq!(reloaded.terrain(), &old);
            assert!(!journal_file.exists());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn backup_cleanup_failure_keeps_commit_marker_until_reload() {
        let path = "island.rveterrain";
        let old = terrain();
        let mut new = terrain();
        new.remove_chunk(ChunkCoord::new(0, 0)).unwrap();
        new.add_chunk(ChunkCoord::new(0, 1)).unwrap();
        let entry = EditorTerrain {
            slot: 0,
            path: path.to_owned(),
            terrain: new.clone().into(),
            dirty: true,
            upload: Default::default(),
            generation_snapshot: None,
            revision: 1,
            render_error: None,
            disk_chunks: Arc::new(old.desc().chunks.iter().copied().collect()),
            disk: Disk::new(),
            created_files: BTreeMap::new(),
            far_outdated: false,
            manifest_render_dirty: false,
            changed_chunks: Default::default(),
            brush_changes: Default::default(),
            generator: GeneratorState::Missing,
            saved_generator: GeneratorState::Missing,
        };
        let (writes, deletes, _) =
            serialized_changes(Path::new("unused-assets-root"), &entry).unwrap();
        let root = root("cleanup-failure");
        write_fixture(&root, path, &old);
        let mut ops = FileOps::with_remove_failure();
        let result = write_transaction_with_ops(
            &root,
            &journal_path(path).unwrap(),
            writes,
            &deletes,
            &mut ops,
            &mut Vec::new(),
        );
        assert!(result.is_err());
        let journal_file = root.join("island.chunks/.save-journal");
        let commit_marker = commit_marker_path(&journal_file);
        assert!(journal_file.exists());
        assert!(commit_marker.exists());
        assert!(
            [&root, &root.join("island.chunks")]
                .into_iter()
                .any(|folder| {
                    fs::read_dir(folder).unwrap().any(|entry| {
                        entry
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .contains("save-bak-")
                    })
                }),
            "a backup cleanup failure leaves a backup for recovery"
        );

        let (reloaded, recovered) = load_entry(&root, path, 0).unwrap();
        assert!(recovered);
        assert_eq!(reloaded.terrain(), &new);
        assert!(!journal_file.exists());
        assert!(!commit_marker.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_auxiliary_watcher_events_do_not_clear_undo_history() {
        use crate::scene_edit::{EditorScene, no_prefabs};

        let root = root("watcher-save");
        let path = "island.rveterrain";
        write_fixture(&root, path, &terrain());
        let source = format!(
            "[[assets]]\npath = \"/{path}\"\n\n[[objects]]\nid = \"terrain\"\nstatic = true\n[objects.terrain]\nterrain = \"/{path}\"\n\n[[objects]]\nid = \"camera\"\n[objects.camera]\n"
        );
        let mut scene = EditorScene::parse(
            VirtualPath::parse("main.rvescene").unwrap(),
            &source,
            no_prefabs(),
        )
        .unwrap();
        scene.load_terrains(&root).unwrap();
        let slot = scene.terrains().slot_for_path(path).unwrap();
        scene
            .apply_terrain_edit(TerrainEdit::AddChunk {
                slot,
                coord: ChunkCoord::new(1, 0),
            })
            .unwrap();
        scene.terrains_mut().save_dirty(&root).unwrap();
        assert!(scene.can_undo());

        let expected = scene.terrains().clone().take_expected_writes();
        assert!(expected.contains_key("island.chunks/.save-journal"));
        assert!(expected.keys().any(|path| path.contains("save-tmp-")));
        assert!(expected.keys().any(|path| path.contains("save-bak-")));
        let mut changes = AssetChanges::default();
        changes.paths.extend(
            expected
                .keys()
                .map(|path| VirtualPath::parse(path).unwrap()),
        );
        changes
            .directory_paths
            .insert(VirtualPath::parse("island.chunks").unwrap());
        let affected = scene.terrains_mut().inspect_changes(&changes, &root).1;
        for slot in affected {
            if !scene.terrains().by_slot(slot).unwrap().is_dirty() {
                scene.reload_terrain_from_disk(slot, &root).unwrap();
            }
        }
        assert!(scene.can_undo(), "the Save watcher batch is editor-owned");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manifest_edits_save_and_reload_with_the_expected_values() {
        let root = root("history");
        let path = "island.rveterrain";
        write_fixture(&root, path, &terrain());
        let doc = SceneDocument::parse(
            "main.rvescene",
            "[[assets]]\npath = \"/island.rveterrain\"\n[[objects]]\nid = \"terrain\"\nstatic = true\n[objects.terrain]\nterrain = \"/island.rveterrain\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let (mut terrains, _) = EditorTerrains::load_for_document(&doc, &root).unwrap();
        let slot = terrains.slot_for_path(path).unwrap();
        let before = terrains.by_slot(slot).unwrap().terrain().desc().clone();
        let mut after = before.clone();
        after.render = Some(TerrainRenderSettings {
            lod_base_distance: Some(90.0),
            ..TerrainRenderSettings::default()
        });
        let edit = TerrainEdit::SetManifest {
            slot,
            before,
            after,
        };
        terrains.apply_edit(&edit, true).unwrap();
        assert!(terrains.is_dirty());
        terrains.save_dirty(&root).unwrap();
        assert!(!terrains.is_dirty());
        assert!(terrains.is_expected_write(path, &root));
        assert!(terrains.is_expected_write("island.chunks", &root));
        terrains.reload(slot, &root).unwrap();
        assert_eq!(
            terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .desc()
                .render
                .as_ref()
                .unwrap()
                .lod_base_distance,
            Some(90.0)
        );
        terrains.apply_edit(&edit, false).unwrap();
        assert!(
            terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .desc()
                .render
                .is_none()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_remap_updates_loaded_manifest_paths_and_marks_terrain_dirty() {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(
            0,
            "Default",
            "/terrains/albedo.png",
        )]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let mut terrains = EditorTerrains::default();
        let slot = terrains
            .add_loaded(
                "terrains/island.rveterrain".to_owned(),
                Terrain::new(desc).unwrap(),
            )
            .unwrap();

        assert!(
            terrains
                .remap_paths(&crate::asset_refs::PathRemap::new("terrains", "world"))
                .unwrap()
        );
        let terrain = terrains.by_slot(slot).unwrap();
        assert_eq!(terrain.path(), "world/island.rveterrain");
        assert_eq!(
            terrain.terrain().desc().layers[0].albedo,
            "/world/albedo.png"
        );
        assert!(terrain.is_dirty());
        assert!(terrain.manifest_render_dirty());
        assert!(terrains.by_path("terrains/island.rveterrain").is_none());
        assert!(terrains.by_path("world/island.rveterrain").is_some());
    }

    #[test]
    fn add_and_remove_chunk_edits_restore_the_exact_chunk() {
        let root = root("chunk-history");
        let mut terrains = EditorTerrains::default();
        let slot = terrains
            .add_loaded("island.rveterrain".to_owned(), terrain())
            .unwrap();
        let coord = ChunkCoord::new(1, 0);
        let add = TerrainEdit::AddChunk { slot, coord };
        terrains.apply_edit(&add, true).unwrap();
        let chunk = terrains
            .by_slot(slot)
            .unwrap()
            .terrain()
            .chunk(coord)
            .unwrap()
            .clone();
        terrains.apply_edit(&add, false).unwrap();
        assert!(
            terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunk(coord)
                .is_none()
        );
        terrains.apply_edit(&add, true).unwrap();
        assert_eq!(
            terrains.by_slot(slot).unwrap().terrain().chunk(coord),
            Some(&chunk)
        );
        let remove = TerrainEdit::RemoveChunk { slot, chunk };
        terrains.apply_edit(&remove, true).unwrap();
        assert!(
            terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunk(coord)
                .is_none()
        );
        terrains.apply_edit(&remove, false).unwrap();
        assert_eq!(
            terrains.by_slot(slot).unwrap().terrain().chunk(coord),
            Some(&TerrainChunk::new(coord, 0).unwrap())
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generator_save_roundtrip_missing_undo_and_invalid_file() {
        let root = root("generator-save");
        let path = "island.rveterrain";
        write_fixture(&root, path, &terrain());
        let original = fs::read(root.join(path)).unwrap();
        let mut entries = EditorTerrains::default();
        let slot = entries.load_path(&root, path).unwrap();
        entries.save_dirty(&root).unwrap();
        assert!(!root.join(generator_path(path)).exists());
        assert_eq!(fs::read(root.join(path)).unwrap(), original);
        let after = GeneratorState::Loaded(GeneratorSettings {
            seed: 42,
            ..Default::default()
        });
        let edit = TerrainEdit::SetGenerator {
            slot,
            before: GeneratorState::Missing,
            after: after.clone(),
        };
        entries
            .entries
            .get_mut(&slot)
            .unwrap()
            .manifest_render_dirty = false;
        entries
            .entries
            .get_mut(&slot)
            .unwrap()
            .changed_chunks
            .clear();
        let revision = entries.by_slot(slot).unwrap().revision();
        entries.apply_edit(&edit, true).unwrap();
        assert_eq!(entries.by_slot(slot).unwrap().revision(), revision);
        assert!(!entries.by_slot(slot).unwrap().manifest_render_dirty());
        assert!(entries.by_slot(slot).unwrap().changed_chunks().is_empty());
        let (writes, deletes, _) = serialized_changes(
            Path::new("unused-assets-root"),
            entries.by_slot(slot).unwrap(),
        )
        .unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, generator_path(path));
        assert!(deletes.is_empty());
        entries.save_dirty(&root).unwrap();
        assert_eq!(load_entry(&root, path, slot).unwrap().0.generator(), &after);
        assert!(entries.is_expected_write(&generator_path(path), &root));
        entries.apply_edit(&edit, false).unwrap();
        entries.save_dirty(&root).unwrap();
        assert!(!root.join(generator_path(path)).exists());
        fs::write(root.join(generator_path(path)), "broken = [").unwrap();
        entries.reload(slot, &root).unwrap();
        assert!(matches!(
            entries.by_slot(slot).unwrap().generator(),
            GeneratorState::Invalid(_)
        ));
        assert!(entries.apply_edit(&edit, true).is_err());
        entries
            .apply_edit(
                &TerrainEdit::AddChunk {
                    slot,
                    coord: ChunkCoord::new(2, 0),
                },
                true,
            )
            .unwrap();
        entries.save_dirty(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join(generator_path(path))).unwrap(),
            "broken = ["
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn committed_generated_demo_matches_its_settings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/demo-game/Assets");
        let desc = TerrainDesc::from_toml(
            &fs::read_to_string(root.join("terrain/generated.rveterrain")).unwrap(),
        )
        .unwrap();
        let settings = GeneratorSettings::from_toml(
            &fs::read_to_string(root.join("terrain/generated.rveterraingen")).unwrap(),
        )
        .unwrap();
        let plan = engine_terrain_gen::prepare(settings, desc, None, None).unwrap();
        let terrain = plan
            .generate(2, |_| {}, &std::sync::atomic::AtomicBool::new(false))
            .unwrap();
        assert_eq!(terrain.chunks().len(), 4);
        for (coord, chunk) in terrain.chunks() {
            let committed = fs::read(root.join(format!(
                "terrain/generated.chunks/c_{}_{}.rvetchunk",
                coord.x, coord.z
            )))
            .unwrap();
            assert_eq!(chunk.encode().unwrap(), committed, "chunk {coord:?}");
        }
    }
}

#[cfg(test)]
mod retirement_tests {
    #[test]
    fn retired_data_is_released_off_caller_thread() {
        struct Probe(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.send(std::thread::current().id()).unwrap();
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let terrain = std::sync::Arc::new(
            engine_terrain::Terrain::new(engine_terrain::TerrainDesc::new(vec![
                engine_terrain::TerrainLayer::new(0, "Ground", "a.png"),
            ]))
            .unwrap(),
        );
        let snapshot = super::TerrainSnapshot::capture(&terrain).unwrap();
        let old = std::sync::Arc::downgrade(&terrain);
        let old_snapshot = std::sync::Arc::downgrade(&snapshot);
        super::release_generated_data((terrain, snapshot, Probe(tx)));
        assert_ne!(rx.recv().unwrap(), std::thread::current().id());
        assert!(old.upgrade().is_none());
        assert!(old_snapshot.upgrade().is_none());
    }
}
