//! CPU-only background terrain generation. All document mutations happen in poll.
use crate::{
    scene_edit::EditorScene,
    terrain_edit::{
        GeneratorState, TerrainData, TerrainSnapshot,
        pages::{self, Pages, VersionWriter},
    },
};
use engine_terrain::{ChunkCoord, Terrain, TerrainChunk, TerrainDesc};
use engine_terrain_gen::{
    BaseSettings, Coarse, Draft, GeneratorSettings, GeoArea, Grid, Heightmap, Invalidated, Plan,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Generate,
    Layers,
    Foliage,
    RemoveLayer(u8),
    RemoveFoliage(u8),
}
impl Kind {
    fn removal(self) -> bool {
        matches!(self, Self::RemoveLayer(_) | Self::RemoveFoliage(_))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub overwritten: usize,
    pub created: usize,
    pub removed: usize,
    pub estimated_bytes: usize,
    /// Vertices beside roads that are steeper than requested, known after generation.
    pub steep_vertices: u64,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Previewing {
        stage: &'static str,
        fraction: f32,
    },
    PreviewReady {
        exact: bool,
        steep_vertices: u64,
    },
    Running {
        kind: Kind,
        stage: &'static str,
        fraction: f32,
    },
    Cancelling,
    Failed(String),
    Done(Summary),
}
#[derive(Clone)]
pub struct Input {
    settings: GeneratorSettings,
    captured_settings: GeneratorState,
    desc: TerrainDesc,
    root: PathBuf,
    slot: u64,
    registry: crate::terrain_edit::TerrainRegistryId,
    revision: u64,
    scene_revision: u64,
    path: String,
    scene_path: Option<String>,
    pages: Option<Arc<Pages>>,
    #[cfg(test)]
    panic_worker: bool,
}
impl Input {
    pub fn capture(scene: &EditorScene, slot: u64, root: PathBuf) -> Result<Self, String> {
        Self::for_action(scene, slot, root, Kind::Generate)
    }
    pub fn for_action(
        scene: &EditorScene,
        slot: u64,
        root: PathBuf,
        kind: Kind,
    ) -> Result<Self, String> {
        let entry = scene
            .terrains()
            .by_slot(slot)
            .ok_or("terrain slot is not loaded")?;
        let captured_settings = entry.generator().clone();
        // Removing a type is a manifest edit, independent of a generator
        // sidecar (which may itself need repair).
        let mut settings = if kind.removal() {
            GeneratorSettings::default()
        } else {
            captured_settings.settings()?
        };
        if kind == Kind::Generate && settings.grid.is_none() {
            let (lo, hi) = entry
                .data()
                .bounds()
                .ok_or("empty terrain requires an explicit grid")?;
            let min = [lo.x, lo.z];
            let max = [hi.x, hi.z];
            settings.grid = Some(Grid {
                origin: min,
                size: [
                    u32::try_from(i64::from(max[0]) - i64::from(min[0]) + 1)
                        .map_err(|_| "grid too wide")?,
                    u32::try_from(i64::from(max[1]) - i64::from(min[1]) + 1)
                        .map_err(|_| "grid too wide")?,
                ],
            });
        }
        settings.validate()?;
        settings.validate_rules(entry.desc())?;
        Ok(Self {
            settings,
            captured_settings,
            desc: if entry.pages().is_some() {
                pages::header(entry.desc())
            } else {
                entry.desc().clone()
            },
            root,
            slot,
            registry: scene.terrains().registry_id,
            revision: entry.revision(),
            scene_revision: scene.revision(),
            path: entry.path().into(),
            scene_path: scene.path().map(ToString::to_string),
            pages: entry.pages().cloned(),
            #[cfg(test)]
            panic_worker: false,
        })
    }
    fn current(&self, scene: &EditorScene) -> bool {
        self.scene_revision == scene.revision()
            && self.scene_path == scene.path().map(ToString::to_string)
            && self.preview_current(scene)
    }
    fn preview_current(&self, scene: &EditorScene) -> bool {
        self.registry == scene.terrains().registry_id
            && scene.terrains().by_slot(self.slot).is_some_and(|e| {
                e.generator() == &self.captured_settings
                    && e.revision() == self.revision
                    && e.path() == self.path
                    && match (&self.pages, e.pages()) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                        (None, None) => e.desc() == &self.desc,
                        _ => false,
                    }
            })
    }
    /// Whether the heightmap or the geo area may have changed on disk.
    fn sources_changed(&self, changes: &crate::asset_watch::AssetChanges) -> bool {
        let heightmap = match &self.settings.base {
            BaseSettings::Heightmap(heightmap) => Some(&heightmap.path),
            _ => None,
        };
        let geo = self.settings.geo.as_ref().map(|geo| &geo.path);
        heightmap.into_iter().chain(geo).any(|source| {
            let source = source.as_str().trim_start_matches('/');
            changes.rescan
                || changes
                    .paths
                    .iter()
                    .any(|path| path.as_str().trim_start_matches('/') == source)
                || changes.directory_paths.iter().any(|path| {
                    let directory = path.as_str().trim_matches('/');
                    directory.is_empty()
                        || source == directory
                        || source.starts_with(&format!("{directory}/"))
                })
        })
    }
    pub fn grid(&self) -> Grid {
        self.settings.grid.unwrap()
    }
    fn manifest(&self) -> &TerrainDesc {
        self.pages.as_deref().map_or(&self.desc, Pages::desc)
    }
    fn manual_preview(&self) -> bool {
        let count = self.grid().chunk_count().unwrap_or(usize::MAX);
        count > pages::EAGER
            || (!matches!(&self.captured_settings, GeneratorState::Loaded(s) if s.grid.is_some())
                && count > self.manifest().chunks.len())
    }
    fn estimate(
        &self,
        kind: Option<Kind>,
        threads: usize,
        retained: bool,
    ) -> Result<engine_terrain_gen::GenerationEstimate, String> {
        let occupied = self.manifest().chunks.len() as u64;
        let partial = kind.is_some_and(|k| k != Kind::Generate);
        let mut cost = if partial {
            engine_terrain_gen::GenerationEstimate {
                chunks: occupied as usize,
                working_bytes: (128 << 20) + occupied.saturating_mul(1024),
                version_bytes: occupied.saturating_mul(819200),
            }
        } else {
            self.settings.estimate(threads)?
        };
        if (!partial && retained) || kind.is_none() {
            let rect = preview_rect(self.grid(), self.grid().origin);
            // Exact relief, resampled tile and encoded worker inputs can coexist.
            cost.working_bytes = cost
                .working_bytes
                .saturating_add((rect.chunk_count()? as u64).saturating_mul(3 << 20));
        }
        Ok(cost)
    }
    pub fn requirements(&self, kind: Kind) -> Result<(u64, u64), String> {
        let estimate = self.estimate_with_sources(Some(kind), worker_count(), false)?;
        let input = if self.pages.is_some() {
            (self.manifest().chunks.len() as u64).saturating_mul(819200)
        } else {
            0
        };
        Ok((estimate.working_bytes, Self::staging_bytes(estimate, input)))
    }
    fn staging_bytes(cost: engine_terrain_gen::GenerationEstimate, previous: u64) -> u64 {
        // Unpinned sources, provisional output, Save staging and the derived grids.
        previous
            .saturating_add(cost.version_bytes.saturating_mul(2))
            .saturating_add((cost.chunks as u64).saturating_mul(65536))
    }
    fn estimate_with_sources(
        &self,
        kind: Option<Kind>,
        threads: usize,
        retained: bool,
    ) -> Result<engine_terrain_gen::GenerationEstimate, String> {
        let mut cost = self.estimate(kind, threads, retained)?;
        let partial = kind.is_some_and(|k| k != Kind::Generate);
        if let Some(g) = &self.settings.geo {
            let path = self.root.join(g.path.as_str().trim_start_matches('/'));
            if let Ok(meta) = std::fs::metadata(path) {
                cost.working_bytes = cost
                    .working_bytes
                    .saturating_add(meta.len().saturating_mul(2));
            }
        }
        if !partial && let BaseSettings::Heightmap(h) = &self.settings.base {
            let path = self.root.join(h.path.as_str().trim_start_matches('/'));
            let error = |e: std::io::Error| format!("heightmap {}: {e}", h.path);
            let file = std::fs::File::open(&path).map_err(error)?;
            let len = file.metadata().map_err(error)?.len();
            let decoded = if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("png"))
            {
                Heightmap::png_working_bytes(std::io::BufReader::new(file))
                    .map_err(|e| format!("heightmap {}: {e}", h.path))?
            } else {
                len
            };
            cost.working_bytes = cost
                .working_bytes
                .checked_add(len)
                .and_then(|n| n.checked_add(decoded))
                .ok_or("heightmap: input memory estimate overflow")?;
        }
        Ok(cost)
    }
    fn preflight(
        &self,
        kind: Option<Kind>,
        threads: usize,
        retained: bool,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let cost = self.estimate_with_sources(kind, threads, retained)?;
        cost.check_memory()?;
        if kind.is_some() && (self.pages.is_some() || cost.chunks > pages::EAGER) {
            let previous = match &self.pages {
                Some(p) => p.storage_to_pin(&|| cancel.load(Ordering::Acquire))?,
                None => 0,
            };
            pages::ensure_space(&self.root, Self::staging_bytes(cost, previous))?;
        }
        Ok(())
    }
    pub fn summary(&self, kind: Kind) -> Summary {
        if kind != Kind::Generate {
            return Summary {
                overwritten: self.manifest().chunks.len(),
                estimated_bytes: self.manifest().chunks.len().saturating_mul(80 * 1024),
                ..Default::default()
            };
        }
        let grid = self.settings.grid.unwrap();
        let overwritten = if let Some(pages) = &self.pages {
            if grid.validate().is_err() {
                return Summary {
                    estimated_bytes: usize::MAX,
                    ..Default::default()
                };
            }
            let last = |i: usize| (i64::from(grid.origin[i]) + i64::from(grid.size[i]) - 1) as i32;
            pages.area.count_in(
                ChunkCoord::new(grid.origin[0], grid.origin[1]),
                ChunkCoord::new(last(0), last(1)),
            )
        } else {
            self.manifest()
                .chunks
                .iter()
                .filter(|c| contains(grid, **c))
                .count()
        };
        let count = grid.chunk_count().unwrap_or(usize::MAX);
        Summary {
            overwritten,
            created: count - overwritten,
            removed: self.manifest().chunks.len() - overwritten,
            estimated_bytes: count.saturating_mul(80 * 1024),
            ..Default::default()
        }
    }
}
fn contains(g: Grid, c: ChunkCoord) -> bool {
    [c.x, c.z].iter().enumerate().all(|(a, &v)| {
        i64::from(v) >= i64::from(g.origin[a])
            && i64::from(v) < i64::from(g.origin[a]) + i64::from(g.size[a])
    })
}
pub fn preview_rect(grid: Grid, tile: [i32; 2]) -> Grid {
    let size = grid.size.map(|v| v.min(16));
    let origin = std::array::from_fn(|a| {
        let offset = (i64::from(tile[a]) - i64::from(grid.origin[a])).div_euclid(8) * 8;
        (i64::from(grid.origin[a]) + offset.clamp(0, i64::from(grid.size[a] - size[a]))) as i32
    });
    Grid { origin, size }
}
pub struct Preview {
    pub chunks: Arc<Vec<TerrainChunk>>,
    pub origin: [i32; 2],
    pub cell_multiplier: u32,
    pub bounds: Grid,
    steep_vertices: u64,
}
impl Preview {
    pub fn outline(&self, desc: &TerrainDesc) -> Vec<[glam::Vec3; 2]> {
        let lo = self.bounds.origin.map(|v| i64::from(v) * 256);
        let hi = std::array::from_fn::<_, 2, _>(|a| lo[a] + i64::from(self.bounds.size[a]) * 256);
        let point = |v: [i64; 2]| {
            let local = if self.cell_multiplier == 1 {
                v
            } else {
                std::array::from_fn(|a| {
                    (v[a] - i64::from(self.origin[a]) * 256) / i64::from(self.cell_multiplier)
                })
            };
            self.chunks.iter().find_map(|chunk| {
                let c = chunk.coord();
                let x = local[0] - i64::from(c.x) * 256;
                let z = local[1] - i64::from(c.z) * 256;
                if !(0..=256).contains(&x) || !(0..=256).contains(&z) {
                    return None;
                }
                Some(glam::Vec3::new(
                    (v[0] as f64 * desc.cell_size) as f32,
                    (chunk.height_q(x as usize, z as usize)? as f64 * desc.height_step) as f32,
                    (v[1] as f64 * desc.cell_size) as f32,
                ))
            })
        };
        let mut segments = Vec::new();
        for (a, b) in [
            (lo, [hi[0], lo[1]]),
            ([hi[0], lo[1]], hi),
            (hi, [lo[0], hi[1]]),
            ([lo[0], hi[1]], lo),
        ] {
            let count = ((b[0] - a[0]).abs() + (b[1] - a[1]).abs()) / 32;
            let sample =
                |i: i64| std::array::from_fn(|axis| a[axis] + (b[axis] - a[axis]) * i / count);
            for i in 0..count {
                if let (Some(a), Some(b)) = (point(sample(i)), point(sample(i + 1))) {
                    segments.push([a, b]);
                }
            }
        }
        segments
    }
    pub fn offset(&self, cell_size: f64) -> [f32; 3] {
        if self.cell_multiplier == 1 {
            return [0.0; 3];
        }
        [
            self.origin[0] as f32 * engine_terrain::CHUNK_CELLS as f32 * cell_size as f32,
            0.0,
            self.origin[1] as f32 * engine_terrain::CHUNK_CELLS as f32 * cell_size as f32,
        ]
    }
}
struct Cache {
    key: String,
    fingerprint: Option<blake3::Hash>,
    /// Decoded area with the hash of its file.
    geo: Option<(blake3::Hash, Arc<GeoArea>)>,
    plan: Plan,
    draft: Option<Draft>,
    coarse: Option<Coarse>,
    exact: Option<(Grid, Arc<Vec<TerrainChunk>>)>,
    draft_chunks: Option<(Grid, Arc<Vec<TerrainChunk>>)>,
    relief: Option<(Grid, engine_terrain_gen::Relief)>,
    tile: Option<(Grid, engine_terrain_gen::Tile)>,
}
impl Cache {
    /// Regrades the cached relief and assembles its chunks where they are missing.
    fn finish_exact(
        &mut self,
        stage: &'static str,
        threads: usize,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&'static str, f32),
    ) -> Result<(), String> {
        let (Some(coarse), Some((rect, relief))) = (&self.coarse, &self.relief) else {
            return Ok(());
        };
        if self.tile.as_ref().is_none_or(|(r, _)| r != rect) {
            progress("roads", 0.0);
            self.tile = Some((*rect, self.plan.grade(coarse, relief, threads, cancel)?));
            self.exact = None;
        }
        if self.exact.is_none() {
            self.exact = Some((
                *rect,
                Arc::new(self.plan.chunks_from_tile(
                    &self.tile.as_ref().unwrap().1,
                    *rect,
                    threads,
                    |p| progress(stage, p),
                    cancel,
                )?),
            ));
        }
        Ok(())
    }
}
struct Applied {
    steep_vertices: u64,
    terrain: TerrainData,
    before: Arc<TerrainSnapshot>,
    after: Arc<TerrainSnapshot>,
}
enum Output {
    Preview(Preview, Box<Cache>),
    Applied(Applied),
}
enum Event {
    Progress(u64, &'static str, f32),
    Finished(u64, Result<Output, String>, Option<Box<Cache>>),
}
struct Pending {
    input: Input,
    tile: Grid,
    since: Duration,
    exact: bool,
}
pub struct TerrainGenerateManager {
    window: Option<u64>,
    pub confirmation: Option<Kind>,
    pub confirmation_cost: Option<Result<(u64, u64), String>>,
    pub modal_slot: Option<u64>,
    pub last_apply_id: u64,
    pub last_apply_slot: Option<u64>,
    pub last_apply_result: Option<String>,
    pub last_apply_error: Option<String>,
    pub last_apply_steep: u64,
    pub upload_progress: Option<(usize, usize, bool)>,
    pub window_settings: Option<crate::ui::terrain_generator::Settings>,
    session: Option<u64>,
    session_input: Option<Input>,
    explicit_preview: bool,
    tile: [i32; 2],
    default_tile: bool,
    tile_changed: bool,
    status: Status,
    generation: u64,
    worker: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    sender: Sender<Event>,
    receiver: Receiver<Event>,
    cache: Option<Box<Cache>>,
    retain_cache: bool,
    preview: Option<Preview>,
    preview_input: Option<Input>,
    pending: Option<Pending>,
    queued: Option<(Input, ApplyInput)>,
    active: Option<(Input, Option<Kind>)>,
}
impl Default for TerrainGenerateManager {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            window: None,
            confirmation: None,
            confirmation_cost: None,
            modal_slot: None,
            last_apply_id: 0,
            last_apply_slot: None,
            last_apply_result: None,
            last_apply_error: None,
            last_apply_steep: 0,
            upload_progress: None,
            window_settings: None,
            session: None,
            session_input: None,
            explicit_preview: false,
            tile: [0, 0],
            default_tile: true,
            tile_changed: false,
            status: Status::Idle,
            generation: 0,
            worker: None,
            cancel: Arc::new(AtomicBool::new(false)),
            sender,
            receiver,
            cache: None,
            retain_cache: true,
            preview: None,
            preview_input: None,
            pending: None,
            queued: None,
            active: None,
        }
    }
}
impl TerrainGenerateManager {
    pub fn finish_tracking(&mut self) {
        if self.last_apply_slot.is_some() && self.last_apply_result.is_none() {
            match &self.status {
                Status::Done(_) if self.modal_slot.is_none() => {
                    self.last_apply_result = Some("done".into())
                }
                Status::Failed(error) => {
                    self.last_apply_error = Some(error.clone());
                    self.last_apply_result = Some("failed".into());
                }
                Status::Idle if self.worker.is_none() => {
                    self.last_apply_result = Some("cancelled".into())
                }
                _ => {}
            }
        }
    }
    #[cfg(test)]
    pub fn finish_for_tests(&mut self, scene: &mut EditorScene) {
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
        self.poll(Some(scene), Duration::ZERO);
    }
    pub fn report_error(&mut self, message: String) {
        self.status = Status::Failed(message);
    }
    pub fn modal_open(&self) -> bool {
        self.confirmation.is_some() || self.modal_slot.is_some()
    }
    pub fn open(&mut self, slot: u64) {
        self.close();
        self.window = Some(slot);
        self.session = Some(slot);
        self.default_tile = true;
    }
    pub fn window_slot(&self) -> Option<u64> {
        self.window
    }
    pub fn cancel_preview(&mut self) {
        let window = self.window;
        let settings = self.window_settings.take();
        self.close();
        self.window = window;
        self.window_settings = settings;
    }
    pub fn start_preview(&mut self) {
        self.explicit_preview = true;
        self.session = self.window;
        self.refresh();
    }
    pub fn session_open(&self) -> bool {
        self.session.is_some()
    }
    pub fn preview_grid(&self) -> Option<(Grid, Grid)> {
        let grid = self.session_input.as_ref()?.settings.grid?;
        Some((grid, preview_rect(grid, self.tile)))
    }
    pub fn refresh(&mut self) {
        self.tile_changed = true;
    }
    pub fn is_open(&self, slot: u64) -> bool {
        self.session == Some(slot)
    }
    pub fn set_tile(&mut self, tile: [i32; 2]) {
        self.default_tile = false;
        if self.tile != tile {
            self.tile = tile;
            self.tile_changed = true;
        }
    }
    pub fn default_tile(&mut self, camera: glam::Vec3, object: glam::Mat4, cell_size: f64) {
        if self.default_tile && self.session_input.is_none() {
            let local = object.inverse().transform_point3(camera);
            self.tile = [
                (local.x as f64 / (engine_terrain::CHUNK_CELLS as f64 * cell_size)).floor() as i32,
                (local.z as f64 / (engine_terrain::CHUNK_CELLS as f64 * cell_size)).floor() as i32,
            ];
            self.default_tile = false;
        }
    }
    pub fn close(&mut self) {
        if matches!(self.status, Status::Done(_)) && self.last_apply_result.is_none() {
            self.last_apply_result = Some("done".into());
        }
        self.cancel();
        self.confirmation = None;
        self.confirmation_cost = None;
        self.modal_slot = None;
        self.window = None;
        self.window_settings = None;
        self.session = None;
        self.session_input = None;
        self.explicit_preview = false;
        self.tile_changed = false;
        self.preview = None;
        self.preview_input = None;
    }
    pub fn sync_session(
        &mut self,
        scene: Option<&EditorScene>,
        root: PathBuf,
        playing: bool,
        now: Duration,
    ) {
        if self.modal_open() {
            return;
        }
        let Some(slot) = self.window else { return };
        let selected = scene.and_then(|s| {
            s.selected_object()
                .and_then(|o| s.terrain_for_object(&o.id))
        });
        if playing
            || selected.is_none_or(|e| e.slot() != slot)
            || self
                .session_input
                .as_ref()
                .is_some_and(|i| scene.is_none_or(|s| i.registry != s.terrains().registry_id))
        {
            self.close();
            return;
        }
        if self.session.is_none() {
            return;
        }
        let scene = scene.unwrap();
        if self.tile_changed
            || self
                .session_input
                .as_ref()
                .is_none_or(|i| !i.preview_current(scene))
        {
            match Input::capture(scene, slot, root) {
                Ok(input) => {
                    self.tile_changed = false;
                    self.session_input = Some(input.clone());
                    let requested = std::mem::take(&mut self.explicit_preview);
                    if input.manual_preview() && !requested {
                        self.cancel();
                        self.preview = None;
                        self.preview_input = None;
                        self.status = Status::Idle;
                    } else {
                        self.request_preview(input, self.tile, now);
                    }
                }
                Err(error) => {
                    self.cancel();
                    self.status = Status::Failed(error);
                }
            }
        }
    }
    pub fn status(&self) -> &Status {
        &self.status
    }
    pub fn preview_source(&self) -> Option<(u64, &TerrainDesc)> {
        let input = self.preview_input.as_ref()?;
        Some((input.slot, &input.desc))
    }
    pub fn preview_failed(&mut self, error: String) {
        self.cancel();
        self.preview = None;
        self.preview_input = None;
        self.status = Status::Failed(error);
    }
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }
    pub fn needs_poll(&self) -> bool {
        self.worker.is_some()
            || self.pending.is_some()
            || self.queued.is_some()
            || (self.session.is_some()
                && (self.session_input.is_none() || self.tile_changed)
                && !matches!(self.status, Status::Failed(_)))
    }
    #[cfg(test)]
    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }
    pub fn is_applying(&self) -> bool {
        self.active.as_ref().is_some_and(|(_, kind)| kind.is_some()) || self.queued.is_some()
    }
    /// Terrain/settings changes are validated in poll; only the current source needs file invalidation.
    pub fn assets_changed(&mut self, changes: &crate::asset_watch::AssetChanges) {
        self.confirmation_cost = None;
        let input = self
            .queued
            .as_ref()
            .map(|(input, _)| input)
            .or_else(|| self.pending.as_ref().map(|pending| &pending.input))
            .or_else(|| self.active.as_ref().map(|(input, _)| input))
            .or(self.preview_input.as_ref())
            .or(self.session_input.as_ref());
        if self.modal_slot.is_some()
            && input.is_some_and(|input| {
                let manifest = input.path.trim_start_matches('/');
                let stem = manifest.strip_suffix(".rveterrain").unwrap_or(manifest);
                let settings = format!("{stem}.rveterraingen");
                let chunks = format!("{stem}.chunks/");
                changes.rescan
                    || input.sources_changed(changes)
                    || changes.paths.iter().any(|path| {
                        let path = path.as_str().trim_start_matches('/');
                        path == manifest || path == settings || path.starts_with(&chunks)
                    })
                    || changes.directory_paths.iter().any(|path| {
                        let directory = path.as_str().trim_matches('/');
                        directory.is_empty()
                            || manifest.starts_with(&format!("{directory}/"))
                            || chunks.starts_with(&format!("{directory}/"))
                    })
            })
        {
            self.cancel();
            self.cache = None;
            self.retain_cache = false;
            self.status = Status::Failed(
                "Terrain generation is stale: source files changed. Apply again.".into(),
            );
            return;
        }
        if input.is_some_and(|input| input.sources_changed(changes)) {
            if self.session.is_some() {
                self.cancel();
                self.cache = None;
                self.retain_cache = false;
                self.tile_changed = true;
            } else {
                self.reset();
            }
        }
    }
    pub fn request_preview(&mut self, input: Input, tile: [i32; 2], now: Duration) {
        self.cancel();
        let tile = preview_rect(input.settings.grid.unwrap(), tile);
        self.pending = Some(Pending {
            input,
            tile,
            since: now,
            exact: false,
        });
        self.status = Status::Previewing {
            stage: "debounce",
            fraction: 0.0,
        };
    }
    pub fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cancel.store(true, Ordering::Release);
        self.pending = None;
        self.queued = None;
        self.status = if self.worker.is_some() {
            Status::Cancelling
        } else {
            Status::Idle
        };
    }
    pub fn reset(&mut self) {
        self.close();
        self.last_apply_slot = None;
        self.last_apply_result = None;
        self.last_apply_error = None;
        self.last_apply_steep = 0;
        self.cache = None;
        self.retain_cache = false;
        self.preview = None;
        self.preview_input = None;
    }
    pub fn start(
        &mut self,
        scene: &mut EditorScene,
        input: Input,
        kind: Kind,
    ) -> Result<Summary, String> {
        if self.worker.is_some() && self.active.as_ref().is_some_and(|(_, k)| k.is_some()) {
            return Err("terrain generation is already running".into());
        }
        if matches!(kind, Kind::Layers | Kind::Foliage) && input.manifest().chunks.is_empty() {
            return Err("Apply Layers/Foliage requires existing terrain chunks".into());
        }
        self.cancel_preview();
        if !input.current(scene) {
            return Err("terrain generation is stale".into());
        }
        let (revision, terrain, before) = scene.prepare_terrain_generation(input.slot)?;
        let mut input = input;
        input.revision = revision;
        input.scene_revision = scene.revision();
        let summary = input.summary(kind);
        self.preview = None;
        self.modal_slot = Some(input.slot);
        self.last_apply_id = self.last_apply_id.wrapping_add(1);
        self.last_apply_slot = Some(input.slot);
        self.last_apply_result = None;
        self.last_apply_error = None;
        self.last_apply_steep = 0;
        self.upload_progress = None;
        if self.worker.is_some() {
            self.queued = Some((input, (kind, terrain, before)));
            self.status = Status::Cancelling;
        } else {
            self.launch(input, None, Some((kind, terrain, before)));
        }
        Ok(summary)
    }
    fn launch(&mut self, input: Input, preview: Option<(Grid, bool)>, apply: Option<ApplyInput>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        let kind = apply.as_ref().map(|v| v.0);
        self.retain_cache = true;
        self.active = Some((input.clone(), kind));
        self.status = kind.map_or(
            Status::Previewing {
                stage: "prepare",
                fraction: 0.0,
            },
            |kind| Status::Running {
                kind,
                stage: "prepare",
                fraction: 0.0,
            },
        );
        let mut cache = self.cache.take();
        self.worker = Some(std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                compute_cached(&input, preview, apply, &mut cache, &cancel, |stage, p| {
                    let _ = sender.send(Event::Progress(generation, stage, p));
                })
            }))
            .unwrap_or_else(|_| Err("terrain generation worker panicked".into()));
            // compute has released all source terrain references before completion.
            let _ = sender.send(Event::Finished(generation, result, cache));
        }));
    }
    pub fn poll(&mut self, mut scene: Option<&mut EditorScene>, now: Duration) -> Vec<String> {
        let mut messages = Vec::new();
        if let Some(slot) = self.session {
            let selected = scene.as_deref().and_then(|s| {
                s.selected_object()
                    .and_then(|o| s.terrain_for_object(&o.id))
            });
            if selected.is_none_or(|entry| entry.slot() != slot)
                || self.session_input.as_ref().is_some_and(|input| {
                    scene
                        .as_deref()
                        .is_none_or(|s| input.registry != s.terrains().registry_id)
                })
            {
                self.close();
            }
        }

        if self.preview_input.as_ref().is_some_and(|input| {
            !scene
                .as_deref()
                .is_some_and(|scene| input.preview_current(scene))
        }) {
            if self.session.is_none() {
                self.preview = None;
                self.preview_input = None;
            }
            if matches!(self.status, Status::PreviewReady { .. }) {
                self.status = Status::Idle;
            }
        }
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Progress(g, stage, fraction) if g == self.generation => {
                    if let Some((_, Some(kind))) = &self.active {
                        self.status = Status::Running {
                            kind: *kind,
                            stage,
                            fraction,
                        };
                    } else {
                        self.status = Status::Previewing { stage, fraction };
                    }
                }
                Event::Finished(g, result, cache) => {
                    if self.retain_cache {
                        self.cache = cache;
                    }
                    if let Some(worker) = self.worker.take() {
                        let _ = worker.join();
                    }
                    let active = self.active.take();
                    if g != self.generation {
                        if self.retain_cache
                            && let Ok(Output::Preview(_, cache)) = result
                        {
                            self.cache = Some(cache);
                        }
                        messages.push("Discarded terrain generation result: generation was cancelled or superseded".into());
                        if self.pending.is_none() && !matches!(self.status, Status::Failed(_)) {
                            self.status = Status::Idle;
                        }
                        continue;
                    }
                    let Some((input, kind)) = active else {
                        continue;
                    };
                    if !scene.as_deref().is_some_and(|s| {
                        if kind.is_some() {
                            input.current(s)
                        } else {
                            input.preview_current(s)
                        }
                    }) {
                        if let Ok(Output::Preview(_, cache)) = result {
                            self.cache = Some(cache);
                        }
                        self.status = Status::Failed(
                            "terrain generation is stale: scene or terrain changed".into(),
                        );

                        messages.push("Discarded stale terrain generation result".into());
                        self.pending = None;
                        continue;
                    }
                    match result {
                        Ok(Output::Preview(p, cache)) => {
                            self.status = Status::PreviewReady {
                                exact: p.cell_multiplier == 1,
                                steep_vertices: p.steep_vertices,
                            };
                            self.preview_input = Some(input.clone());
                            self.preview = Some(p);
                            self.cache = Some(cache);
                        }
                        Ok(Output::Applied(a)) => {
                            let mut summary = input.summary(kind.unwrap());
                            summary.steep_vertices = a.steep_vertices;
                            match scene.as_deref_mut().unwrap().apply_generated_terrain(
                                input.slot,
                                &input.path,
                                input.revision,
                                input.manifest().clone(),
                                a.terrain,
                                a.before,
                                a.after,
                            ) {
                                Ok(warning) => {
                                    if let Some(w) = warning {
                                        messages.push(w);
                                    }
                                    self.last_apply_steep = summary.steep_vertices;
                                    if summary.steep_vertices > 0 {
                                        messages.push(steep_warning(summary.steep_vertices));
                                    }
                                    self.status = Status::Done(summary);
                                    self.preview = None;
                                }
                                Err(e) => {
                                    messages.push(e.clone());
                                    self.status = Status::Failed(e);
                                }
                            }
                        }
                        Err(e) => {
                            self.status = Status::Failed(e.clone());
                            messages.push(e);
                            self.pending = None;
                        }
                    }
                }
                _ => {}
            }
        }
        if self.worker.is_none()
            && let Some((input, apply)) = self.queued.take()
        {
            self.launch(input, None, Some(apply));
        }
        if self.worker.is_none()
            && let Some(p) = self.pending.as_mut()
        {
            let elapsed = now.saturating_sub(p.since);
            if elapsed >= Duration::from_secs(1)
                || (!p.exact && elapsed >= Duration::from_millis(150))
            {
                let exact = elapsed >= Duration::from_secs(1);
                p.exact = true;
                let input = p.input.clone();
                let tile = p.tile;
                if exact {
                    self.pending = None;
                }
                self.launch(input, Some((tile, exact)), None);
            }
        }
        messages
    }
}
impl Drop for TerrainGenerateManager {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
pub fn steep_warning(vertices: u64) -> String {
    format!(
        "Slopes beside roads are steeper than geo.roads.slope at {vertices} vertices; \
         increase geo.roads.reach or slope"
    )
}
type ApplyInput = (Kind, TerrainData, Option<Arc<TerrainSnapshot>>);
fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1))
}
fn compute_cached(
    input: &Input,
    preview: Option<(Grid, bool)>,
    apply: Option<ApplyInput>,
    cache: &mut Option<Box<Cache>>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&'static str, f32),
) -> Result<Output, String> {
    #[cfg(test)]
    assert!(!input.panic_worker, "injected worker panic");
    let threads = worker_count();
    input.preflight(
        apply.as_ref().map(|a| a.0),
        threads,
        cache.as_ref().is_some_and(|c| c.tile.is_some()),
        cancel,
    )?;
    if let Some((kind, old, before)) = apply {
        let cancelled = || cancel.load(Ordering::Acquire);
        let before = match before {
            Some(b) => b,
            None => TerrainSnapshot::capture_data(&old, &cancelled)?,
        };
        if kind.removal() {
            let pages = old
                .pages()
                .ok_or("terrain removal requires a paged source")?;
            let rewrite = pages.rewrite_with_progress(
                &input.path,
                |t| match kind {
                    Kind::RemoveLayer(id) => t.remove_layer(id),
                    Kind::RemoveFoliage(id) => t.remove_foliage_type(id),
                    _ => unreachable!(),
                },
                |fraction| {
                    if cancelled() {
                        return Err("terrain edit cancelled".into());
                    }
                    progress("Updating terrain chunks", fraction);
                    Ok(())
                },
            )?;
            let terrain = TerrainData::Paged(Arc::new(rewrite));
            let after = TerrainSnapshot::capture_data(&terrain, &cancelled)?;
            return Ok(Output::Applied(Applied {
                terrain,
                before,
                after,
                steep_vertices: 0,
            }));
        }
        let mut desc = pages::header(old.desc());
        desc.chunks = match kind {
            Kind::Generate => input.grid().coordinates()?.collect(),
            _ => old.desc().chunks.clone(),
        };
        let mut writer = if desc.chunks.len() > pages::EAGER {
            let mut output = VersionWriter::new(&input.root, &input.path, desc.clone())?;
            if let Some(previous) = old.pages() {
                output.share_cache(previous);
            }
            Some(output)
        } else {
            None
        };
        let mut small = Vec::new();
        let output = |chunk: TerrainChunk| match writer.as_mut() {
            Some(w) => w.push(&chunk),
            None => {
                small.push(chunk);
                Ok(())
            }
        };
        let area = match kind {
            Kind::Generate => None,
            _ => load_area(input, cache.as_deref())?,
        };
        let area = area.as_ref().map(|(_, area)| area.as_ref());
        let mut steep_vertices = 0;
        match kind {
            Kind::Generate => {
                load_cache_retained(input, cache)?;
                let cache = cache.as_mut().unwrap();
                if cache.coarse.is_none() {
                    if cache.draft.is_none() {
                        cache.draft = Some(cache.plan.draft(
                            threads,
                            |p| progress("draft", p),
                            cancel,
                        )?);
                    }
                    cache.coarse = Some(cache.plan.continue_coarse_ref(
                        cache.draft.as_ref().unwrap(),
                        threads,
                        |p| progress("coarse", p),
                        cancel,
                    )?);
                }
                cache.finish_exact("cached chunks", threads, cancel, &mut progress)?;
                let ready = match (cache.exact.take(), &cache.tile) {
                    (Some((_, chunks)), Some((_, tile))) => Arc::try_unwrap(chunks)
                        .unwrap_or_else(|shared| shared.as_ref().clone())
                        .into_iter()
                        .map(|chunk| {
                            let steep = tile.steep[&chunk.coord()];
                            (chunk, steep)
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                steep_vertices = cache.plan.generate_streamed(
                    ready,
                    cache.coarse.as_ref(),
                    threads,
                    |p| progress(p.stage, p.fraction),
                    cancel,
                    output,
                )?;
            }
            Kind::RemoveLayer(_) | Kind::RemoveFoliage(_) => unreachable!(),
            Kind::Layers | Kind::Foliage => {
                let coverage =
                    engine_terrain::TerrainCoverage::new(old.desc()).map_err(|e| e.to_string())?;
                let target = if kind == Kind::Layers {
                    engine_terrain_gen::RuleTarget::Layers
                } else {
                    engine_terrain_gen::RuleTarget::Foliage
                };
                engine_terrain_gen::apply_streamed(
                    &coverage,
                    &input.settings,
                    area,
                    target,
                    threads,
                    |p| progress(p.stage, p.fraction),
                    cancel,
                    |c| old.read(c),
                    output,
                )?;
            }
        }
        if cancelled() {
            return Err("terrain generation cancelled".into());
        }
        progress("snapshots", 1.);
        let new = match writer {
            Some(w) => TerrainData::Paged(Arc::new(w.finish()?)),
            None => Terrain::from_parts(desc, small)
                .map_err(|e| e.to_string())?
                .into(),
        };
        let after = TerrainSnapshot::capture_data(&new, &cancelled)?;
        if cancel.load(Ordering::Acquire) {
            return Err("terrain generation cancelled".into());
        }
        return Ok(Output::Applied(Applied {
            terrain: new,
            before,
            after,
            steep_vertices,
        }));
    }
    load_cache_retained(input, cache)?;
    let retained = cache;
    let cache = retained.as_mut().unwrap();
    let (rect, exact) = preview.unwrap();
    let chunks = if exact {
        if cache.coarse.is_none() {
            match cache.draft.as_ref() {
                Some(_) => {}
                None => {
                    cache.draft = Some(cache.plan.draft(
                        threads,
                        |p| progress("draft", p),
                        cancel,
                    )?)
                }
            };
            cache.coarse = Some(cache.plan.continue_coarse_ref(
                cache.draft.as_ref().unwrap(),
                threads,
                |p| progress("coarse", p),
                cancel,
            )?);
        }
        if cache.relief.as_ref().is_none_or(|(r, _)| *r != rect) {
            cache.relief = Some((
                rect,
                cache.plan.relief(
                    cache.coarse.as_ref().unwrap(),
                    rect,
                    threads,
                    |p| progress("tile", p),
                    cancel,
                )?,
            ));
        }
        cache.finish_exact("chunks", threads, cancel, &mut progress)?;
        cache.exact.as_ref().unwrap().1.clone()
    } else {
        if cache.draft.is_none() {
            cache.draft = Some(
                cache
                    .plan
                    .draft(threads, |p| progress("draft", p), cancel)?,
            );
        }
        if !cache.draft_chunks.as_ref().is_some_and(|(r, _)| *r == rect) {
            cache.draft_chunks = Some((
                rect,
                Arc::new(cache.plan.draft_chunks_rect(
                    cache.draft.as_ref().unwrap(),
                    rect,
                    cancel,
                )?),
            ));
        }
        cache.draft_chunks.as_ref().unwrap().1.clone()
    };
    let steep = cache.tile.as_ref().filter(|_| exact);
    let steep_vertices = steep.map_or(0, |(_, tile)| {
        tile.steep.values().map(|v| u64::from(*v)).sum()
    });
    Ok(Output::Preview(
        Preview {
            steep_vertices,
            chunks,
            origin: rect.origin,
            cell_multiplier: if exact { 1 } else { 16 },
            bounds: rect,
        },
        retained.take().unwrap(),
    ))
}
#[cfg(test)]
fn compute(
    input: &Input,
    preview: Option<(Grid, bool)>,
    apply: Option<ApplyInput>,
    mut cache: Option<Box<Cache>>,
    cancel: &AtomicBool,
    progress: impl FnMut(&'static str, f32),
) -> Result<Output, String> {
    compute_cached(input, preview, apply, &mut cache, cancel, progress)
}
#[cfg(test)]
fn load_cache(input: &Input, mut cache: Option<Box<Cache>>) -> Result<Box<Cache>, String> {
    load_cache_retained(input, &mut cache)?;
    Ok(cache.unwrap())
}
/// Reads the geo area; an unchanged file is not decoded again.
fn load_area(
    input: &Input,
    cache: Option<&Cache>,
) -> Result<Option<(blake3::Hash, Arc<GeoArea>)>, String> {
    let Some(geo) = &input.settings.geo else {
        return Ok(None);
    };
    let bytes = std::fs::read(input.root.join(geo.path.as_str().trim_start_matches('/')))
        .map_err(|e| format!("geo area {}: {e}", geo.path))?;
    let hash = blake3::hash(&bytes);
    if let Some((cached, area)) = cache.and_then(|c| c.geo.as_ref())
        && *cached == hash
    {
        return Ok(Some((hash, area.clone())));
    }
    let area = GeoArea::decode(&bytes).map_err(|e| format!("{}: {e}", geo.path))?;
    Ok(Some((hash, Arc::new(area))))
}
fn load_cache_retained(input: &Input, retained: &mut Option<Box<Cache>>) -> Result<(), String> {
    let bytes = match &input.settings.base {
        BaseSettings::Heightmap(h) => Some(
            std::fs::read(input.root.join(h.path.as_str().trim_start_matches('/')))
                .map_err(|e| format!("heightmap {}: {e}", h.path))?,
        ),
        _ => None,
    };
    let fingerprint = bytes.as_ref().map(|b| blake3::hash(b));
    let geo = load_area(input, retained.as_deref())?;
    let area = geo.as_ref().map(|(_, area)| area.clone());
    let key = format!(
        "{}\n{:?}",
        input.settings.height_inputs().to_toml()?,
        input.desc
    );
    let same_geo_heights = |cache: &Cache| {
        fn heights(
            geo: &Option<(blake3::Hash, Arc<GeoArea>)>,
        ) -> Option<&engine_terrain_gen::HeightGrid> {
            geo.as_ref()?.1.heights.as_ref()
        }
        !matches!(input.settings.base, BaseSettings::Geo(_)) || heights(&cache.geo) == heights(&geo)
    };
    if let Some(cache) = retained.as_mut()
        && cache.key == key
        && cache.fingerprint == fingerprint
        && same_geo_heights(cache)
    {
        let invalidated = cache.plan.replace_rules(input.settings.clone(), area)?;
        if invalidated != Invalidated::Nothing {
            cache.exact = None;
            cache.draft_chunks = None;
        }
        if invalidated == Invalidated::Roads {
            cache.tile = None;
        }
        cache.geo = geo;
        return Ok(());
    }
    let source = match (&input.settings.base, bytes) {
        (BaseSettings::Heightmap(h), Some(bytes)) => {
            let extension = std::path::Path::new(h.path.as_str())
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            Some(
                match extension.as_str() {
                    "png" => Heightmap::from_png(&bytes),
                    "raw" | "r16" => Heightmap::from_raw(
                        &bytes,
                        h.raw_size.ok_or("heightmap RAW requires raw_size")?,
                        h.raw_endian,
                    ),
                    _ => Err("heightmap: expected grayscale PNG, RAW or R16".into()),
                }
                .map_err(|e| format!("heightmap {}: {e}", h.path))?,
            )
        }
        _ => None,
    };
    let plan =
        engine_terrain_gen::prepare(input.settings.clone(), input.desc.clone(), source, area)?;
    *retained = Some(Box::new(Cache {
        key,
        fingerprint,
        geo,
        plan,
        draft: None,
        coarse: None,
        exact: None,
        draft_chunks: None,
        relief: None,
        tile: None,
    }));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::TerrainLayer;
    pub(super) fn fixture() -> (EditorScene, Input) {
        let mut scene = EditorScene::new_untitled().unwrap();
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "a.png")]);
        desc.chunks = vec![ChunkCoord::new(0, 0)];
        let terrain = Terrain::new(desc).unwrap();
        let slot = scene
            .terrains_mut()
            .add_loaded("Terrain.rveterrain".into(), terrain)
            .unwrap();
        let mut input = Input::capture(&scene, slot, PathBuf::new()).unwrap();
        input.settings.erosion.enabled = false;
        (scene, input)
    }
    #[test]
    fn empty_terrain_generation_preview_and_history() {
        let mut scene = EditorScene::new_untitled().unwrap();
        let desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "a.png")]);
        let slot = scene
            .terrains_mut()
            .add_loaded("Empty.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        assert!(
            Input::capture(&scene, slot, PathBuf::new())
                .err()
                .unwrap()
                .contains("explicit grid")
        );
        let mut settings = GeneratorSettings {
            grid: Some(Grid {
                origin: [0, 0],
                size: [1, 1],
            }),
            ..Default::default()
        };
        settings.erosion.enabled = false;
        scene
            .set_terrain_generator_by_path(
                "Empty.rveterrain",
                crate::terrain_edit::GeneratorState::Loaded(settings),
                None,
            )
            .unwrap();
        let input = Input::capture(&scene, slot, PathBuf::new()).unwrap();
        let mut manager = TerrainGenerateManager::default();
        for kind in [Kind::Layers, Kind::Foliage] {
            assert!(
                manager
                    .start(&mut scene, input.clone(), kind)
                    .unwrap_err()
                    .contains("existing terrain chunks")
            );
        }
        manager.request_preview(input.clone(), [0, 0], Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(2));
        assert!(manager.is_running());
        assert!(!manager.is_applying());
        manager.start(&mut scene, input, Kind::Generate).unwrap();
        assert!(manager.is_applying());
        manager.finish_for_tests(&mut scene);
        manager.finish_for_tests(&mut scene);
        assert_eq!(
            scene
                .terrains()
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunks()
                .count(),
            1
        );
        assert!(scene.undo());
        assert_eq!(
            scene
                .terrains()
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunks()
                .count(),
            0
        );
        assert!(scene.redo());
        assert_eq!(
            scene
                .terrains()
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunks()
                .count(),
            1
        );
    }
    fn finish(manager: &mut TerrainGenerateManager, scene: &mut EditorScene, now: Duration) {
        // Join is a deterministic synchronization hook; no clock or scheduling assumptions.
        if let Some(w) = manager.worker.take() {
            w.join().unwrap();
        }
        manager.poll(Some(scene), now);
    }
    fn session_fixture() -> (EditorScene, u64, String) {
        let (_, input) = fixture();
        let mut scene = EditorScene::new_untitled().unwrap();
        let id = scene
            .create_terrain_from_asset(
                engine_files::VirtualPath::parse("Terrain.rveterrain").unwrap(),
                Terrain::new(input.desc).unwrap(),
                [20.0, 0.0, 30.0],
                "Terrain",
            )
            .unwrap();
        scene.select(Some(&id));
        scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                crate::terrain_edit::GeneratorState::Loaded(input.settings),
                None,
            )
            .unwrap();
        let slot = scene.terrain_for_object(&id).unwrap().slot();
        (scene, slot, id)
    }
    #[test]
    fn saved_watcher_batch_preserves_apply_but_external_change_cancels() {
        for external in [false, true] {
            let (mut scene, slot, _) = session_fixture();
            let root = std::env::temp_dir()
                .join(format!("rve-save-apply-{}-{external}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            scene
                .apply_terrain_edit(crate::terrain_edit::TerrainEdit::AddChunk {
                    slot,
                    coord: ChunkCoord::new(1, 0),
                })
                .unwrap();
            scene.terrains_mut().save_dirty(&root).unwrap();
            let input = Input::capture(&scene, slot, root.clone()).unwrap();
            let mut manager = TerrainGenerateManager::default();
            manager.start(&mut scene, input, Kind::Generate).unwrap();
            let mut changes = crate::asset_watch::AssetChanges::default();
            let expected = scene.terrains_mut().take_expected_writes();
            for path in expected.keys() {
                changes
                    .paths
                    .insert(engine_files::VirtualPath::parse(path).unwrap());
            }
            scene.terrains_mut().register_expected_writes(expected);
            changes
                .directory_paths
                .insert(engine_files::VirtualPath::parse("Terrain.chunks").unwrap());
            if external {
                std::fs::write(root.join("Terrain.chunks/external"), b"changed").unwrap();
                changes
                    .paths
                    .insert(engine_files::VirtualPath::parse("Terrain.chunks/external").unwrap());
            }
            let changes = scene.terrains_mut().external_changes(&changes, &root);
            if !external {
                assert!(
                    changes.paths.is_empty() && changes.directory_paths.is_empty(),
                    "{changes:?}"
                );
            }
            manager.assets_changed(&changes);
            if external {
                assert!(matches!(manager.status(), Status::Failed(_)));
            } else {
                finish(&mut manager, &mut scene, Duration::ZERO);
                assert!(
                    matches!(manager.status(), Status::Done(_)),
                    "{:?}",
                    manager.status()
                );
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }
    #[test]
    fn changed_source_files_cancel_apply_without_publishing() {
        for path in [
            "Terrain.rveterrain",
            "Terrain.rveterraingen",
            "Terrain.chunks/0_0.rvechunk",
        ] {
            let (mut scene, input) = fixture();
            let original = scene
                .terrains()
                .by_slot(input.slot)
                .unwrap()
                .terrain()
                .clone();
            let mut manager = TerrainGenerateManager::default();
            manager
                .start(&mut scene, input.clone(), Kind::Generate)
                .unwrap();
            let mut changes = crate::asset_watch::AssetChanges::default();
            changes
                .paths
                .insert(engine_files::VirtualPath::parse(path).unwrap());
            manager.assets_changed(&changes);
            assert!(
                matches!(manager.status(), Status::Failed(message) if message.contains("source files changed"))
            );
            finish(&mut manager, &mut scene, Duration::ZERO);
            assert_eq!(
                scene.terrains().by_slot(input.slot).unwrap().terrain(),
                &original
            );
            assert!(!scene.undo());
        }
    }
    #[test]
    fn closing_upload_records_applied_result() {
        let mut manager = TerrainGenerateManager::default();
        manager.last_apply_slot = Some(0);
        manager.modal_slot = Some(0);
        manager.status = Status::Done(Summary::default());
        manager.close();
        manager.finish_tracking();
        assert_eq!(manager.last_apply_result.as_deref(), Some("done"));
    }
    #[test]
    fn uploading_modal_has_no_cancel_and_calculation_does() {
        let mut state = crate::state::EditorState::new(None);
        state.terrain_generate.modal_slot = Some(0);
        let ctx = egui::Context::default();
        for (status, cancellable) in [
            (
                Status::Running {
                    kind: Kind::Generate,
                    stage: "Calculating relief",
                    fraction: 0.5,
                },
                true,
            ),
            (Status::Done(Summary::default()), false),
        ] {
            state.terrain_generate.status = status;
            let mut labels = Vec::new();
            for frame in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280.0, 720.0),
                        )),
                        time: Some(frame as f64 * 0.1),
                        ..Default::default()
                    },
                    |ui| crate::ui::terrain_generator::modal(ui.ctx(), &mut state),
                );
                output.textures_delta.clear();
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Text(text) = &shape.shape {
                            Some(text.galley.text().to_owned())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
            }
            assert_eq!(labels.iter().any(|label| label == "Cancel"), cancellable);
            assert_eq!(
                labels.iter().any(|label| label == "Uploading"),
                !cancellable
            );
        }
    }
    #[test]
    fn confirmation_counts_grow_shrink_and_overlap() {
        let (_, mut input) = fixture();
        input.desc.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
        for (grid, expected) in [
            (
                Grid {
                    origin: [0, 0],
                    size: [3, 1],
                },
                (2, 1, 0),
            ),
            (
                Grid {
                    origin: [0, 0],
                    size: [1, 1],
                },
                (1, 0, 1),
            ),
            (
                Grid {
                    origin: [1, 0],
                    size: [2, 1],
                },
                (1, 1, 1),
            ),
        ] {
            input.settings.grid = Some(grid);
            let summary = input.summary(Kind::Generate);
            assert_eq!(
                (summary.overwritten, summary.created, summary.removed),
                expected
            );
            assert_eq!(
                summary.estimated_bytes,
                (expected.0 + expected.1) * 80 * 1024
            );
        }
        assert_eq!(input.summary(Kind::Layers).overwritten, 2);
        assert_eq!(input.summary(Kind::Foliage).overwritten, 2);
    }
    #[test]
    fn apply_keeps_window_settings_and_cancel_preserves_document() {
        let (mut scene, slot, _) = session_fixture();
        let input = Input::capture(&scene, slot, PathBuf::new()).unwrap();
        let mut manager = TerrainGenerateManager::default();
        manager.open(slot);
        manager.window_settings = Some(crate::ui::terrain_generator::Settings::new(
            crate::terrain_edit::GeneratorState::Loaded(input.settings.clone()),
        ));
        let original = scene.terrains().by_slot(slot).unwrap().terrain().clone();
        let revision = scene.revision();
        let dirty = scene.is_dirty();
        manager.start(&mut scene, input, Kind::Generate).unwrap();
        assert_eq!(manager.window_slot(), Some(slot));
        assert!(manager.window_settings.is_some());
        assert!(manager.modal_open());
        manager.cancel();
        finish(&mut manager, &mut scene, Duration::ZERO);
        assert_eq!(scene.revision(), revision);
        assert_eq!(scene.is_dirty(), dirty);
        assert_eq!(scene.terrains().by_slot(slot).unwrap().terrain(), &original);
        assert_eq!(manager.window_slot(), Some(slot));
    }
    #[test]
    fn session_closing_reasons_preserve_document() {
        for reason in 0..8 {
            let (mut scene, slot, id) = session_fixture();
            let mut manager = TerrainGenerateManager::default();
            manager.open(slot);
            manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::ZERO);
            let revision = scene.revision();
            let dirty = scene.is_dirty();
            match reason {
                0 => manager.close(), // Cancel / Esc
                1 => {
                    scene.select(None);
                    manager.poll(Some(&mut scene), Duration::ZERO);
                }
                2 => {
                    manager.poll(None, Duration::ZERO);
                }
                3 => manager.sync_session(Some(&scene), PathBuf::new(), true, Duration::ZERO),
                4 => manager.reset(), // project reload
                5 => {
                    let (mut replacement, _, _) = session_fixture();
                    manager.poll(Some(&mut replacement), Duration::ZERO);
                }
                7 => {
                    let terrain = scene.terrains().by_slot(slot).unwrap().terrain().clone();
                    scene
                        .create_terrain_from_asset(
                            engine_files::VirtualPath::parse("Other.rveterrain").unwrap(),
                            terrain,
                            [0.0; 3],
                            "Other",
                        )
                        .unwrap();
                    manager.poll(Some(&mut scene), Duration::ZERO);
                }
                _ => {
                    scene.select(Some(&id));
                    scene.delete_selection().unwrap();
                    manager.poll(Some(&mut scene), Duration::ZERO);
                }
            }
            assert!(!manager.is_open(slot));
            assert!(manager.preview().is_none());
            if reason != 6 && reason != 7 {
                assert_eq!(scene.revision(), revision);
                assert_eq!(scene.is_dirty(), dirty);
            }
        }
    }
    #[test]
    fn session_keeps_picture_and_refreshes_settings_undo_redo() {
        let (mut scene, slot, _) = session_fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.open(slot);
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut manager, &mut scene, Duration::from_secs(1));
        let picture = manager.preview().unwrap().chunks.clone();
        let mut settings = scene
            .terrains()
            .by_slot(slot)
            .unwrap()
            .generator()
            .settings()
            .unwrap();
        settings.seed += 1;
        scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                crate::terrain_edit::GeneratorState::Loaded(settings),
                None,
            )
            .unwrap();
        for operation in 0..3 {
            if operation == 1 {
                assert!(scene.undo());
            }
            if operation == 2 {
                assert!(scene.redo());
            }
            manager.sync_session(
                Some(&scene),
                PathBuf::new(),
                false,
                Duration::from_secs(2 + operation),
            );
            manager.poll(Some(&mut scene), Duration::from_secs(2 + operation));
            assert!(Arc::ptr_eq(&picture, &manager.preview().unwrap().chunks));
            assert!(!matches!(manager.status(), Status::PreviewReady { .. }));
        }
        manager.preview_failed("GPU failed".into());
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::from_secs(10));
        assert!(manager.preview().is_none());
        assert!(!manager.needs_poll());
        assert!(matches!(manager.status(), Status::Failed(error) if error == "GPU failed"));
    }
    #[test]
    fn session_manifest_change_refreshes_and_close_retains_height_cache() {
        let (mut scene, slot, _) = session_fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.open(slot);
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut manager, &mut scene, Duration::from_secs(1));
        let picture = manager.preview().unwrap().chunks.clone();
        let mut desc = scene
            .terrains()
            .by_slot(slot)
            .unwrap()
            .terrain()
            .desc()
            .clone();
        desc.render
            .get_or_insert_with(Default::default)
            .lod_base_distance = Some(300.0);
        scene
            .set_terrain_manifest_by_path("Terrain.rveterrain", desc, None)
            .unwrap();
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::from_secs(2));
        manager.poll(Some(&mut scene), Duration::from_secs(2));
        assert!(Arc::ptr_eq(&picture, &manager.preview().unwrap().chunks));
        assert!(!matches!(manager.status(), Status::PreviewReady { .. }));
        manager.close();
        assert!(manager.cache.as_ref().unwrap().coarse.is_some());
    }
    #[test]
    fn session_tile_change_keeps_coarse_and_last_picture() {
        let (mut scene, slot, _) = session_fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.open(slot);
        assert!(manager.needs_poll());
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut manager, &mut scene, Duration::from_secs(1));
        let picture = manager.preview().unwrap().chunks.clone();
        let coarse = manager.cache.as_ref().unwrap().coarse.as_ref().unwrap() as *const Coarse;
        manager.set_tile([8, 8]);
        assert!(manager.needs_poll());
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::from_secs(2));
        assert_eq!(
            coarse,
            manager.cache.as_ref().unwrap().coarse.as_ref().unwrap() as *const Coarse
        );
        assert!(Arc::ptr_eq(&picture, &manager.preview().unwrap().chunks));
        assert!(!matches!(manager.status(), Status::PreviewReady { .. }));
    }

    #[test]
    fn gpu_error_survives_cancelled_exact_worker_completion() {
        let (mut scene, input) = fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.request_preview(input, [0, 0], Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(1));
        manager.preview_failed("GPU failed".into());
        finish(&mut manager, &mut scene, Duration::from_secs(1));
        assert!(matches!(manager.status(), Status::Failed(error) if error == "GPU failed"));
        assert!(!manager.needs_poll());
    }

    #[test]
    fn draft_and_exact_start_at_same_world_position() {
        let (_, mut input) = fixture();
        input.settings.grid = Some(Grid {
            origin: [8, -16],
            size: [1, 1],
        });
        let rect = input.settings.grid.unwrap();
        let cancel = AtomicBool::new(false);
        let Output::Preview(draft, cache) =
            compute(&input, Some((rect, false)), None, None, &cancel, |_, _| {}).unwrap()
        else {
            panic!()
        };
        let Output::Preview(exact, _) = compute(
            &input,
            Some((rect, true)),
            None,
            Some(cache),
            &cancel,
            |_, _| {},
        )
        .unwrap() else {
            panic!()
        };
        let world_start = |preview: &Preview| {
            let coord = preview.chunks[0].coord();
            let offset = preview.offset(input.desc.cell_size);
            [
                offset[0]
                    + coord.x as f32
                        * 256.0
                        * preview.cell_multiplier as f32
                        * input.desc.cell_size as f32,
                offset[2]
                    + coord.z as f32
                        * 256.0
                        * preview.cell_multiplier as f32
                        * input.desc.cell_size as f32,
            ]
        };
        assert_eq!(world_start(&draft), world_start(&exact));
        assert_ne!(world_start(&draft), [0.0, 0.0]);
    }

    #[test]
    fn default_piece_uses_inverse_object_transform() {
        let mut manager = TerrainGenerateManager::default();
        manager.open(1);
        let transform = glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::splat(2.0),
            glam::Quat::from_rotation_y(0.5),
            glam::Vec3::new(900.0, 0.0, -500.0),
        );
        let local = glam::Vec3::new(18.25 * 256.0, 100.0, 25.5 * 256.0);
        manager.default_tile(transform.transform_point3(local), transform, 1.0);
        assert_eq!(manager.tile, [18, 25]);
        assert_eq!(
            preview_rect(
                Grid {
                    origin: [0, 0],
                    size: [32, 32]
                },
                manager.tile
            )
            .origin,
            [16, 16]
        );
    }

    #[test]
    fn preview_debounce_and_exact_replacement() {
        let (mut scene, input) = fixture();
        let mut m = TerrainGenerateManager::default();
        m.request_preview(input, [0, 0], Duration::ZERO);
        m.poll(Some(&mut scene), Duration::from_millis(149));
        assert!(!m.is_running());
        m.poll(Some(&mut scene), Duration::from_millis(150));
        assert!(m.is_running());
        finish(&mut m, &mut scene, Duration::from_millis(150));
        assert_eq!(m.preview().unwrap().cell_multiplier, 16);
        m.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut m, &mut scene, Duration::from_secs(1));
        assert_eq!(m.preview().unwrap().cell_multiplier, 1);
        assert!(!m.needs_poll());
    }
    #[test]
    fn replaced_generation_and_reset_discard_completion() {
        let (mut scene, input) = fixture();
        let mut m = TerrainGenerateManager::default();
        m.request_preview(input.clone(), [0, 0], Duration::ZERO);
        m.poll(Some(&mut scene), Duration::from_millis(150));
        m.request_preview(input, [0, 0], Duration::from_secs(2));
        finish(&mut m, &mut scene, Duration::from_secs(2));
        assert!(m.preview().is_none());
        m.poll(Some(&mut scene), Duration::from_secs(3));
        m.reset();
        finish(&mut m, &mut scene, Duration::from_secs(3));
        assert!(m.preview().is_none());
        assert!(m.cache.is_none());
    }
    #[test]
    fn preview_matches_apply_and_apply_releases_source() {
        let (mut scene, input) = fixture();
        let mut m = TerrainGenerateManager::default();
        m.request_preview(input.clone(), [0, 0], Duration::ZERO);
        m.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut m, &mut scene, Duration::from_secs(1));
        let exact = m.preview().unwrap().chunks.clone();
        let old = scene
            .terrains()
            .by_slot(input.slot)
            .unwrap()
            .terrain()
            .clone();
        m.start(&mut scene, input.clone(), Kind::Generate).unwrap();
        finish(&mut m, &mut scene, Duration::from_secs(2));
        assert!(matches!(m.status(), Status::Done(_)));
        let current = scene.terrains().by_slot(input.slot).unwrap().terrain_arc();
        assert_eq!(current.chunks().next().unwrap().1, &exact[0]);
        assert_eq!(Arc::strong_count(&current), 2);
        drop(current);
        assert!(scene.undo());
        assert_eq!(
            scene.terrains().by_slot(input.slot).unwrap().terrain(),
            &old
        );
        assert!(!scene.undo());
        assert!(scene.redo());
    }
    #[test]
    fn layers_and_foliage_are_single_undo_transactions() {
        for kind in [Kind::Layers, Kind::Foliage] {
            let (mut scene, input) = fixture();
            let original = scene
                .terrains()
                .by_slot(input.slot)
                .unwrap()
                .terrain()
                .clone();
            let mut m = TerrainGenerateManager::default();
            m.start(&mut scene, input.clone(), kind).unwrap();
            finish(&mut m, &mut scene, Duration::ZERO);
            assert!(matches!(m.status(), Status::Done(_)));
            assert!(scene.undo());
            assert_eq!(
                scene.terrains().by_slot(input.slot).unwrap().terrain(),
                &original
            );
            assert!(!scene.undo());
        }
    }
    #[test]
    fn summary_counts_removed_and_created_chunks() {
        let (_, mut input) = fixture();
        input.desc.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(-1, 0)];
        input.settings.grid = Some(Grid {
            origin: [0, 0],
            size: [2, 1],
        });
        assert_eq!(
            input.summary(Kind::Generate),
            Summary {
                overwritten: 1,
                created: 1,
                removed: 1,
                estimated_bytes: 160 * 1024,
                steep_vertices: 0,
            }
        );
        input.settings.grid = Some(Grid {
            origin: [0, 0],
            size: [1, 1],
        });
        assert_eq!(input.summary(Kind::Generate).removed, 1);
    }
    #[test]
    fn tile_is_snapped_and_clamped() {
        let grid = Grid {
            origin: [-20, -10],
            size: [32, 24],
        };
        assert_eq!(
            preview_rect(grid, [-11, 100]),
            Grid {
                origin: [-12, -2],
                size: [16, 16]
            }
        );
        assert_eq!(
            preview_rect(
                Grid {
                    origin: [5, 6],
                    size: [1, 2]
                },
                [100, -100]
            ),
            Grid {
                origin: [5, 6],
                size: [1, 2]
            }
        );
    }
    #[test]
    fn stale_revision_and_scene_leave_terrain_unchanged() {
        let (mut scene, input) = fixture();
        let mut m = TerrainGenerateManager::default();
        let old = scene
            .terrains()
            .by_slot(input.slot)
            .unwrap()
            .terrain()
            .clone();
        m.start(&mut scene, input.clone(), Kind::Generate).unwrap();
        m.active.as_mut().unwrap().0.revision += 1;
        finish(&mut m, &mut scene, Duration::ZERO);
        assert!(matches!(m.status(), Status::Failed(_)));
        assert_eq!(
            scene.terrains().by_slot(input.slot).unwrap().terrain(),
            &old
        );
        assert!(!scene.undo());
        m.start(&mut scene, input, Kind::Generate).unwrap();
        let mut replacement = EditorScene::new_untitled().unwrap();
        finish(&mut m, &mut replacement, Duration::ZERO);
        assert!(matches!(m.status(), Status::Failed(_)));
    }
    #[test]
    fn cancellation_and_rule_edits_retain_height_stages() {
        let (_, mut input) = fixture();
        let rect = input.settings.grid.unwrap();
        let cancel = AtomicBool::new(false);
        let mut cache = None;
        let result = compute_cached(
            &input,
            Some((rect, true)),
            None,
            &mut cache,
            &cancel,
            |stage, _| {
                if stage == "chunks" {
                    cancel.store(true, Ordering::Release);
                }
            },
        );
        assert!(result.is_err());
        assert!(cache.as_ref().unwrap().coarse.is_some());
        cancel.store(false, Ordering::Release);
        let mut invalid = input.clone();
        invalid.settings.layers.push(engine_terrain_gen::LayerRule {
            layer: 254,
            ..Default::default()
        });
        assert!(load_cache_retained(&invalid, &mut cache).is_err());
        assert!(cache.as_ref().unwrap().coarse.is_some());
        input.settings.layers.push(engine_terrain_gen::LayerRule {
            layer: 0,
            ..Default::default()
        });
        let mut height_calls = 0;
        compute_cached(
            &input,
            Some((rect, true)),
            None,
            &mut cache,
            &cancel,
            |stage, _| {
                if stage == "draft" || stage == "coarse" || stage == "tile" {
                    height_calls += 1;
                }
            },
        )
        .unwrap();
        assert_eq!(height_calls, 0);
    }
    #[test]
    fn apply_after_rule_edit_reuses_exact_heights() {
        let (mut scene, mut input) = fixture();
        let rect = input.settings.grid.unwrap();
        let cancel = AtomicBool::new(false);
        let Output::Preview(_, cached) =
            compute(&input, Some((rect, true)), None, None, &cancel, |_, _| {}).unwrap()
        else {
            panic!()
        };
        input.settings.layers.push(engine_terrain_gen::LayerRule {
            layer: 0,
            ..Default::default()
        });
        let mut cache = Some(cached);
        let (_, old, before) = scene.prepare_terrain_generation(input.slot).unwrap();
        let mut cached_chunk_calls = 0;
        let mut height_calls = 0;
        let Output::Applied(applied) = compute_cached(
            &input,
            None,
            Some((Kind::Generate, old.clone(), before)),
            &mut cache,
            &cancel,
            |stage, _| {
                if stage == "cached chunks" {
                    cached_chunk_calls += 1;
                }
                if stage == "draft" || stage == "coarse" || stage == "tile" {
                    height_calls += 1;
                }
            },
        )
        .unwrap() else {
            panic!()
        };
        assert!(cached_chunk_calls > 0);
        assert_eq!(height_calls, 0);
        let Output::Applied(fresh) = compute_cached(
            &input,
            None,
            Some((Kind::Generate, old, None)),
            &mut None,
            &cancel,
            |_, _| {},
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(applied.terrain.full(), fresh.terrain.full());
    }
    #[test]
    fn cancelled_apply_returns_completed_coarse() {
        let (mut scene, input) = fixture();
        let (_, old, before) = scene.prepare_terrain_generation(input.slot).unwrap();
        let mut cache = None;
        let cancel = AtomicBool::new(false);
        let result = compute_cached(
            &input,
            None,
            Some((Kind::Generate, old, before)),
            &mut cache,
            &cancel,
            |stage, _| {
                if stage == "chunks" {
                    cancel.store(true, Ordering::Release);
                }
            },
        );
        assert!(result.is_err());
        assert!(cache.unwrap().coarse.is_some());
        assert!(!scene.undo());
    }
    #[test]
    fn unrelated_scene_revision_keeps_preview_but_blocks_apply() {
        let (scene, mut input) = fixture();
        input.scene_revision = input.scene_revision.wrapping_add(1);
        assert!(input.preview_current(&scene));
        assert!(!input.current(&scene));
        input.scene_revision = scene.revision();
        input.scene_path = Some("renamed.rvescene".into());
        assert!(input.preview_current(&scene));
        assert!(!input.current(&scene));
    }
    #[test]
    fn ready_preview_tracks_its_terrain_and_clears_ready_status_when_stale() {
        let (mut scene, input) = fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.request_preview(input, [0, 0], Duration::ZERO);
        manager.poll(Some(&mut scene), Duration::from_secs(1));
        finish(&mut manager, &mut scene, Duration::from_secs(1));
        manager.assets_changed(&crate::asset_watch::AssetChanges {
            paths: [engine_files::VirtualPath::parse("other.rvescene").unwrap()].into(),
            ..Default::default()
        });
        manager.preview_input.as_mut().unwrap().scene_revision += 1;
        manager.poll(Some(&mut scene), Duration::from_secs(2));
        assert!(manager.preview().is_some());
        assert!(matches!(
            manager.status(),
            Status::PreviewReady {
                exact: true,
                steep_vertices: 0
            }
        ));
        manager.preview_input.as_mut().unwrap().revision += 1;
        manager.poll(Some(&mut scene), Duration::from_secs(3));
        assert!(manager.preview().is_none());
        assert!(matches!(manager.status(), Status::Idle));
    }
    #[test]
    fn file_events_invalidate_only_the_current_heightmap_source() {
        use crate::asset_watch::AssetChanges;
        use engine_files::VirtualPath;
        let (_, mut input) = fixture();
        input.settings.base = BaseSettings::Heightmap(engine_terrain_gen::HeightmapSettings {
            path: VirtualPath::parse("sources/height.raw").unwrap(),
            min_height: 0.0,
            max_height: 10.0,
            detail: 0.0,
            raw_size: Some([2, 2]),
            raw_endian: Default::default(),
        });
        for changes in [
            AssetChanges {
                paths: [VirtualPath::parse("sources/height.raw").unwrap()].into(),
                ..Default::default()
            },
            AssetChanges {
                directory_paths: [VirtualPath::parse("sources").unwrap()].into(),
                ..Default::default()
            },
            AssetChanges {
                rescan: true,
                ..Default::default()
            },
        ] {
            let mut manager = TerrainGenerateManager::default();
            manager.request_preview(input.clone(), [0, 0], Duration::ZERO);
            manager.assets_changed(&AssetChanges {
                paths: [VirtualPath::parse("other.rvescene").unwrap()].into(),
                directory_paths: [VirtualPath::parse("source").unwrap()].into(),
                ..Default::default()
            });
            assert!(manager.needs_poll());
            manager.assets_changed(&changes);
            assert!(!manager.needs_poll());
            assert!(matches!(manager.status(), Status::Idle));
        }
    }
    #[test]
    fn heightmap_event_keeps_open_session_and_picture() {
        let (mut scene, slot, _) = session_fixture();
        let mut manager = TerrainGenerateManager::default();
        manager.open(slot);
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::ZERO);
        let mut input = manager.session_input.clone().unwrap();
        input.settings.base = BaseSettings::Heightmap(engine_terrain_gen::HeightmapSettings {
            path: engine_files::VirtualPath::parse("height.raw").unwrap(),
            min_height: 0.0,
            max_height: 10.0,
            detail: 0.0,
            raw_size: Some([2, 2]),
            raw_endian: Default::default(),
        });
        manager.session_input = Some(input.clone());
        manager.preview_input = Some(input);
        manager.pending = None;
        manager.preview = Some(Preview {
            chunks: Arc::new(Vec::new()),
            origin: [0, 0],
            cell_multiplier: 16,
            steep_vertices: 0,
            bounds: Grid {
                origin: [0, 0],
                size: [1, 1],
            },
        });
        manager.assets_changed(&crate::asset_watch::AssetChanges {
            rescan: true,
            ..Default::default()
        });
        assert!(manager.is_open(slot));
        assert!(manager.preview().is_some());
        assert!(manager.cache.is_none());
        manager.sync_session(Some(&scene), PathBuf::new(), false, Duration::from_secs(1));
        assert!(manager.pending.is_some());
        manager.close();
        manager.poll(Some(&mut scene), Duration::from_secs(1));
    }
    #[test]
    fn cache_reuses_coarse_and_invalidates_settings() {
        let (_, input) = fixture();
        let cancel = AtomicBool::new(false);
        let rect = input.settings.grid.unwrap();
        let Output::Preview(_, cache) =
            compute(&input, Some((rect, true)), None, None, &cancel, |_, _| {}).unwrap()
        else {
            panic!()
        };
        let ptr = cache.coarse.as_ref().unwrap() as *const Coarse;
        let cache = load_cache(&input, Some(cache)).unwrap();
        assert_eq!(ptr, cache.coarse.as_ref().unwrap() as *const Coarse);
        let mut changed = input.clone();
        changed.settings.seed += 1;
        let cache = load_cache(&changed, Some(cache)).unwrap();
        assert!(cache.coarse.is_none());
    }
    #[test]
    fn cancellation_preserves_document_and_next_job_succeeds() {
        let (mut scene, input) = fixture();
        let old = scene
            .terrains()
            .by_slot(input.slot)
            .unwrap()
            .terrain()
            .clone();
        let mut m = TerrainGenerateManager::default();
        m.start(&mut scene, input.clone(), Kind::Generate).unwrap();
        m.cancel();
        finish(&mut m, &mut scene, Duration::ZERO);
        assert_eq!(
            scene.terrains().by_slot(input.slot).unwrap().terrain(),
            &old
        );
        assert!(!scene.undo());
        m.start(&mut scene, input, Kind::Generate).unwrap();
        finish(&mut m, &mut scene, Duration::ZERO);
        assert!(matches!(m.status(), Status::Done(_)));
    }
    #[test]
    fn png_preflight_accounts_for_decoded_samples_before_reading_the_frame() {
        let files = crate::terrain_edit::streaming_tests::Files::new(vec![ChunkCoord::new(0, 0)]);
        let (_, mut input) = fixture();
        input.root = files.assets.clone();
        input.settings.base = BaseSettings::Heightmap(engine_terrain_gen::HeightmapSettings {
            path: engine_files::VirtualPath::parse("/height.PNG").unwrap(),
            min_height: 0.0,
            max_height: 10.0,
            detail: 0.0,
            raw_size: None,
            raw_endian: Default::default(),
        });
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 16384, 16384);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Sixteen);
        drop(encoder.write_header().unwrap());
        assert!(bytes.len() < 128);
        std::fs::write(files.assets.join("height.PNG"), bytes).unwrap();
        for kind in [None, Some(Kind::Generate), Some(Kind::Layers)] {
            let base = input.estimate(kind, 1, false).unwrap().working_bytes;
            let total = input
                .estimate_with_sources(kind, 1, false)
                .unwrap()
                .working_bytes;
            if kind == Some(Kind::Layers) {
                assert_eq!(total, base);
            } else {
                assert!(
                    total - base >= 1 << 30,
                    "accounted for only {} bytes",
                    total - base
                );
            }
        }
    }

    #[test]
    fn missing_heightmap_is_read_on_worker_and_fails_without_mutation() {
        let (mut scene, mut input) = fixture();
        input.settings.base = BaseSettings::Heightmap(engine_terrain_gen::HeightmapSettings {
            path: engine_files::VirtualPath::parse("/missing-heightmap.png").unwrap(),
            min_height: 0.0,
            max_height: 10.0,
            detail: 0.0,
            raw_size: None,
            raw_endian: Default::default(),
        });
        let mut m = TerrainGenerateManager::default();
        m.start(&mut scene, input, Kind::Generate).unwrap();
        finish(&mut m, &mut scene, Duration::ZERO);
        assert!(matches!(m.status(),Status::Failed(e) if e.contains("heightmap")));
        assert!(!scene.undo());
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    #[test]
    fn heightmap_content_not_path_controls_cache() {
        let mut desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Ground", "a.png",
        )]);
        desc.chunks = vec![ChunkCoord::new(0, 0)];
        let mut scene = EditorScene::new_untitled().unwrap();
        let slot = scene
            .terrains_mut()
            .add_loaded("Terrain.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        let root =
            std::env::temp_dir().join(format!("rve-heightmap-manager-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("height.raw");
        std::fs::write(&path, [0u8; 8]).unwrap();
        let mut input = Input::capture(&scene, slot, root.clone()).unwrap();
        input.settings.base = BaseSettings::Heightmap(engine_terrain_gen::HeightmapSettings {
            path: engine_files::VirtualPath::parse("/height.raw").unwrap(),
            min_height: 0.0,
            max_height: 10.0,
            detail: 0.0,
            raw_size: Some([2, 2]),
            raw_endian: Default::default(),
        });
        let cache = load_cache(&input, None).unwrap();
        let fingerprint = cache.fingerprint;
        std::fs::write(&path, [255u8; 8]).unwrap();
        let cache = load_cache(&input, Some(cache)).unwrap();
        assert_ne!(fingerprint, cache.fingerprint);
        input.settings.base = match input.settings.base {
            BaseSettings::Heightmap(mut h) => {
                h.raw_size = None;
                BaseSettings::Heightmap(h)
            }
            b => b,
        };
        assert!(load_cache(&input, None).err().unwrap().contains("raw_size"));
        std::fs::write(&path, [0u8; 3]).unwrap();
        if let BaseSettings::Heightmap(h) = &mut input.settings.base {
            h.raw_size = Some([2, 2]);
        }
        assert!(load_cache(&input, None).is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn panic_becomes_failure_and_manager_recovers() {
        let mut desc = TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Ground", "a.png",
        )]);
        desc.chunks = vec![ChunkCoord::new(0, 0)];
        let mut scene = EditorScene::new_untitled().unwrap();
        let slot = scene
            .terrains_mut()
            .add_loaded("Terrain.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        let mut input = Input::capture(&scene, slot, PathBuf::new()).unwrap();
        input.panic_worker = true;
        input.settings.erosion.enabled = false;
        let mut m = TerrainGenerateManager::default();
        m.start(&mut scene, input.clone(), Kind::Generate).unwrap();
        m.worker.take().unwrap().join().unwrap();
        m.poll(Some(&mut scene), Duration::ZERO);
        assert!(matches!(m.status(),Status::Failed(e) if e.contains("panicked")));
        assert!(!scene.undo());
        input.panic_worker = false;
        m.start(&mut scene, input, Kind::Generate).unwrap();
        m.worker.take().unwrap().join().unwrap();
        m.poll(Some(&mut scene), Duration::ZERO);
        assert!(matches!(m.status(), Status::Done(_)));
    }
}

#[cfg(test)]
mod reuse_tests {
    use super::tests::fixture;
    use super::*;
    #[test]
    fn moving_piece_keeps_coarse_and_apply_matches_uncached_bytes() {
        let (mut scene, mut input) = fixture();
        input.settings.grid = Some(Grid {
            origin: [0, 0],
            size: [2, 1],
        });
        let cancel = AtomicBool::new(false);
        let mut coarse_stages = 0;
        let mut retained = None;
        let interrupted = compute_cached(
            &input,
            Some((
                Grid {
                    origin: [0, 0],
                    size: [1, 1],
                },
                true,
            )),
            None,
            &mut retained,
            &cancel,
            |stage, _| {
                if stage == "coarse" {
                    coarse_stages += 1;
                }
                if stage == "tile" {
                    cancel.store(true, Ordering::Release);
                }
            },
        );
        assert!(interrupted.is_err());
        let cache = retained.unwrap();
        assert!(cache.coarse.is_some());
        assert!(cache.exact.is_none());
        cancel.store(false, Ordering::Release);
        assert!(coarse_stages > 0);
        coarse_stages = 0;
        let Output::Preview(_, cache) = compute(
            &input,
            Some((
                Grid {
                    origin: [1, 0],
                    size: [1, 1],
                },
                true,
            )),
            None,
            Some(cache),
            &cancel,
            |stage, _| {
                if stage == "coarse" {
                    coarse_stages += 1;
                }
            },
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(coarse_stages, 0);
        let (_, old, before) = scene.prepare_terrain_generation(input.slot).unwrap();
        let mut cached_stages = Vec::new();
        let Output::Applied(cached) = compute(
            &input,
            None,
            Some((Kind::Generate, old.clone(), before.clone())),
            Some(cache),
            &cancel,
            |stage, _| cached_stages.push(stage),
        )
        .unwrap() else {
            panic!()
        };
        let Output::Applied(fresh) = compute(
            &input,
            None,
            Some((Kind::Generate, old, before)),
            None,
            &cancel,
            |_, _| {},
        )
        .unwrap() else {
            panic!()
        };
        assert!(!cached_stages.contains(&"coarse"));
        assert_eq!(cached.terrain.full(), fresh.terrain.full());
    }
    #[test]
    fn cancellation_at_progress_stages_does_not_publish() {
        for target in ["draft", "coarse", "chunks", "snapshots"] {
            let (mut scene, input) = fixture();
            let cancel = AtomicBool::new(false);
            let (_, old, before) = scene.prepare_terrain_generation(input.slot).unwrap();
            let original = old.clone();
            let result = compute(
                &input,
                None,
                Some((Kind::Generate, old, before)),
                None,
                &cancel,
                |stage, _| {
                    if stage == target {
                        cancel.store(true, Ordering::Release);
                    }
                },
            );
            assert!(result.is_err(), "stage {target}");
            assert_eq!(
                scene.terrains().by_slot(input.slot).unwrap().terrain(),
                original.full().unwrap().as_ref()
            );
            assert!(!scene.undo());
        }
    }
}

#[cfg(test)]
mod window_settings_tests {
    use super::*;
    #[test]
    fn cancel_keeps_window_and_selection_change_closes_it() {
        let mut manager = TerrainGenerateManager::default();
        manager.open(7);
        manager.cancel_preview();
        assert!(!manager.session_open());
        assert_eq!(manager.window_slot(), Some(7));
        manager.start_preview();
        assert!(manager.session_open());
        manager.cancel_preview();
        manager.sync_session(None, PathBuf::new(), false, Duration::ZERO);
        assert_eq!(manager.window_slot(), None);
    }
    #[test]
    fn outline_samples_exact_and_draft_relief() {
        for multiplier in [1, 16] {
            let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
            chunk.set_height_q(0, 0, 123).unwrap();
            let preview = Preview {
                chunks: Arc::new(vec![chunk]),
                origin: [0, 0],
                cell_multiplier: multiplier,
                steep_vertices: 0,
                bounds: Grid {
                    origin: [0, 0],
                    size: [multiplier, multiplier],
                },
            };
            let desc = TerrainDesc::new(vec![]);
            let segments = preview.outline(&desc);
            assert_eq!(segments.len(), 32 * multiplier as usize);
            assert_eq!(segments[0][0].y, (123.0 * desc.height_step) as f32);
            for point in segments.iter().flatten() {
                assert!(
                    point.x == 0.0
                        || point.z == 0.0
                        || point.x == 256.0 * multiplier as f32 * desc.cell_size as f32
                        || point.z == 256.0 * multiplier as f32 * desc.cell_size as f32
                );
            }
        }
    }
}

// Hidden viewports defer publication until they are drawn again.
pub fn wait_for_upload(scene: Option<&EditorScene>, slot: u64, drawable: bool) -> bool {
    drawable
        && scene.is_some_and(|scene| {
            scene.terrains().by_slot(slot).is_some()
                && scene
                    .view()
                    .objects
                    .iter()
                    .filter_map(|object| object.terrain.as_ref())
                    .any(|terrain| {
                        scene.terrains().slot_for_path(terrain.terrain.as_str()) == Some(slot)
                    })
        })
}

#[cfg(test)]
mod upload_modal_tests {
    #[test]
    fn publication_wait_requires_existing_reference_and_drawable_viewport() {
        let (mut scene, input) = super::tests::fixture();
        assert!(!super::wait_for_upload(Some(&scene), input.slot, true));
        let id = scene
            .create_terrain_from_asset(
                engine_files::VirtualPath::parse("Referenced.rveterrain").unwrap(),
                engine_terrain::Terrain::new(input.desc).unwrap(),
                [0.0; 3],
                "Terrain",
            )
            .unwrap();
        let slot = scene.terrain_for_object(&id).unwrap().slot();
        assert!(super::wait_for_upload(Some(&scene), slot, true));
        assert!(!super::wait_for_upload(Some(&scene), slot, false));
        assert!(!super::wait_for_upload(Some(&scene), u64::MAX, true));
        assert!(!super::wait_for_upload(None, slot, true));
    }
}

#[cfg(test)]
mod geo_tests {
    use super::*;
    use engine_files::VirtualPath;
    use engine_terrain_gen::{GeoClass, GeoObject, GeoShape, HeightGrid, LatLon};

    struct Project {
        root: PathBuf,
        scene: EditorScene,
        input: Input,
    }
    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    /// Two layers and a foliage type; rules use the forest and the road of `map.rvegeo`.
    fn project(name: &str, base: &str) -> Project {
        let root = std::env::temp_dir().join(format!("rve-geo-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut desc = TerrainDesc::new(vec![
            engine_terrain::TerrainLayer::new(0, "Ground", "a.png"),
            engine_terrain::TerrainLayer::new(1, "Forest", "a.png"),
        ]);
        desc.foliage_types = vec![engine_terrain::TerrainFoliageType::new(0, "Grass")];
        desc.chunks = vec![ChunkCoord::new(-1, 0)];
        let mut scene = EditorScene::new_untitled().unwrap();
        let slot = scene
            .terrains_mut()
            .add_loaded("Terrain.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        let settings = GeneratorSettings::from_toml(&format!(
            "[geo]\npath='map.rvegeo'\nscale=0.5\n[base]\n{base}\n[erosion]\nenabled=false\n\
             [[layers]]\nlayer=0\n[[layers]]\nlayer=1\nareas=['forest']\narea_falloff=4.0\n\
             [[foliage]]\nexclude_areas=['road']"
        ))
        .unwrap();
        scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                crate::terrain_edit::GeneratorState::Loaded(settings),
                None,
            )
            .unwrap();
        let input = Input::capture(&scene, slot, root.clone()).unwrap();
        let project = Project { root, scene, input };
        project.write(0.0, 200.0);
        project
    }
    impl Project {
        fn write(&self, height: f32, forest: f32) {
            let area = GeoArea {
                center: LatLon { lat: 1.0, lon: 2.0 },
                size: 1100.0,
                sources: Vec::new(),
                heights: Some(HeightGrid {
                    origin: [-550.0, -550.0],
                    step: 275.0,
                    size: [5, 5],
                    heights: (0..25).map(|i| height + i as f32).collect(),
                }),
                osm: Some(vec![
                    GeoObject {
                        class: GeoClass::Forest,
                        shape: GeoShape::Polygon(vec![vec![
                            [-400.0, 40.0],
                            [-400.0 + forest, 40.0],
                            [-300.0, 400.0],
                        ]]),
                    },
                    GeoObject {
                        class: GeoClass::Road,
                        shape: GeoShape::Line {
                            points: vec![[-600.0, 100.0], [600.0, 300.0]],
                            width: 8.0,
                            bridge: false,
                        },
                    },
                ]),
            };
            std::fs::write(self.root.join("map.rvegeo"), area.encode().unwrap()).unwrap();
        }
        fn terrain(&self) -> Terrain {
            let entry = self.scene.terrains().by_slot(self.input.slot).unwrap();
            entry.terrain().clone()
        }
        fn apply(&mut self, kind: Kind) -> Status {
            let mut manager = TerrainGenerateManager::default();
            let input = Input::capture(&self.scene, self.input.slot, self.root.clone()).unwrap();
            manager.start(&mut self.scene, input, kind).unwrap();
            manager.finish_for_tests(&mut self.scene);
            manager.status().clone()
        }
        /// Height stages repeated by an exact preview with the cache.
        fn heights_rebuilt(&self, cache: &mut Option<Box<Cache>>) -> (bool, Vec<TerrainChunk>) {
            let mut rebuilt = false;
            let output = compute_cached(
                &self.input,
                Some((self.input.grid(), true)),
                None,
                cache,
                &AtomicBool::new(false),
                |stage, _| rebuilt |= ["draft", "coarse", "tile"].contains(&stage),
            )
            .unwrap();
            let Output::Preview(preview, new) = output else {
                panic!()
            };
            *cache = Some(new);
            (rebuilt, preview.chunks.to_vec())
        }
    }
    #[test]
    fn partial_applies_use_areas_over_noise_without_a_preview() {
        let mut p = project("apply", "kind='noise'");
        let blank = p.terrain();
        for kind in [Kind::Layers, Kind::Foliage] {
            assert!(matches!(p.apply(kind), Status::Done(_)));
        }
        let painted = p.terrain();
        let c = painted.chunk(ChunkCoord::new(-1, 0)).unwrap();
        // The forest corner is at (-200, 20) terrain metres, the road at (-256, 47..52).
        assert_eq!(c.layer_weight(256 - 180, 40, 1), Some(255));
        assert_eq!(c.layer_weight(256 - 40, 40, 1), Some(0));
        assert_eq!(c.foliage_at(100, 200).unwrap().density, 1);
        assert_eq!(c.foliage_at(256 - 100, 83).unwrap().density, 0);
        assert_eq!(
            c.height_offsets(),
            blank
                .chunk(ChunkCoord::new(-1, 0))
                .unwrap()
                .height_offsets()
        );
        assert!(matches!(p.apply(Kind::Generate), Status::Done(_)));
        let generated = p.terrain();
        for kind in [Kind::Layers, Kind::Foliage] {
            assert!(matches!(p.apply(kind), Status::Done(_)));
            assert_eq!(p.terrain(), generated);
        }
    }
    #[test]
    fn unreadable_area_fails_every_operation() {
        let mut p = project("missing", "kind='noise'");
        let before = p.terrain();
        for bytes in [None, Some(b"broken")] {
            let path = p.root.join("map.rvegeo");
            std::fs::remove_file(&path).unwrap();
            if let Some(bytes) = bytes {
                std::fs::write(&path, bytes).unwrap();
            }
            for kind in [Kind::Generate, Kind::Layers, Kind::Foliage] {
                let status = p.apply(kind);
                assert!(
                    matches!(&status, Status::Failed(e) if e.contains("map.rvegeo")),
                    "{status:?}"
                );
                assert_eq!(p.terrain(), before);
            }
            p.write(0.0, 200.0);
        }
    }
    #[test]
    fn changed_area_file_cancels_every_operation() {
        for kind in [Kind::Generate, Kind::Layers, Kind::Foliage] {
            let mut p = project(&format!("stale-{kind:?}"), "kind='noise'");
            let before = p.terrain();
            let mut manager = TerrainGenerateManager::default();
            manager.start(&mut p.scene, p.input.clone(), kind).unwrap();
            let changes = |path: &str| crate::asset_watch::AssetChanges {
                paths: [VirtualPath::parse(path).unwrap()].into(),
                ..Default::default()
            };
            manager.assets_changed(&changes("other.rvegeo"));
            assert!(!matches!(manager.status(), Status::Failed(_)));
            manager.assets_changed(&changes("map.rvegeo"));
            assert!(matches!(manager.status(), Status::Failed(e) if e.contains("stale")));
            manager.finish_for_tests(&mut p.scene);
            assert_eq!(p.terrain(), before);
        }
    }
    #[test]
    fn steep_road_sides_are_reported_the_same_with_and_without_a_preview() {
        let mut p = project("steep", "kind='noise'\nfeature_size=150.0");
        let settings = GeneratorSettings {
            geo: p.input.settings.geo.clone().map(|mut geo| {
                geo.roads.reach = 6.0;
                geo.roads.slope = 10.0;
                geo
            }),
            ..p.input.settings.clone()
        };
        p.scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                crate::terrain_edit::GeneratorState::Loaded(settings),
                None,
            )
            .unwrap();
        p.input = Input::capture(&p.scene, p.input.slot, p.root.clone()).unwrap();
        let mut cache = None;
        p.heights_rebuilt(&mut cache);
        let (_, old, before) = p.scene.prepare_terrain_generation(p.input.slot).unwrap();
        let output = compute_cached(
            &p.input,
            None,
            Some((Kind::Generate, old, before)),
            &mut cache,
            &AtomicBool::new(false),
            |_, _| {},
        );
        let Ok(Output::Applied(warm)) = output else {
            panic!()
        };
        assert!(warm.steep_vertices > 0);
        let mut manager = TerrainGenerateManager::default();
        let input = Input::capture(&p.scene, p.input.slot, p.root.clone()).unwrap();
        manager.start(&mut p.scene, input, Kind::Generate).unwrap();
        manager.worker.take().unwrap().join().unwrap();
        let messages = manager.poll(Some(&mut p.scene), Duration::ZERO);
        assert!(
            messages.contains(&steep_warning(warm.steep_vertices)),
            "{messages:?}"
        );
        assert!(
            matches!(manager.status(), Status::Done(s) if s.steep_vertices == warm.steep_vertices)
        );
        assert_eq!(manager.last_apply_steep, warm.steep_vertices);
        assert_eq!(p.terrain(), **warm.terrain.full().unwrap());
    }
    #[test]
    fn only_height_inputs_rebuild_height_stages() {
        for base in ["kind='noise'", "kind='geo'"] {
            let geo_base = base.contains("geo");
            let mut p = project(if geo_base { "cache" } else { "cache-noise" }, base);
            let mut cache = None;
            let (rebuilt, mut last) = p.heights_rebuilt(&mut cache);
            assert!(rebuilt);
            assert_eq!(p.heights_rebuilt(&mut cache), (false, last.clone()));
            for step in 0..7 {
                match step {
                    0 => p.input.settings.layers[1].area_falloff = 9.0,
                    1 => p.write(0.0, 300.0),
                    2 => p.write(50.0, 300.0),
                    3 => p.input.settings.geo.as_mut().unwrap().scale = 0.6,
                    4 => p.input.settings.geo.as_mut().unwrap().offset = [10.0, 0.0],
                    5 => p.input.settings.geo.as_mut().unwrap().roads.width_scale = 2.0,
                    _ => p.input.settings.geo.as_mut().unwrap().roads.enabled = false,
                }
                let (rebuilt, chunks) = p.heights_rebuilt(&mut cache);
                assert_eq!(rebuilt, geo_base && (2..5).contains(&step), "{base} {step}");
                // New heights of the file do not matter to noise.
                assert_eq!(chunks != last, geo_base || step != 2, "{base} {step}");
                assert_eq!(p.heights_rebuilt(&mut None).1, chunks, "{base} {step}");
                last = chunks;
            }
        }
    }
}
