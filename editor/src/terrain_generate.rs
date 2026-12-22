//! CPU-only background terrain generation. All document mutations happen in poll.
#![allow(dead_code)] // UI and MCP consumers are added in the next phase.
use crate::{scene_edit::EditorScene, terrain_edit::TerrainSnapshot};
use engine_terrain::{ChunkCoord, Terrain, TerrainChunk, TerrainDesc};
use engine_terrain_gen::{BaseSettings, Coarse, Draft, GeneratorSettings, Grid, Heightmap, Plan};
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
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub overwritten: usize,
    pub created: usize,
    pub removed: usize,
    pub estimated_bytes: usize,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Previewing,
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
    desc: TerrainDesc,
    root: PathBuf,
    slot: u64,
    revision: u64,
    scene_revision: u64,
    path: String,
    scene_path: Option<String>,
    coords: Vec<ChunkCoord>,
    #[cfg(test)]
    panic_worker: bool,
}
impl Input {
    pub fn capture(scene: &EditorScene, slot: u64, root: PathBuf) -> Result<Self, String> {
        let entry = scene
            .terrains()
            .by_slot(slot)
            .ok_or("terrain slot is not loaded")?;
        let mut settings = entry.generator().settings()?;
        let coords: Vec<_> = entry.terrain().chunks().map(|(c, _)| *c).collect();
        if coords.is_empty() {
            return Err("terrain is empty".into());
        }
        if settings.grid.is_none() {
            let min = [
                coords.iter().map(|c| c.x).min().unwrap(),
                coords.iter().map(|c| c.z).min().unwrap(),
            ];
            let max = [
                coords.iter().map(|c| c.x).max().unwrap(),
                coords.iter().map(|c| c.z).max().unwrap(),
            ];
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
        settings.validate_rules(entry.terrain().desc())?;
        Ok(Self {
            settings,
            desc: entry.terrain().desc().clone(),
            root,
            slot,
            revision: entry.revision(),
            scene_revision: scene.revision(),
            path: entry.path().into(),
            scene_path: scene.path().map(ToString::to_string),
            coords,
            #[cfg(test)]
            panic_worker: false,
        })
    }
    fn current(&self, scene: &EditorScene) -> bool {
        self.scene_revision == scene.revision()
            && self.scene_path == scene.path().map(ToString::to_string)
            && scene.terrains().by_slot(self.slot).is_some_and(|e| {
                e.revision() == self.revision
                    && e.path() == self.path
                    && e.terrain().desc() == &self.desc
            })
    }
    pub fn summary(&self, kind: Kind) -> Summary {
        if kind != Kind::Generate {
            return Summary {
                overwritten: self.coords.len(),
                estimated_bytes: self.coords.len() * 80 * 1024,
                ..Default::default()
            };
        }
        let grid = self.settings.grid.unwrap();
        let overwritten = self.coords.iter().filter(|c| contains(grid, **c)).count();
        let count = (grid.size[0] * grid.size[1]) as usize;
        Summary {
            overwritten,
            created: count - overwritten,
            removed: self.coords.len() - overwritten,
            estimated_bytes: count * 80 * 1024,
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
}
struct Cache {
    key: String,
    fingerprint: Option<blake3::Hash>,
    plan: Plan,
    draft: Option<Draft>,
    coarse: Option<Coarse>,
    exact: Option<(Grid, Arc<Vec<TerrainChunk>>)>,
    draft_chunks: Option<(Grid, Arc<Vec<TerrainChunk>>)>,
}
struct Applied {
    terrain: Arc<Terrain>,
    before: Arc<TerrainSnapshot>,
    after: Arc<TerrainSnapshot>,
}
enum Output {
    Preview(Preview, Box<Cache>),
    Applied(Applied),
}
enum Event {
    Progress(u64, &'static str, f32),
    Finished(u64, Result<Output, String>),
}
struct Pending {
    input: Input,
    tile: Grid,
    since: Duration,
    exact: bool,
}
pub struct TerrainGenerateManager {
    status: Status,
    generation: u64,
    worker: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    sender: Sender<Event>,
    receiver: Receiver<Event>,
    cache: Option<Box<Cache>>,
    preview: Option<Preview>,
    pending: Option<Pending>,
    queued: Option<(Input, ApplyInput)>,
    active: Option<(Input, Option<Kind>)>,
}
impl Default for TerrainGenerateManager {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            status: Status::Idle,
            generation: 0,
            worker: None,
            cancel: Arc::new(AtomicBool::new(false)),
            sender,
            receiver,
            cache: None,
            preview: None,
            pending: None,
            queued: None,
            active: None,
        }
    }
}
impl TerrainGenerateManager {
    pub fn status(&self) -> &Status {
        &self.status
    }
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }
    pub fn needs_poll(&self) -> bool {
        self.worker.is_some() || self.pending.is_some() || self.queued.is_some()
    }
    pub fn is_running(&self) -> bool {
        self.worker.is_some()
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
        self.status = Status::Previewing;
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
        self.cancel();
        self.cache = None;
        self.preview = None;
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
        self.cancel();
        if !input.current(scene) {
            return Err("terrain generation is stale".into());
        }
        let (revision, terrain, before) = scene.prepare_terrain_generation(input.slot)?;
        let mut input = input;
        input.revision = revision;
        input.scene_revision = scene.revision();
        let summary = input.summary(kind);
        self.preview = None;
        if self.worker.is_some() {
            self.queued = Some((input, (kind, terrain, before)));
            self.status = Status::Cancelling;
        } else {
            self.launch(input, None, Some((kind, terrain, before)));
        }
        Ok(summary)
    }
    fn launch(
        &mut self,
        input: Input,
        preview: Option<(Grid, bool)>,
        apply: Option<(Kind, Arc<Terrain>, Option<Arc<TerrainSnapshot>>)>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        let kind = apply.as_ref().map(|v| v.0);
        self.active = Some((input.clone(), kind));
        self.status = kind.map_or(Status::Previewing, |kind| Status::Running {
            kind,
            stage: "prepare",
            fraction: 0.0,
        });
        let cache = self.cache.take();
        self.worker = Some(std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                compute(&input, preview, apply, cache, &cancel, |stage, p| {
                    let _ = sender.send(Event::Progress(generation, stage, p));
                })
            }))
            .unwrap_or_else(|_| Err("terrain generation worker panicked".into()));
            // compute has released all source terrain references before completion.
            let _ = sender.send(Event::Finished(generation, result));
        }));
    }
    pub fn poll(&mut self, mut scene: Option<&mut EditorScene>, now: Duration) -> Vec<String> {
        let mut messages = Vec::new();
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Progress(g, stage, fraction) if g == self.generation => {
                    if let Some((_, Some(kind))) = &self.active {
                        self.status = Status::Running {
                            kind: *kind,
                            stage,
                            fraction,
                        };
                    }
                }
                Event::Finished(g, result) => {
                    if let Some(worker) = self.worker.take() {
                        let _ = worker.join();
                    }
                    let active = self.active.take();
                    if g != self.generation {
                        messages.push("Discarded terrain generation result: generation was cancelled or superseded".into());
                        if self.pending.is_none() {
                            self.status = Status::Idle;
                        }
                        continue;
                    }
                    let Some((input, kind)) = active else {
                        continue;
                    };
                    if !scene.as_deref().is_some_and(|s| input.current(s)) {
                        self.status = Status::Failed(
                            "terrain generation is stale: scene or terrain changed".into(),
                        );
                        self.cache = None;
                        messages.push("Discarded stale terrain generation result".into());
                        self.pending = None;
                        continue;
                    }
                    match result {
                        Ok(Output::Preview(p, cache)) => {
                            self.preview = Some(p);
                            self.cache = Some(cache);
                        }
                        Ok(Output::Applied(a)) => {
                            let summary = input.summary(kind.unwrap());
                            match scene.as_deref_mut().unwrap().apply_generated_terrain(
                                input.slot,
                                &input.path,
                                input.revision,
                                input.desc,
                                a.terrain,
                                a.before,
                                a.after,
                            ) {
                                Ok(warning) => {
                                    if let Some(w) = warning {
                                        messages.push(w);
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
type ApplyInput = (Kind, Arc<Terrain>, Option<Arc<TerrainSnapshot>>);
fn compute(
    input: &Input,
    preview: Option<(Grid, bool)>,
    apply: Option<ApplyInput>,
    cache: Option<Box<Cache>>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&'static str, f32),
) -> Result<Output, String> {
    #[cfg(test)]
    assert!(!input.panic_worker, "injected worker panic");
    let threads =
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    if let Some((kind, old, before)) = apply {
        let new = match kind {
            Kind::Generate => {
                let mut cache = load_cache(input, cache)?;
                let ready = cache.exact.take().map_or_else(Vec::new, |(_, chunks)| {
                    Arc::try_unwrap(chunks).unwrap_or_else(|shared| shared.as_ref().clone())
                });
                cache.plan.generate_with_chunks(
                    ready,
                    cache.coarse.as_ref(),
                    threads,
                    |p| progress(p.stage, p.fraction),
                    cancel,
                )?
            }
            Kind::Layers => {
                drop(cache);
                engine_terrain_gen::apply_layers(
                    &old,
                    &input.settings,
                    threads,
                    |p| progress(p.stage, p.fraction),
                    cancel,
                )?
            }
            Kind::Foliage => {
                drop(cache);
                engine_terrain_gen::apply_foliage(
                    &old,
                    &input.settings,
                    threads,
                    |p| progress(p.stage, p.fraction),
                    cancel,
                )?
            }
        };
        if cancel.load(Ordering::Acquire) {
            return Err("terrain generation cancelled".into());
        }
        progress("snapshots", 1.0);
        let before = match before {
            Some(b) => b,
            None => TerrainSnapshot::capture(&old)?,
        };
        drop(old);
        let after = TerrainSnapshot::capture(&new)?;
        if cancel.load(Ordering::Acquire) {
            return Err("terrain generation cancelled".into());
        }
        return Ok(Output::Applied(Applied {
            terrain: Arc::new(new),
            before,
            after,
        }));
    }
    let mut cache = load_cache(input, cache)?;
    let (rect, exact) = preview.unwrap();
    let chunks = if exact {
        if cache.coarse.is_none() {
            let draft = match cache.draft.take() {
                Some(d) => d,
                None => cache
                    .plan
                    .draft(threads, |p| progress("draft", p), cancel)?,
            };
            cache.coarse = Some(cache.plan.continue_coarse(
                draft,
                threads,
                |p| progress("coarse", p),
                cancel,
            )?);
        }
        if !cache.exact.as_ref().is_some_and(|(r, _)| *r == rect) {
            cache.exact = Some((
                rect,
                Arc::new(cache.plan.chunks(
                    cache.coarse.as_ref().unwrap(),
                    rect,
                    threads,
                    |p| progress("chunks", p),
                    cancel,
                )?),
            ));
        }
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
    Ok(Output::Preview(
        Preview {
            chunks,
            origin: rect.origin,
            cell_multiplier: if exact { 1 } else { 16 },
        },
        cache,
    ))
}
fn load_cache(input: &Input, cache: Option<Box<Cache>>) -> Result<Box<Cache>, String> {
    let bytes = match &input.settings.base {
        BaseSettings::Heightmap(h) => Some(
            std::fs::read(input.root.join(h.path.as_str().trim_start_matches('/')))
                .map_err(|e| format!("heightmap {}: {e}", h.path))?,
        ),
        _ => None,
    };
    let fingerprint = bytes.as_ref().map(|b| blake3::hash(b));
    let key = format!("{}\n{:?}", input.settings.to_toml()?, input.desc);
    if let Some(cache) = cache
        && cache.key == key
        && cache.fingerprint == fingerprint
    {
        return Ok(cache);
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
    let plan = engine_terrain_gen::prepare(input.settings.clone(), input.desc.clone(), source)?;
    Ok(Box::new(Cache {
        key,
        fingerprint,
        plan,
        draft: None,
        coarse: None,
        exact: None,
        draft_chunks: None,
    }))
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
    fn finish(manager: &mut TerrainGenerateManager, scene: &mut EditorScene, now: Duration) {
        // Join is a deterministic synchronization hook; no clock or scheduling assumptions.
        if let Some(w) = manager.worker.take() {
            w.join().unwrap();
        }
        manager.poll(Some(scene), now);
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
        input.coords = vec![ChunkCoord::new(0, 0), ChunkCoord::new(-1, 0)];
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
                estimated_bytes: 160 * 1024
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
        let Output::Preview(_, cache) = compute(
            &input,
            Some((
                Grid {
                    origin: [0, 0],
                    size: [1, 1],
                },
                true,
            )),
            None,
            None,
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
        assert_eq!(cached.terrain, fresh.terrain);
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
                original.as_ref()
            );
            assert!(!scene.undo());
        }
    }
}
