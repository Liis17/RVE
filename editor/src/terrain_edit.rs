//! Terrain data owned by the open editor scene and its transactional file persistence.

use crate::asset_watch::AssetChanges;
use engine_files::VirtualPath;
use engine_scene::SceneDocument;
use engine_terrain::{
    ChunkCoord, Terrain, TerrainChunk, TerrainDesc, TerrainFar, TerrainFarSource,
};
use engine_terrain_gen::GeneratorSettings;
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
pub(crate) const MAX_TERRAIN_CHUNKS: usize = 1024;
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
pub struct TerrainSnapshot(Vec<(ChunkCoord, Vec<u8>)>);

impl TerrainSnapshot {
    pub fn capture(terrain: &Terrain) -> Result<Arc<Self>, String> {
        let chunks = terrain.chunks().collect::<Vec<_>>();
        Ok(Arc::new(Self(parallel_map(&chunks, |(coord, chunk)| {
            Ok((**coord, chunk.encode().map_err(|e| e.to_string())?))
        })?)))
    }

    pub fn byte_len(&self) -> usize {
        self.0.iter().map(|(_, bytes)| bytes.len()).sum()
    }

    fn restore(&self, desc: TerrainDesc) -> Result<Terrain, String> {
        let chunks = parallel_map(&self.0, |(coord, bytes)| {
            TerrainChunk::decode(bytes, *coord).map_err(|e| e.to_string())
        })?;
        Terrain::from_parts(desc, chunks).map_err(|e| e.to_string())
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
        slot: u64,
        path: String,
        terrain: Terrain,
        created_files: BTreeMap<String, Vec<u8>>,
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
            | Self::Stroke { slot, .. }
            | Self::RemoveFoliageType { slot, .. }
            | Self::AddChunk { slot, .. }
            | Self::RemoveChunk { slot, .. }
            | Self::SetManifest { slot, .. }
            | Self::RemoveLayer { slot, .. }
            | Self::CreateTerrain { slot, .. } => *slot,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EditorTerrain {
    slot: u64,
    path: String,
    terrain: Arc<Terrain>,
    dirty: bool,
    generator: GeneratorState,
    saved_generator: GeneratorState,
    revision: u64,
    generation_snapshot: Option<(u64, Arc<TerrainSnapshot>)>,
    render_error: Option<String>,
    disk_chunks: BTreeSet<ChunkCoord>,
    created_files: BTreeMap<String, Vec<u8>>,
    /// The derived far data file is missing or was not built from the chunk files on disk.
    far_outdated: bool,
    manifest_render_dirty: bool,
    changed_chunks: BTreeSet<ChunkCoord>,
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

pub(crate) fn surface_brushes_available(chunk_count: usize) -> bool {
    chunk_count.saturating_add(16) <= 1024
}

pub enum TerrainPublication<T> {
    Deferred,
    Published { resource: T, complete: bool },
}

impl EditorTerrain {
    pub(crate) fn preview_entry(&self, terrain: Terrain, revision: u64) -> Self {
        let mut entry = self.clone();
        entry.terrain = Arc::new(terrain);
        entry.revision = revision;
        entry.render_error = None;
        entry
    }

    pub fn slot(&self) -> u64 {
        self.slot
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn generation_snapshot(&self) -> Option<Arc<TerrainSnapshot>> {
        self.generation_snapshot
            .as_ref()
            .filter(|(revision, _)| *revision == self.revision)
            .map(|(_, snapshot)| snapshot.clone())
    }

    pub fn terrain_arc(&self) -> Arc<Terrain> {
        self.terrain.clone()
    }

    pub fn terrain(&self) -> &Terrain {
        &self.terrain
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
        surface_brushes_available(self.terrain.desc().chunks.len())
    }

    pub fn changed_chunks(&self) -> &BTreeSet<ChunkCoord> {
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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
    expected_writes: HashMap<String, Option<WriteFingerprint>>,
    next_slot: u64,
    next_revision: u64,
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
        let mut result = Self::default();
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
            entry.revision = result.allocate_revision();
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
            expected_writes: self.expected_writes.clone(),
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
            entry.revision = result.allocate_revision();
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

    pub fn load_path(&mut self, assets_root: &Path, path: &str) -> Result<u64, String> {
        if let Some(slot) = self.by_path.get(path) {
            return Ok(*slot);
        }
        let slot = self.next_slot;
        let (mut entry, _) = load_entry(assets_root, path, slot)?;
        entry.revision = self.allocate_revision();
        let slot = entry.slot;
        self.by_path.insert(path.to_owned(), slot);
        self.entries.insert(slot, entry);
        self.next_slot = self.next_slot.saturating_add(1);
        Ok(slot)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut EditorTerrain> {
        self.entries.values_mut()
    }

    pub fn take_expected_writes(&mut self) -> HashMap<String, Option<WriteFingerprint>> {
        std::mem::take(&mut self.expected_writes)
    }

    pub fn register_expected_writes(&mut self, writes: HashMap<String, Option<WriteFingerprint>>) {
        self.expected_writes.extend(writes);
    }

    #[allow(dead_code)]
    pub fn slot_for_path(&self, path: &str) -> Option<u64> {
        self.by_path.get(path).copied()
    }

    pub fn apply_edit(&mut self, edit: &TerrainEdit, forward: bool) -> Result<(), String> {
        if let TerrainEdit::CreateTerrain {
            slot,
            path,
            terrain,
            created_files,
        } = edit
        {
            if forward {
                if self.by_path.contains_key(path) {
                    return Err(format!("terrain asset {path} is already loaded"));
                }
                let changed_chunks = terrain.desc().chunks.iter().copied().collect();
                let revision = self.allocate_revision();
                self.entries.insert(
                    *slot,
                    EditorTerrain {
                        slot: *slot,
                        path: path.clone(),
                        terrain: Arc::new(terrain.clone()),
                        dirty: !created_files.is_empty(),
                        revision,
                        generation_snapshot: None,
                        render_error: None,
                        disk_chunks: BTreeSet::new(),
                        created_files: created_files.clone(),
                        far_outdated: false,
                        manifest_render_dirty: true,
                        changed_chunks,
                        brush_changes: Default::default(),
                        generator: GeneratorState::Missing,
                        saved_generator: GeneratorState::Missing,
                    },
                );
                self.by_path.insert(path.clone(), *slot);
                self.next_slot = self.next_slot.max(slot.saturating_add(1));
            } else {
                let Some(entry) = self.entries.remove(slot) else {
                    return Err(format!("terrain slot {slot} is not loaded"));
                };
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
            let terrain = Arc::new(snapshot.restore(desc.clone())?);
            return self.replace_generated(*slot, terrain, snapshot.clone());
        }
        let revision = self.allocate_revision();
        let entry = self
            .entries
            .get_mut(&edit.slot())
            .ok_or_else(|| format!("terrain slot {} is not loaded", edit.slot()))?;
        match edit {
            TerrainEdit::AddChunk { coord, .. } if forward => {
                if entry.terrain.desc().chunks.len() >= MAX_TERRAIN_CHUNKS {
                    return Err(format!(
                        "terrain has reached the maximum of {MAX_TERRAIN_CHUNKS} chunks"
                    ));
                }
                Arc::make_mut(&mut entry.terrain)
                    .add_chunk(*coord)
                    .map_err(|error| error.to_string())?;
            }
            TerrainEdit::AddChunk { coord, .. } => {
                Arc::make_mut(&mut entry.terrain)
                    .remove_chunk(*coord)
                    .map_err(|error| error.to_string())?;
            }
            TerrainEdit::RemoveChunk { chunk, .. } if forward => {
                Arc::make_mut(&mut entry.terrain)
                    .remove_chunk(chunk.coord())
                    .map_err(|error| error.to_string())?;
            }
            TerrainEdit::RemoveChunk { chunk, .. } => {
                Arc::make_mut(&mut entry.terrain)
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
                Arc::make_mut(&mut entry.terrain)
                    .replace_chunks(chunks)
                    .map_err(|e| e.to_string())?;
            }
            TerrainEdit::RemoveFoliageType { type_id, .. } if forward => {
                Arc::make_mut(&mut entry.terrain)
                    .remove_foliage_type(*type_id)
                    .map_err(|e| e.to_string())?;
            }
            TerrainEdit::RemoveFoliageType { before, chunks, .. } => {
                entry.terrain = Terrain::from_parts(before.clone(), chunks.clone())
                    .map(Arc::new)
                    .map_err(|e| e.to_string())?;
            }
            TerrainEdit::SetManifest { before, after, .. } => {
                let desc = if forward { after } else { before };
                entry.terrain = Arc::new(terrain_with_desc(&entry.terrain, desc.clone())?);
            }
            TerrainEdit::RemoveLayer { layer_id, .. } if forward => {
                Arc::make_mut(&mut entry.terrain)
                    .remove_layer(*layer_id)
                    .map_err(|error| error.to_string())?;
            }
            TerrainEdit::RemoveLayer { before, chunks, .. } => {
                entry.terrain = Terrain::from_parts(before.clone(), chunks.clone())
                    .map(Arc::new)
                    .map_err(|error| error.to_string())?;
            }
            TerrainEdit::Generate { .. }
            | TerrainEdit::CreateTerrain { .. }
            | TerrainEdit::SetGenerator { .. } => unreachable!(),
        }
        match edit {
            TerrainEdit::Stroke { changes, .. } => {
                entry.brush_changes.merge(changes);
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
                entry.changed_chunks.insert(*coord);
                // Topology replaces the whole heightfield, including any pending brush region.
                entry
                    .brush_changes
                    .heights
                    .insert(*coord, engine_terrain::GridRect::new(0, 0, 257, 257));
            }
            TerrainEdit::RemoveChunk { chunk, .. } => {
                entry.changed_chunks.insert(chunk.coord());
                entry
                    .brush_changes
                    .heights
                    .insert(chunk.coord(), engine_terrain::GridRect::new(0, 0, 257, 257));
            }
            TerrainEdit::SetManifest { .. } | TerrainEdit::RemoveLayer { .. } => {
                entry.manifest_render_dirty = true;
            }
            TerrainEdit::Generate { .. }
            | TerrainEdit::CreateTerrain { .. }
            | TerrainEdit::SetGenerator { .. } => unreachable!(),
        }
        entry.dirty = true;
        entry.revision = revision;
        entry.render_error = None;
        Ok(())
    }

    pub(crate) fn replace_generated(
        &mut self,
        slot: u64,
        terrain: Arc<Terrain>,
        snapshot: Arc<TerrainSnapshot>,
    ) -> Result<(), String> {
        if !self.entries.contains_key(&slot) {
            return Err("terrain slot is not loaded".into());
        }
        let revision = self.allocate_revision();
        let entry = self.entries.get_mut(&slot).unwrap();
        entry.changed_chunks = terrain.desc().chunks.iter().copied().collect();
        let old = std::mem::replace(&mut entry.terrain, terrain);
        let old_snapshot = entry.generation_snapshot.replace((revision, snapshot));
        release_generated_data((old, old_snapshot));
        entry.dirty = true;
        entry.revision = revision;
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
        let changes = stroke.update(Arc::make_mut(&mut entry.terrain), brush, point)?;
        if !changes.coords().is_empty() {
            entry.brush_changes.merge(&changes);
            entry.changed_chunks.extend(
                changes
                    .heights
                    .keys()
                    .chain(changes.weights.keys())
                    .chain(changes.foliage.keys())
                    .copied(),
            );
            entry.dirty = true;
            entry.revision = revision;
            entry.render_error = None;
        }
        Ok(changes)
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
        external
            .paths
            .retain(|path| !self.is_expected_write(path.as_str(), root));
        external
            .directory_paths
            .retain(|path| !self.is_expected_write(path.as_str(), root));
        external
    }

    pub fn is_expected_write(&mut self, relative_path: &str, assets_root: &Path) -> bool {
        let key = relative_path.trim_start_matches('/').replace('\\', "/");
        if let Some(expected) = self.expected_writes.get(&key) {
            let matches = expected_write_matches(expected, &assets_root.join(&key));
            if !matches {
                self.expected_writes.remove(&key);
            }
            return matches;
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

    pub fn affected_by_asset_changes(
        &mut self,
        changes: &AssetChanges,
        assets_root: &Path,
    ) -> BTreeSet<u64> {
        if changes.rescan {
            return self.entries.keys().copied().collect();
        }
        let mut affected = BTreeSet::new();
        for path in changes.paths.iter().chain(&changes.directory_paths) {
            if !self.is_expected_write(path.as_str(), assets_root) {
                affected.extend(self.touched_by(path.as_str()));
            }
        }
        affected
    }

    pub fn reload(&mut self, slot: u64, assets_root: &Path) -> Result<(), String> {
        let current = self
            .entries
            .get(&slot)
            .ok_or_else(|| format!("terrain slot {slot} is not loaded"))?;
        let path = current.path.clone();
        let (mut loaded, _) = load_entry(assets_root, &path, slot)?;
        loaded.revision = self.allocate_revision();
        loaded.manifest_render_dirty = true;
        loaded
            .changed_chunks
            .extend(loaded.terrain.desc().chunks.iter().copied());
        self.entries.insert(slot, loaded);
        Ok(())
    }

    pub fn creation_edit(
        &self,
        path: String,
        terrain: Terrain,
        created_files: BTreeMap<String, Vec<u8>>,
    ) -> Result<TerrainEdit, String> {
        if self.by_path.contains_key(&path) {
            return Err(format!("terrain asset {path} is already loaded"));
        }
        if terrain.desc().chunks.len() > MAX_TERRAIN_CHUNKS {
            return Err(format!("terrain has more than {MAX_TERRAIN_CHUNKS} chunks"));
        }
        Ok(TerrainEdit::CreateTerrain {
            slot: self.next_slot,
            path,
            terrain,
            created_files,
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
                Arc::new(terrain_with_desc(&entry.terrain, desc)?)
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
            entry.path = path;
            entry.terrain = terrain;
            entry.created_files = created_files;
            entry.dirty = true;
            entry.manifest_render_dirty = true;
            entry.revision = revision;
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

    pub fn save_dirty(&mut self, assets_root: &Path) -> Result<(), String> {
        let dirty = self
            .entries
            .values()
            .filter(|entry| entry.is_dirty() || entry.far_outdated)
            .map(|entry| entry.slot)
            .collect::<Vec<_>>();
        for slot in dirty {
            let entry = self.entries.get(&slot).expect("slot collected above");
            let entry_path = entry.path.clone();
            let (writes, deletes, current_chunks) = serialized_changes(assets_root, entry)?;
            let expected = writes
                .iter()
                .map(|(path, bytes)| (path.clone(), Some(WriteFingerprint::new(bytes))))
                .chain(deletes.iter().map(|path| (path.clone(), None)))
                .collect::<HashMap<_, _>>();
            let journal = journal_path(&entry_path)?;
            let mut affected_paths = BTreeSet::new();
            let result = write_transaction(
                assets_root,
                &journal,
                writes,
                deletes,
                None,
                &mut affected_paths,
            );
            self.track_expected_paths(assets_root, affected_paths);
            result.map_err(|error| format!("{entry_path}: {error}"))?;
            self.expected_writes.extend(expected);
            let entry = self.entries.get_mut(&slot).expect("slot collected above");
            entry.disk_chunks = current_chunks;
            entry.dirty = false;
            entry.far_outdated = false;
            entry.saved_generator = entry.generator.clone();
            entry.created_files.clear();
        }
        Ok(())
    }

    fn track_expected_paths(&mut self, assets_root: &Path, paths: BTreeSet<String>) {
        for path in paths {
            let expected = fs::read(assets_root.join(&path))
                .ok()
                .map(|bytes| WriteFingerprint::new(&bytes));
            self.expected_writes.insert(path, expected);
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
        let disk_chunks = terrain.desc().chunks.iter().copied().collect();
        let changed_chunks = terrain.desc().chunks.iter().copied().collect();
        self.entries.insert(
            slot,
            EditorTerrain {
                slot,
                path: path.clone(),
                terrain: Arc::new(terrain),
                dirty: false,
                revision,
                generation_snapshot: None,
                render_error: None,
                disk_chunks,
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
    if far_relative_path(&virtual_path).is_ok_and(|far| far == path) {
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
    let file = assets_root.join(relative_path);
    let journal = journal_path(path)?;
    let journal_file = assets_root.join(&journal);
    let recovered = if journal_file.exists() || commit_marker_path(&journal_file).exists() {
        recover_transaction(assets_root, &journal_file)?;
        true
    } else {
        false
    };
    let source = fs::read_to_string(&file).map_err(|error| format!("{path}: {error}"))?;
    let desc = TerrainDesc::from_toml(&source).map_err(|error| format!("{path}: {error}"))?;
    if desc.chunks.len() > MAX_TERRAIN_CHUNKS {
        return Err(format!(
            "{path}: тирейн содержит {} чанков, максимум {MAX_TERRAIN_CHUNKS}",
            desc.chunks.len()
        ));
    }
    let mut chunks = Vec::with_capacity(desc.chunks.len());
    let mut file_lens = BTreeMap::new();
    for &coord in &desc.chunks {
        let chunk_path = TerrainDesc::chunk_path(&virtual_path, coord)
            .map_err(|error| format!("{path}: {error}"))?;
        let chunk_relative = chunk_path.as_str().trim_start_matches('/');
        let bytes = fs::read(assets_root.join(chunk_relative))
            .map_err(|error| format!("{chunk_relative}: {error}"))?;
        file_lens.insert(coord, bytes.len() as u64);
        chunks.push(
            TerrainChunk::decode(&bytes, coord)
                .map_err(|error| format!("{chunk_relative}: {error}"))?,
        );
    }
    let terrain = Terrain::from_parts(desc, chunks).map_err(|error| format!("{path}: {error}"))?;
    let disk_chunks = terrain.desc().chunks.iter().copied().collect();
    let far_outdated = !read_far(assets_root, &virtual_path).is_some_and(|far| {
        far.is_current(terrain.desc(), |coord| file_lens.get(&coord).copied())
            && terrain.chunks().all(|(coord, chunk)| {
                far.chunk(*coord)
                    .is_some_and(|record| *record.content_hash() == chunk.content_hash())
            })
    });
    let generator = load_generator(assets_root, path);
    Ok((
        EditorTerrain {
            slot,
            path: path.to_owned(),
            changed_chunks: terrain.desc().chunks.iter().copied().collect(),
            brush_changes: Default::default(),
            generator: generator.clone(),
            saved_generator: generator.clone(),
            terrain: Arc::new(terrain),
            dirty: false,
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
    let path = far_relative_path(manifest_path).ok()?;
    TerrainFar::decode(&fs::read(assets_root.join(path)).ok()?).ok()
}

fn serialized_changes(
    assets_root: &Path,
    entry: &EditorTerrain,
) -> Result<SerializedChanges, String> {
    let manifest_path = entry.path.trim_start_matches('/').to_owned();
    let virtual_path = VirtualPath::parse(&entry.path).map_err(|error| error.to_string())?;
    let current_chunks = entry
        .terrain
        .desc()
        .chunks
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let mut writes = Vec::new();
    if entry.dirty || entry.far_outdated {
        let chunks = entry.terrain.chunks().collect::<Vec<_>>();
        let encoded = parallel_map(&chunks, |(coord, chunk)| {
            let bytes = chunk.encode().map_err(|error| error.to_string())?;
            Ok((**coord, bytes, chunk.content_hash()))
        })?;
        let sources = encoded
            .iter()
            .map(|(coord, bytes, content_hash)| {
                let source = TerrainFarSource {
                    file_len: bytes.len() as u64,
                    content_hash: *content_hash,
                };
                (*coord, source)
            })
            .collect();
        let far = TerrainFar::from_terrain(
            &entry.terrain,
            read_far(assets_root, &virtual_path).as_ref(),
            &sources,
        )
        .and_then(|far| far.encode())
        .map_err(|error| error.to_string())?;
        writes.push((far_relative_path(&virtual_path)?, far));
        for (coord, bytes, _) in encoded {
            let path = TerrainDesc::chunk_path(&virtual_path, coord).map_err(|e| e.to_string())?;
            writes.push((path.as_str().trim_start_matches('/').to_owned(), bytes));
        }
    }
    if entry.dirty {
        let manifest = entry
            .terrain
            .desc()
            .to_toml()
            .map_err(|error| error.to_string())?
            .into_bytes();
        writes.push((manifest_path, manifest));
        writes.extend(
            entry
                .created_files
                .iter()
                .map(|(path, bytes)| (path.trim_start_matches('/').to_owned(), bytes.clone())),
        );
    }
    let mut deletes = Vec::new();
    if entry.generator_is_dirty() {
        match &entry.generator {
            GeneratorState::Missing => deletes.push(generator_path(&entry.path)),
            GeneratorState::Loaded(settings) => writes.push((
                generator_path(&entry.path),
                settings.to_toml()?.into_bytes(),
            )),
            GeneratorState::Invalid(_) => {}
        }
    }
    for coord in entry.disk_chunks.difference(&current_chunks) {
        let path = TerrainDesc::chunk_path(&virtual_path, *coord).map_err(|e| e.to_string())?;
        deletes.push(path.as_str().trim_start_matches('/').to_owned());
    }
    Ok((writes, deletes, current_chunks))
}

type SerializedChanges = (Vec<(String, Vec<u8>)>, Vec<String>, BTreeSet<ChunkCoord>);

fn expected_write_matches(expected: &Option<WriteFingerprint>, path: &Path) -> bool {
    match (expected, fs::read(path)) {
        (Some(expected), Ok(actual)) => expected == &WriteFingerprint::new(&actual),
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
        fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))?;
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

fn write_transaction(
    assets_root: &Path,
    journal_relative: &str,
    writes: Vec<(String, Vec<u8>)>,
    deletes: Vec<String>,
    fail_after: Option<usize>,
    affected_paths: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut ops = FileOps::new(fail_after);
    write_transaction_with_ops(
        assets_root,
        journal_relative,
        writes,
        deletes,
        &mut ops,
        affected_paths,
    )
}

fn write_transaction_with_ops(
    assets_root: &Path,
    journal_relative: &str,
    writes: Vec<(String, Vec<u8>)>,
    deletes: Vec<String>,
    ops: &mut FileOps,
    affected_paths: &mut BTreeSet<String>,
) -> Result<(), String> {
    let journal_file = assets_root.join(journal_relative);
    let commit_marker = commit_marker_path(&journal_file);
    if journal_file.exists() || commit_marker.exists() {
        return Err(format!(
            "{}: незавершённый Save требует восстановления",
            journal_file.display(),
        ));
    }
    let transaction_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let mut content = BTreeMap::<String, Vec<u8>>::new();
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
        let file = assets_root.join(target);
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
    let journal_text = serde_json::to_vec(&journal).map_err(|error| error.to_string())?;
    let journal_tmp = sibling_name(
        &journal_file,
        &format!("save-tmp-{}.{}", std::process::id(), transaction_id),
    );
    affected_paths.insert(journal_relative.replace('\\', "/"));
    affected_paths.insert(relative_to_root(assets_root, &commit_marker)?);
    affected_paths.insert(relative_to_root(assets_root, &journal_tmp)?);
    for entry in &journal.entries {
        affected_paths.insert(entry.target.clone());
        affected_paths.insert(entry.backup.clone());
        if let Some(temporary) = &entry.temporary {
            affected_paths.insert(temporary.clone());
        }
    }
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
                ops.write(&assets_root.join(temporary), contents)?;
            }
        }
        if let Some(parent) = journal_file.parent()
            && !parent.exists()
        {
            ops.create_dir_all(parent)?;
        }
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
        ops.write(&commit_marker, b"committed")?;
        finalize_committed(assets_root, &journal, &journal_file, &commit_marker, ops)?;
        Ok(())
    })();
    if let Err(error) = operation {
        if commit_marker.exists()
            || (!journal_file.exists() && transaction_matches(&content, &deletes, assets_root))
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
    writes: &BTreeMap<String, Vec<u8>>,
    deletes: &[String],
    assets_root: &Path,
) -> bool {
    writes.iter().all(|(path, expected)| {
        fs::read(assets_root.join(path)).is_ok_and(|actual| actual == *expected)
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
            after: Arc::new(TerrainSnapshot(vec![(ChunkCoord::new(0, 0), vec![0; 8])])),
        };
        assert!(entries.apply_edit(&edit, true).is_err());
        assert_eq!(entries.by_slot(slot).unwrap().terrain(), &terrain);
        assert_eq!(entries.by_slot(slot).unwrap().revision(), revision);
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
                terrain: Arc::new(new.clone()),
                dirty: true,
                generation_snapshot: None,
                revision: 1,
                render_error: None,
                disk_chunks: old.desc().chunks.iter().copied().collect(),
                created_files: BTreeMap::new(),
                far_outdated: false,
                manifest_render_dirty: false,
                changed_chunks: BTreeSet::new(),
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
                deletes.clone(),
                &mut probe_ops,
                &mut BTreeSet::new(),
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
                let mut affected_paths = BTreeSet::new();
                let _ = write_transaction_with_ops(
                    &root,
                    &journal_path(path).unwrap(),
                    writes.clone(),
                    deletes.clone(),
                    &mut ops,
                    &mut affected_paths,
                );
                assert!(ops.failed_after.contains(&fail_after));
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
            terrain: Arc::new(new),
            dirty: true,
            generation_snapshot: None,
            revision: 1,
            render_error: None,
            disk_chunks: old.desc().chunks.iter().copied().collect(),
            created_files: BTreeMap::new(),
            far_outdated: false,
            manifest_render_dirty: false,
            changed_chunks: BTreeSet::new(),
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
                deletes.clone(),
                &mut ops,
                &mut BTreeSet::new(),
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
            terrain: Arc::new(new.clone()),
            dirty: true,
            generation_snapshot: None,
            revision: 1,
            render_error: None,
            disk_chunks: old.desc().chunks.iter().copied().collect(),
            created_files: BTreeMap::new(),
            far_outdated: false,
            manifest_render_dirty: false,
            changed_chunks: BTreeSet::new(),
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
            deletes,
            &mut ops,
            &mut BTreeSet::new(),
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

        let expected = &scene.terrains().expected_writes;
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
        let affected = scene
            .terrains_mut()
            .affected_by_asset_changes(&changes, &root);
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
