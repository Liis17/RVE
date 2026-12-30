//! One bounded producer shared by the open scene's terrain paths. A complete
//! prepared window is the unit of publication, including across a stroke/Undo.
use super::*;
use crate::terrain_edit::{
    TerrainPublication,
    pages::{Pages, header},
};
use engine_render::{
    PreparedTerrainPage, TerrainChunkFormat, TerrainDemand, TerrainHierarchyBudget as Budget,
    TerrainPageKey as Key, TerrainPublication as Published, TerrainUploadGuard as Guard,
};
use engine_scene_render::{
    prepare_snapshot_terrain_page, prepare_terrain_page,
    terrain_stream::{PageInput, PlanInput, base, children, key, occupied},
};
use engine_terrain::{FarHierarchy, FarTile, FarTileKey, TerrainDesc, TerrainError};
use std::{collections::VecDeque, thread::JoinHandle};

fn invalid(e: impl ToString) -> RenderError {
    RenderError::InvalidTerrain(e.to_string())
}

// Leave enough real slots for a disjoint replacement of the entire window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    paths: usize,
    placements: usize,
    views: usize,
}
impl Limits {
    fn for_path(paths: usize, placements: usize, chunks: usize) -> Result<Self, RenderError> {
        let limits = Self {
            paths,
            placements,
            views: 2,
        };
        limits.check(chunks)?;
        Ok(limits)
    }
    fn budget(self) -> Budget {
        Budget::for_scene(self.paths, self.placements.saturating_mul(self.views))
    }
    fn check(self, chunks: usize) -> Result<(), RenderError> {
        let budget = self.budget();
        budget.check_views(self.placements, self.views)?;
        budget.check_window(chunks)?;
        let chains = self.placements.saturating_mul(self.views).min(chunks);
        // An optional third view must fit disjoint replacements. The
        // ordinary views can share chains and always keep all nearest roots.
        if self.full() < chains
            || (self.views > 2 && self.pages() < (17 * chains).min(chunks.saturating_mul(5)))
        {
            return Err(invalid(
                "insufficient terrain slots for the views and their replacement",
            ));
        }
        Ok(())
    }
    fn pages(self) -> usize {
        let b = self.budget();
        (b.slots - b.reserve) as usize / 2
    }
    fn full(self) -> usize {
        (self.budget().full_limit() / 2).min(crate::terrain_edit::pages::CACHE_PAGES)
    }
    fn capacity(self) -> u32 {
        (2 * self.full()) as u32 + self.budget().full_reserve
    }
}

/// Select a route once for the normal views. An extra capture can be
/// refused, but must never change Scene/Game resources or start fallback.
#[derive(Default)]
pub(super) struct Routes {
    pub placements: BTreeMap<u64, usize>,
    pub streaming: BTreeMap<u64, usize>,
}

impl Routes {
    pub fn new(scene: &EditorScene) -> Self {
        let mut placements = BTreeMap::new();
        for object in &scene.view().objects {
            if let Some(t) = &object.terrain
                && let Some(slot) = scene.terrains().slot_for_path(t.terrain.as_str())
            {
                *placements.entry(slot).or_default() += 1;
            }
        }
        let paged = placements
            .iter()
            .filter_map(|(&slot, &instances)| {
                let e = scene.terrains().by_slot(slot)?;
                e.pages()
                    .map(|_| (slot, (instances, e.desc().chunks.len())))
            })
            .collect();
        Self {
            placements,
            streaming: Self::select(&paged),
        }
    }

    fn select(paged: &BTreeMap<u64, (usize, usize)>) -> BTreeMap<u64, usize> {
        let required = paged
            .values()
            .filter(|(_, n)| *n > LEGACY_GPU_SLOTS)
            .count();
        let fits = |count| {
            let mut available = 0;
            for &(instances, chunks) in paged.values() {
                if Limits::for_path(count, instances, chunks).is_ok() {
                    available += 1;
                } else if chunks > LEGACY_GPU_SLOTS {
                    return false;
                }
            }
            available >= count
        };
        // Increasing the number of paths can only shrink each allotment.
        // Keep all v2-only paths and as many eligible old ones as will fit.
        let mut count = required;
        let mut upper = paged.len().min(Budget::default().slots as usize);
        if fits(paged.len()) {
            count = paged.len();
        }
        while count < upper {
            let mid = count + (upper - count).div_ceil(2);
            if fits(mid) {
                count = mid;
            } else {
                upper = mid - 1;
            }
        }
        let mut optional = count - required;
        paged
            .iter()
            .filter_map(|(&slot, &(instances, chunks))| {
                if chunks <= LEGACY_GPU_SLOTS {
                    if optional == 0 || Limits::for_path(count, instances, chunks).is_err() {
                        return None;
                    }
                    optional -= 1;
                }
                Some((slot, instances))
            })
            .collect()
    }

    fn check_capture(&self, scene: &EditorScene) -> Result<(), String> {
        for (&slot, &placements) in &self.placements {
            let Some(e) = scene.terrains().by_slot(slot) else {
                continue;
            };
            if self.streaming.contains_key(&slot) {
                Limits {
                    paths: self.streaming.len(),
                    placements,
                    views: 3,
                }
                .check(e.desc().chunks.len())
                .map_err(|e| format!("capture_view requires a third terrain view: {e}"))?;
            }
            if let Some(error) = e.render_error() {
                return Err(format!("capture_view: {}: {error}", e.path()));
            }
        }
        Ok(())
    }
}

pub(super) fn check_capture(scene: &EditorScene) -> Result<(), String> {
    Routes::new(scene).check_capture(scene)
}

#[derive(Clone, Debug, PartialEq)]
struct Request {
    revision: u64,
    cameras: Vec<[f64; 2]>,
    far: f64,
    priority: Vec<ChunkCoord>,
}

impl Request {
    fn new(entry: &EditorTerrain, views: &TerrainViews<'_>) -> Self {
        let instances = views.instances;
        let mut cameras = Vec::new();
        let mut far = 0f64;
        for camera in views.cameras {
            far = far.max(f64::from(camera.absolute.far));
            for t in instances.iter().filter(|i| i.path.as_str() == entry.path()) {
                let [x, _, z] = match (camera.position, t.position) {
                    (WorldPoint::Exact(a), WorldPoint::Exact(b)) => a.relative_to(b),
                    (a, b) => {
                        let a = a.to_meters();
                        let b = b.to_meters();
                        std::array::from_fn(|i| a[i] - b[i])
                    }
                };
                // A sixteenth of a chunk is well within the planner's overlap.
                let step = entry.desc().cell_size * 16.;
                let eye = [x, z].map(|v| (v / step).floor() * step);
                if !cameras.contains(&eye) {
                    cameras.push(eye);
                }
            }
        }
        Self {
            revision: entry.revision(),
            cameras,
            far,
            priority: views
                .priorities
                .get(&entry.slot())
                .into_iter()
                .flatten()
                .copied()
                .chain(entry.changed_chunks().iter().copied().take(9))
                .collect(),
        }
    }
}

struct Tree {
    revision: u64,
    hierarchy: FarHierarchy<'static>,
}

/// Only visible nodes and a small number of recently visited leaves survive a
/// batch. Interior nodes outside the cut die on return from depth-first traversal.
#[derive(Default)]
struct Builder {
    tree: Option<Tree>,
    tiles: BTreeMap<Key, Arc<FarTile>>,
    recent: VecDeque<Key>,
}

/// A completed worker packet is only a proposal. Keep the actual visible
/// window alive independently of worker cancellation and format changes.
struct Displayed {
    version: Arc<()>,
    pages: BTreeSet<TerrainDemand>,
}

struct Input {
    replacing_legacy: bool,
    displayed: Option<Arc<Displayed>>,
    data: Arc<Pages>,
    means: Vec<[f32; 3]>,
    format: Arc<TerrainChunkFormat>,
    guard: Guard,
    limits: Limits,
    request: Request,
}

impl Input {
    fn check(&self) -> Result<(), String> {
        if self.guard.current() {
            Ok(())
        } else {
            Err("terrain snapshot superseded".into())
        }
    }
    fn desired(&self, loaded: &BTreeSet<ChunkCoord>) -> Vec<TerrainDemand> {
        let p = &self.data;
        let eyes = &self.request.cameras;
        let plan = p.area.plan(&PlanInput {
            cameras: eyes,
            origins: &[],
            moving: None,
            capacity: self.limits.full(),
            loaded_full: &|c| loaded.contains(&c),
            loaded_bodies: &BTreeSet::new(),
        });
        let mut full = Vec::new();
        let mut seen = BTreeSet::new();
        // Keep one near allocation per placement/view before filling with tool demand.
        let nearest = plan.full.len().min(eyes.len());
        for &c in plan.full[..nearest]
            .iter()
            .chain(&self.request.priority)
            .chain(&plan.full[nearest..])
        {
            if p.contains(c) && seen.insert(c) {
                full.push(c);
            }
            if full.len() == self.limits.full() {
                break;
            }
        }
        let capacity = self.limits.pages();
        // Reserve a root per eye if all worst-case disjoint chains would
        // exceed a replaceable window. Sparse or overlapping chains can
        // still reach full detail in that same window.
        let reserve = if nearest * 17 > capacity {
            nearest.saturating_sub(1)
        } else {
            0
        };
        let mut desired = p.area.pages(
            &p.coverage,
            PageInput {
                cameras: eyes,
                far: self.request.far,
                full: &full,
                initial: false,
                capacity: capacity - reserve,
                failed: &BTreeSet::new(),
                bad_full: &BTreeSet::new(),
            },
        );
        if reserve > 0 {
            for c in full.iter().take(nearest) {
                let root = (key(*c, 4), false);
                if !desired.contains(&root) {
                    desired.push(root);
                }
            }
        }
        debug_assert!(desired.len() <= capacity);
        desired
    }
}

struct Packet {
    version: Arc<()>,
    desired: Vec<TerrainDemand>,
    updates: Option<Vec<PreparedTerrainPage>>,
    unchanged: bool,
    more: bool,
}

impl Packet {
    fn confirmed(&self, actual: Vec<TerrainDemand>) -> Result<Arc<Displayed>, RenderError> {
        let pages = BTreeSet::from_iter(actual.iter().copied());
        if actual.len() != self.desired.len() || pages != self.desired.iter().copied().collect() {
            return Err(invalid("terrain snapshot submission was not installed"));
        }
        Ok(Arc::new(Displayed {
            version: self.version.clone(),
            pages,
        }))
    }
}

impl Builder {
    fn build(&mut self, input: &Input) -> Result<Packet, String> {
        input.check()?;
        let new_revision = self
            .tree
            .as_ref()
            .is_none_or(|t| t.revision != input.request.revision);
        let previous = if new_revision {
            self.tree.replace(Tree {
                revision: input.request.revision,
                hierarchy: FarHierarchy::begin_snapshot(&input.data.coverage, &input.means)
                    .map_err(|e| e.to_string())?,
            })
        } else {
            None
        };
        let version = self.tree.as_ref().unwrap().hierarchy.revision().clone();
        let displayed = input.displayed.as_deref();
        let loaded = displayed
            .into_iter()
            .flat_map(|d| &d.pages)
            .filter_map(|&(k, v)| v.then_some(base(k)))
            .collect();
        let mut desired = input.desired(&loaded);
        // An identical proposal may still need uploading after a failed
        // submission. Only a matching acknowledgement permits skipping it.
        if displayed.is_some_and(|d| {
            Arc::ptr_eq(&d.version, &version)
                && d.pages.len() == desired.len()
                && d.pages == desired.iter().copied().collect()
        }) {
            return Ok(Packet {
                version,
                desired,
                updates: None,
                unchanged: true,
                more: false,
            });
        }
        let all = desired.len();
        // Start with the full-detail chains. Extend far coverage two cold roots
        // at a time. Never publish an orphan or a partially prepared root.
        let mut roots: BTreeSet<Key> = desired
            .iter()
            .filter_map(|&(k, f)| f.then_some(key(base(k), 4)))
            .collect();
        // Replacing a snapshot must not briefly drop visible distant roots.
        // Preserve the intersection even for affected roots. Their complete
        // recomputation joins the same atomic packet as the near pages.
        if input.replacing_legacy {
            roots.extend(
                desired
                    .iter()
                    .filter_map(|&(k, _)| (k.level == 4).then_some(k)),
            );
        } else if let Some(shown) = displayed {
            roots.extend(desired.iter().filter_map(|&(k, full)| {
                (k.level == 4 && shown.pages.contains(&(k, full))).then_some(k)
            }));
        }
        let mut extra = if roots.is_empty() { 2 } else { 0 };
        for &(k, _) in &desired {
            if k.level != 4 || roots.contains(&k) {
                continue;
            }
            if self
                .tiles
                .get(&k)
                .is_some_and(|t| Arc::ptr_eq(t.revision(), &version))
            {
                roots.insert(k);
            } else if extra > 0 {
                roots.insert(k);
                extra -= 1;
            }
        }
        if !new_revision && extra == 0 && !roots.is_empty() {
            roots.extend(
                desired
                    .iter()
                    .filter_map(|&(k, _)| (k.level == 4 && !roots.contains(&k)).then_some(k))
                    .take(2)
                    .collect::<Vec<_>>(),
            );
        }
        desired.retain(|&(k, _)| roots.contains(&key(base(k), 4)));
        let more = desired.len() != all;
        let wanted: BTreeSet<_> = desired.iter().map(|&(k, _)| k).collect();
        self.tiles.retain(|k, _| wanted.contains(k) || k.level == 0);
        if let Some(old) = previous {
            let next = &mut self.tree.as_mut().unwrap().hierarchy;
            for (k, page) in &mut self.tiles {
                if k.level == 0 || !Arc::ptr_eq(old.hierarchy.revision(), page.revision()) {
                    continue;
                }
                input.check()?;
                if let Some(reused) = next
                    .try_reuse_parent(&old.hierarchy, page, |c| input.data.pinned_source(c))
                    .map_err(|e| e.to_string())?
                {
                    *page = Arc::new(reused);
                }
            }
        }
        self.recent.retain(|k| !wanted.contains(k));
        for k in self.tiles.keys().copied() {
            if k.level == 0 && !wanted.contains(&k) && !self.recent.contains(&k) {
                self.recent.push_back(k);
            }
        }
        let mut updates = Vec::with_capacity(desired.len());
        let mut remaining = input.limits.budget().scratch_bytes;
        for &(k, full) in &desired {
            let tile = self.walk(k, input, &wanted)?;
            let h = &self.tree.as_ref().unwrap().hierarchy;
            let page = if full {
                let c = base(k);
                let mut halo = BTreeMap::new();
                for n in std::iter::once(c).chain(input.data.area.neighbors(c)) {
                    input.check()?;
                    halo.insert(n, input.data.read(n)?);
                }
                prepare_snapshot_terrain_page(h, &tile, &input.format, |n| {
                    halo.get(&n).map(Arc::as_ref)
                })?
            } else {
                prepare_terrain_page(h, &tile, &input.format)?
            };
            remaining = remaining
                .checked_sub(page.memory_bytes())
                .ok_or("terrain window exceeds worker budget")?;
            updates.push(page.for_snapshot());
        }
        Ok(Packet {
            version,
            desired,
            updates: Some(updates),
            unchanged: false,
            more,
        })
    }

    fn walk(
        &mut self,
        k: Key,
        input: &Input,
        wanted: &BTreeSet<Key>,
    ) -> Result<Arc<FarTile>, String> {
        input.check()?;
        let version = self.tree.as_ref().unwrap().hierarchy.revision();
        if let Some(tile) = self.tiles.get(&k)
            && Arc::ptr_eq(tile.revision(), version)
        {
            return Ok(tile.clone());
        }
        let data = &input.data;
        let tile = if k.level == 0 {
            let h = &mut self.tree.as_mut().unwrap().hierarchy;
            h.source_leaf(
                base(k),
                self.tiles.get(&k).map(Arc::as_ref),
                |c| data.source(c).map_err(TerrainError::InvalidChunkFile),
                |c| data.read(c).map_err(TerrainError::InvalidChunkFile),
            )
            .map_err(|e| e.to_string())?
        } else {
            let mut tiles: [Option<Arc<FarTile>>; 4] = Default::default();
            for (i, child) in children(k).into_iter().enumerate() {
                if occupied(&data.coverage, child) {
                    tiles[i] = Some(self.walk(child, input, wanted)?);
                }
            }
            self.tree
                .as_ref()
                .unwrap()
                .hierarchy
                .parent(
                    FarTileKey {
                        level: k.level,
                        x: k.coord[0],
                        z: k.coord[1],
                    },
                    tiles.each_ref().map(Option::as_deref),
                )
                .map_err(|e| e.to_string())?
        };
        let tile = Arc::new(tile);
        if wanted.contains(&k) || k.level == 0 {
            self.tiles.insert(k, tile.clone());
            if !wanted.contains(&k) {
                self.recent.retain(|&old| old != k);
                self.recent.push_back(k);
            }
            let limit = input.limits.budget().scratch_bytes / (4 * 96 * 1024);
            while self.recent.len() > limit {
                self.tiles.remove(&self.recent.pop_front().unwrap());
            }
        }
        Ok(tile)
    }
}

struct Work {
    key: TerrainKey,
    input: Input,
    builder: Builder,
}

struct Complete {
    key: TerrainKey,
    guard: Guard,
    format: Arc<TerrainChunkFormat>,
    builder: Builder,
    result: Result<Packet, String>,
}

struct Worker {
    input: Option<flume::Sender<Work>>,
    output: flume::Receiver<Complete>,
    handle: Option<JoinHandle<()>>,
    running: Option<TerrainKey>,
}

impl Worker {
    fn spawn() -> Result<Self, String> {
        let (send, recv) = flume::bounded::<Work>(1);
        let (done, take) = flume::bounded(1);
        let handle = std::thread::Builder::new()
            .name("rve-terrain-view".into())
            .spawn(move || {
                while let Ok(mut work) = recv.recv() {
                    let result = work.builder.build(&work.input);
                    if done
                        .try_send(Complete {
                            key: work.key,
                            guard: work.input.guard,
                            format: work.input.format,
                            builder: work.builder,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| format!("terrain view worker: {e}"))?;
        Ok(Self {
            input: Some(send),
            output: take,
            handle: Some(handle),
            running: None,
        })
    }
    fn send(&mut self, work: Work) -> Result<(), String> {
        let key = work.key;
        self.input
            .as_ref()
            .unwrap()
            .try_send(work)
            .map_err(|_| "terrain view worker stopped")?;
        self.running = Some(key);
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.input.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Resource {
    id: TerrainId,
    header: TerrainDesc,
    limits: Limits,
    format: Arc<TerrainChunkFormat>,
    means: Vec<[f32; 3]>,
}
#[derive(Default)]
struct State {
    displayed: Option<Arc<Displayed>>,
    resource: Option<Resource>,
    // A candidate owns its allocation until visible takes ownership.
    candidate: bool,
    recreate: bool,
    guard: Guard,
    builder: Builder,
    request: Option<Request>,
    pending: bool,
    result: Option<Result<Packet, String>>,
    retries: usize,
}

impl State {
    fn cancel(&mut self) {
        self.guard.invalidate();
        self.request = None;
        self.result = None;
        self.pending = false;
        self.retries = 0;
    }
    fn release(&mut self, publisher: &mut RendererTerrainPublisher<'_>) -> Result<(), RenderError> {
        self.cancel();
        if let Some(resource) = self.resource.take()
            && self.candidate
        {
            publisher.destroy(resource.id)?;
        }
        self.candidate = false;
        self.builder = Builder::default();
        Ok(())
    }
    fn ensure_resource(
        &mut self,
        publisher: &mut RendererTerrainPublisher<'_>,
        entry: &EditorTerrain,
        limits: Limits,
        log: &mut ConsoleLog,
    ) -> Result<bool, RenderError> {
        if let Some(r) = &self.resource
            && !self.recreate
            && r.limits == limits
            && (self
                .request
                .as_ref()
                .is_some_and(|req| req.revision == entry.revision())
                || r.header == header(entry.desc()))
        {
            return Ok(true);
        }
        self.release(publisher)?;
        self.recreate = false;
        let mut means = Vec::new();
        let Some(id) = publisher.allocate(
            entry,
            limits.capacity(),
            log,
            Some((limits.budget(), &mut means)),
        )?
        else {
            self.pending = true;
            return Ok(false);
        };
        let format = match publisher.renderer.terrain_chunk_format(id) {
            Ok(format) => format,
            Err(error) => {
                publisher.destroy(id)?;
                return Err(error);
            }
        };
        self.resource = Some(Resource {
            id,
            header: header(entry.desc()),
            limits,
            format,
            means,
        });
        self.candidate = true;
        Ok(true)
    }

    fn publish(
        &mut self,
        publisher: &mut RendererTerrainPublisher<'_>,
        resources: &mut TerrainResources<TerrainId>,
        key: TerrainKey,
        entry: &mut EditorTerrain,
    ) -> Result<(), RenderError> {
        let Some(result) = self.result.take() else {
            return Ok(());
        };
        if !self.guard.current()
            || self
                .request
                .as_ref()
                .is_none_or(|r| r.revision != entry.revision())
        {
            self.cancel();
            return Ok(());
        }
        let mut packet = result.map_err(invalid)?;
        let resource = self.resource.as_ref().unwrap();
        let id = resource.id;
        if packet.unchanged {
            debug_assert!(!self.candidate && self.displayed.is_some());
            self.pending = false;
            self.retries = 0;
            return Ok(());
        }
        let outcome = if let Some(updates) = packet.updates.take() {
            publisher.renderer.publish_terrain_snapshot(
                id,
                &packet.version,
                &self.guard,
                &packet.desired,
                updates,
            )?
        } else {
            publisher.renderer.resume_terrain_window(id)?
        };
        match outcome {
            Published::Busy(updates) => packet.updates = Some(updates),
            Published::Pending => {}
            Published::Installed(actual) => {
                if !self.guard.current() {
                    self.cancel();
                    return Ok(());
                }
                let displayed = packet.confirmed(actual)?;
                let gpu = GpuTerrain {
                    id,
                    placements: PlacementBudget::Hierarchy(resource.limits.placements),
                    revision: entry.revision(),
                    target_revision: entry.revision(),
                    capacity: resource.limits.capacity(),
                    chunks: packet
                        .desired
                        .iter()
                        .filter_map(|&(k, f)| f.then_some(base(k)))
                        .collect(),
                    last_publication: None,
                    pending: BTreeSet::new(),
                };
                let previous = resources.insert(key, gpu);
                self.displayed = Some(displayed);
                self.candidate = false;
                if let Some(old) = previous
                    && old.id != id
                {
                    retire_terrain(publisher, resources, key, old.id, old.capacity)?;
                }
                entry.sync_render(None, |_| {
                    Ok::<_, RenderError>(TerrainPublication::Published {
                        resource: (),
                        complete: true,
                    })
                })?;
                self.pending = packet.more;
                self.retries = 0;
                return Ok(());
            }
        }
        self.defer(packet)
    }
    fn defer(&mut self, packet: Packet) -> Result<(), RenderError> {
        // Transient fence pressure is retried by the next frame, without
        // waiting here. A persistently failing submission needs explicit Retry.
        self.retries += 1;
        if self.retries > 120 {
            return Err(invalid(
                "terrain upload did not advance in 120 frames; Retry when GPU memory is available",
            ));
        }
        self.result = Some(Ok(packet));
        self.pending = true;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Streams {
    states: HashMap<TerrainKey, State>,
    worker: Option<Worker>,
    last: Option<u64>,
    pub(super) capture_error: Option<String>,
}
impl Drop for Streams {
    fn drop(&mut self) {
        for state in self.states.values_mut() {
            state.cancel();
        }
    }
}

impl Streams {
    pub(super) fn pending(&self) -> bool {
        self.states.values().any(|s| s.pending)
            || self.worker.as_ref().is_some_and(|w| w.running.is_some())
    }
    pub(super) fn progress(&self, key: TerrainKey) -> Option<(usize, usize, bool)> {
        let state = self.states.get(&key)?;
        state.pending.then_some((0, 1, state.resource.is_none()))
    }
    pub(super) fn clear(&mut self, renderer: &mut Renderer) -> Result<(), RenderError> {
        for (_, mut state) in self.states.drain() {
            state.cancel();
            if state.candidate
                && let Some(r) = state.resource
            {
                renderer.destroy_terrain(r.id)?;
            }
        }
        self.worker.take();
        Ok(())
    }
    pub(super) fn invalidate_candidates(&mut self, mut changed: impl FnMut(TerrainId) -> bool) {
        for state in self.states.values_mut() {
            if state.candidate && state.resource.as_ref().is_some_and(|r| changed(r.id)) {
                state.cancel();
                state.recreate = true;
                state.pending = true;
            }
        }
    }
    pub(super) fn invalidate(&mut self, key: TerrainKey) -> bool {
        if let Some(state) = self.states.get_mut(&key) {
            state.cancel();
            state.recreate = true;
            state.pending = true;
            return true;
        }
        false
    }
    fn poll(&mut self) {
        let Some(worker) = &mut self.worker else {
            return;
        };
        match worker.output.try_recv() {
            Ok(done) => {
                worker.running = None;
                if let Some(state) = self.states.get_mut(&done.key)
                    && state
                        .resource
                        .as_ref()
                        .is_some_and(|r| Arc::ptr_eq(&r.format, &done.format))
                {
                    // A superseded worker may return its CPU cache, never its
                    // packet. Each reused L0 must still prove its own halo.
                    state.builder = done.builder;
                    if done.guard.current() {
                        state.result = Some(done.result);
                    }
                }
            }
            Err(flume::TryRecvError::Empty) => {}
            Err(flume::TryRecvError::Disconnected) => {
                if let Some(key) = worker.running
                    && let Some(state) = self.states.get_mut(&key)
                {
                    state.result = Some(Err("terrain view worker stopped".into()));
                }
                self.worker.take();
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        publisher: &mut RendererTerrainPublisher<'_>,
        resources: &mut TerrainResources<TerrainId>,
        scene: &mut EditorScene,
        routes: &Routes,
        mut views: TerrainViews<'_>,
        log: &mut ConsoleLog,
    ) -> Result<(), RenderError> {
        self.poll();
        self.capture_error = None;
        if views.cameras.len() > 2
            && let Err(error) = routes.check_capture(scene)
        {
            self.capture_error = Some(error);
            views.cameras = &views.cameras[..2];
        }
        let registry = scene.terrains().registry_id;
        let paths = &routes.streaming;
        let stale: Vec<_> = self
            .states
            .keys()
            .filter(|(id, slot)| *id != registry || !paths.contains_key(slot))
            .copied()
            .collect();
        for key in stale {
            self.states.remove(&key).unwrap().release(publisher)?;
        }
        // A single queue across all paths, with round-robin admission.
        let mut entries = scene
            .terrains_mut()
            .iter_mut()
            .filter(|e| paths.contains_key(&e.slot()))
            .collect::<Vec<_>>();
        entries.sort_by_key(|e| (self.last.is_some_and(|s| e.slot() <= s), e.slot()));
        for entry in entries {
            let key = (registry, entry.slot());
            cancel_terrain_upload(publisher, resources, key)?;
            let state = self.states.entry(key).or_default();
            if entry.render_error().is_some() {
                state.cancel();
                continue;
            }
            let result = (|| {
                let limits =
                    Limits::for_path(paths.len(), paths[&entry.slot()], entry.desc().chunks.len())
                        .map_err(|error|invalid(format!("RVTF v2 cannot fit both editor views. Reduce terrain placements or paths: {error}")))?;
                if !state.guard.current() {
                    state.cancel();
                }
                if !state.ensure_resource(publisher, entry, limits, log)? {
                    return Ok(());
                }
                state.publish(publisher, resources, key, entry)?;
                if state.result.is_some()
                    || self.worker.as_ref().and_then(|w| w.running) == Some(key)
                {
                    return Ok(());
                }
                let request = Request::new(entry, &views);
                if !state.pending && state.request.as_ref() == Some(&request) {
                    return Ok(());
                }
                state.pending = true;
                if self.worker.as_ref().is_some_and(|w| w.running.is_some()) {
                    return Ok(());
                }
                if self.worker.is_none() {
                    self.worker = Some(Worker::spawn().map_err(invalid)?);
                }
                let r = state.resource.as_ref().unwrap();
                state.guard = entry.begin_upload();
                state.request = Some(request.clone());
                let input = Input {
                    replacing_legacy: resources
                        .get(&key)
                        .is_some_and(|g| !g.placements.streamed()),
                    displayed: state.displayed.clone(),
                    data: entry.pages().unwrap().clone(),
                    means: r.means.clone(),
                    format: r.format.clone(),
                    guard: state.guard.clone(),
                    limits,
                    request,
                };
                self.last = Some(entry.slot());
                self.worker
                    .as_mut()
                    .unwrap()
                    .send(Work {
                        key,
                        input,
                        builder: std::mem::take(&mut state.builder),
                    })
                    .map_err(invalid)?;
                Ok::<_, RenderError>(())
            })();
            if let Err(error) = result {
                if error.is_device_lost() {
                    return Err(error);
                }
                state.cancel();
                if state.candidate {
                    state.release(publisher)?;
                }
                log.error(format!("{}: {error}", entry.path()));
                let _ = entry.sync_render::<(), _>(None, |_| Err(error));
            }
        }
        if views.cameras.len() > 2 && !self.pending() && resources.uploads.is_empty() {
            let result = routes.check_capture(scene).and_then(|()| {
                let targets = routes
                    .placements
                    .iter()
                    .map(|(&slot, &placements)| {
                        let gpu = resources
                            .get(&(registry, slot))
                            .ok_or_else(|| "capture_view: terrain is not ready".to_owned())?;
                        Ok((gpu.id, placements))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                publisher
                    .renderer
                    .reserve_editor_terrain_views(&targets, views.cameras.len())
                    .map_err(|e| format!("capture_view: {e}"))
            });
            self.capture_error = result.err();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain_brush::{Tool, tests::brush};
    use crate::terrain_edit::streaming_tests::{Files, SCENE, grid};

    fn input(scene: &mut EditorScene, eyes: &[[f64; 2]]) -> Input {
        let entry = scene.terrains_mut().iter_mut().next().unwrap();
        let data = entry.pages().unwrap().clone();
        let layers = data
            .desc()
            .layers
            .iter()
            .map(|_| TerrainLayerImages {
                albedo: TerrainImage {
                    size: [1; 2],
                    rgba: &[180, 120, 40, 255],
                },
                normal: None,
                height: None,
            })
            .collect::<Vec<_>>();
        let maps = terrain_layer_maps(&layers).unwrap();
        let limits = Limits::for_path(1, 1, data.desc().chunks.len()).unwrap();
        let mut descs = Vec::new();
        let render =
            terrain_render_desc(data.desc(), &maps, limits.capacity(), &mut descs).unwrap();
        let format = Arc::new(TerrainChunkFormat::for_hierarchy(&render));
        Input {
            replacing_legacy: false,
            displayed: None,
            data,
            means: engine_scene_render::terrain_material_means(&maps).unwrap(),
            format,
            guard: entry.begin_upload(),
            limits,
            request: Request {
                revision: entry.revision(),
                cameras: eyes.to_vec(),
                far: 512.,
                priority: Vec::new(),
            },
        }
    }

    #[test]
    fn terrain_view_retry_restarts_after_stalled_publication_without_forgetting_the_visible_cut() {
        let mut state = State::default();
        let root = (key(ChunkCoord::new(0, 0), 4), false);
        let mut packet = Packet {
            version: Arc::new(()),
            desired: vec![root],
            updates: None,
            unchanged: false,
            more: false,
        };
        state.displayed = Some(packet.confirmed(vec![root]).unwrap());
        packet.version = Arc::new(());
        for _ in 0..120 {
            state.defer(packet).unwrap();
            assert!(state.pending);
            packet = state.result.take().unwrap().unwrap();
        }
        assert!(
            state
                .defer(packet)
                .unwrap_err()
                .to_string()
                .contains("Retry")
        );
        state.cancel();
        assert!(!state.pending && state.result.is_none() && !state.guard.current());
        assert_eq!(state.retries, 0);
        assert!(state.displayed.unwrap().pages.contains(&root));
    }

    #[test]
    fn terrain_view_skips_packing_only_after_a_confirmed_matching_publication() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut builder = Builder::default();
        let mut i = input(&mut scene, &[[8., 8.]]);
        let initial = builder.build(&i).unwrap();
        assert!(!initial.more && !initial.unchanged);
        // An identical retry following a failed submission must still pack.
        assert!(builder.build(&i).unwrap().updates.is_some());
        assert!(initial.confirmed(Vec::new()).is_err());
        i.displayed = Some(initial.confirmed(initial.desired.clone()).unwrap());
        i.request.cameras[0] = [24., 24.];
        assert!(builder.build(&i).unwrap().unchanged);
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[8., 8.]])
            .unwrap();
        i = input(&mut scene, &[[24., 24.]]);
        assert!(!builder.build(&i).unwrap().unchanged);
    }

    fn confirmed_roots(packet: &Packet) -> BTreeSet<Key> {
        packet
            .desired
            .iter()
            .filter_map(|&(k, _)| (k.level == 4).then_some(k))
            .collect()
    }
    #[test]
    fn terrain_view_recreated_material_keeps_the_last_visible_roots() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[[8., 8.]]);
        i.request.far = 80. * 256.;
        let mut builder = Builder::default();
        let first = builder.build(&i).unwrap();
        i.displayed = Some(first.confirmed(first.desired.clone()).unwrap());
        let shown = builder.build(&i).unwrap();
        let displayed = Some(shown.confirmed(shown.desired.clone()).unwrap());
        assert!(confirmed_roots(&shown).len() > confirmed_roots(&first).len());
        // A new material has its own format and starts with empty CPU tiles.
        let mut replacement = input(&mut scene, &[[8., 8.]]);
        replacement.displayed = displayed;
        replacement.request.far = i.request.far;
        replacement.means[0][0] = 0.5;
        let rebuilt = Builder::default().build(&replacement).unwrap();
        assert!(!Arc::ptr_eq(&shown.version, &rebuilt.version));
        assert!(confirmed_roots(&shown).is_subset(&confirmed_roots(&rebuilt)));
    }

    #[test]
    fn terrain_view_cancelled_packet_cannot_replace_the_last_visible_roots() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[[8., 8.]]);
        i.request.far = 80. * 256.;
        let mut state = State::default();
        let first = state.builder.build(&i).unwrap();
        i.displayed = Some(first.confirmed(first.desired.clone()).unwrap());
        let shown = state.builder.build(&i).unwrap();
        state.displayed = Some(shown.confirmed(shown.desired.clone()).unwrap());
        i.displayed = state.displayed.clone();
        assert!(confirmed_roots(&shown).len() > confirmed_roots(&first).len());
        // The CPU finishes a disjoint cut. Undo invalidates its token before
        // acknowledgement. The next revision still owes the displayed roots.
        i.request.cameras = vec![[68. * 256. + 8., 68. * 256. + 8.]];
        i.request.far = 256.;
        let late = state.builder.build(&i).unwrap();
        assert!(confirmed_roots(&late).is_disjoint(&confirmed_roots(&shown)));
        state.guard = i.guard.clone();
        state.cancel();
        assert!(!i.guard.current());
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[8., 8.]])
            .unwrap();
        assert!(scene.undo());
        let mut next = input(&mut scene, &[[8., 8.]]);
        next.displayed = state.displayed.clone();
        next.request.far = 80. * 256.;
        let updated = state.builder.build(&next).unwrap();
        assert!(confirmed_roots(&shown).is_subset(&confirmed_roots(&updated)));
    }

    #[test]
    fn terrain_view_local_edit_preserves_visible_distant_roots_after_leaf_eviction() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[[8., 8.]]);
        i.request.far = 80. * 256. * i.data.desc().cell_size;
        let mut builder = Builder::default();
        // Include an already visible second batch, beyond the near chain.
        let first = builder.build(&i).unwrap();
        assert!(first.more);
        i.displayed = Some(first.confirmed(first.desired.clone()).unwrap());
        let shown = builder.build(&i).unwrap();
        i.displayed = Some(shown.confirmed(shown.desired.clone()).unwrap());
        let distant = shown
            .desired
            .iter()
            .filter_map(|&(k, _)| {
                (k.level == 4
                    && !shown
                        .desired
                        .iter()
                        .any(|&(child, _)| child.level == 0 && key(base(child), 4) == k))
                .then_some(k)
            })
            .collect::<BTreeSet<_>>();
        assert!(!distant.is_empty());
        builder
            .tiles
            .retain(|k, _| k.level != 0 || !distant.contains(&key(base(*k), 4)));
        builder.recent.clear();
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[8., 8.]])
            .unwrap();
        let mut next = input(&mut scene, &[[8., 8.]]);
        next.displayed = i.displayed.clone();
        next.request.far = i.request.far;
        let updated = builder.build(&next).unwrap();
        assert!(!Arc::ptr_eq(&updated.version, &shown.version));
        for k in distant {
            assert!(
                updated.desired.contains(&(k, false)),
                "lost {k:?} on a local edit"
            );
            assert!(Arc::ptr_eq(builder.tiles[&k].revision(), &updated.version));
            assert!(
                !builder
                    .tiles
                    .keys()
                    .any(|leaf| leaf.level == 0 && key(base(*leaf), 4) == k),
                "unchanged distant parent should not require decoding evicted leaves"
            );
        }
    }

    #[test]
    fn terrain_view_distant_eyes_move_independently_and_never_scan_full_sources() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[[8., 8.]]);
        let span = i.data.desc().cell_size * 256. * 17.;
        i.request.cameras.push([3. * span + 8., -span + 8.]);
        i.request.priority.push(ChunkCoord::new(-17, 34));
        let mut builder = Builder::default();
        let a = builder.build(&i).unwrap();
        for c in [
            ChunkCoord::new(0, 0),
            ChunkCoord::new(51, -17),
            ChunkCoord::new(-17, 34),
        ] {
            for level in 0..=4 {
                assert!(a.desired.contains(&(key(c, level), level == 0)));
            }
        }
        assert_eq!(
            a.updates
                .unwrap()
                .iter()
                .map(PreparedTerrainPage::demand)
                .collect::<Vec<_>>(),
            a.desired
        );
        assert!(i.data.metrics().0 <= 4);
        i.request.cameras[0] = [-2. * span + 8., 8.];
        let b = builder.build(&i).unwrap();
        assert!(Arc::ptr_eq(&a.version, &b.version));
        assert!(b.desired.contains(&(key(ChunkCoord::new(-34, 0), 0), true)));
        assert!(
            b.desired
                .contains(&(key(ChunkCoord::new(51, -17), 0), true))
        );
        assert!(!b.desired.contains(&(key(ChunkCoord::new(0, 0), 0), true)));
        assert!(i.data.metrics().0 <= 5);
        assert!(b.desired.len() <= i.limits.pages());
        assert!(builder.tiles.len() <= b.desired.len() + 5);
    }

    #[test]
    fn terrain_view_rebuilds_signed_corner_and_all_ancestors_after_undo() {
        let files = Files::new(grid(9, 1));
        let mut scene = files.open();
        let i = input(&mut scene, &[[0., 0.]]);
        let mut builder = Builder::default();
        let a = builder.build(&i).unwrap();
        let ranges = |b: &Builder| {
            (-1..=0)
                .flat_map(|x| {
                    (-1..=0).flat_map(move |z| (0..=4).map(move |l| key(ChunkCoord::new(x, z), l)))
                })
                .map(|k| b.tiles[&k].height_range_q())
                .collect::<Vec<_>>()
        };
        let original = ranges(&builder);
        drop(scene.terrains().clone());
        assert!(i.guard.current());
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
            .unwrap();
        assert!(!i.guard.current());
        assert!(builder.build(&i).is_err());
        let edited = input(&mut scene, &[[0., 0.]]);
        let b = builder.build(&edited).unwrap();
        assert!(!Arc::ptr_eq(&a.version, &b.version));
        assert!(
            ranges(&builder)
                .iter()
                .zip(&original)
                .all(|(after, before)| after[1] > before[1])
        );
        assert!(scene.undo());
        assert!(!edited.guard.current());
        let undone = input(&mut scene, &[[0., 0.]]);
        let c = builder.build(&undone).unwrap();
        assert!(!Arc::ptr_eq(&b.version, &c.version));
        assert_eq!(ranges(&builder), original);
        drop(scene);
        assert!(!undone.guard.current());
    }

    #[test]
    fn terrain_view_compatibility_is_only_for_static_normal_view_pressure_on_legacy_worlds() {
        for n in [81, 1024, 1025, 4096] {
            let paths = Routes::select(&BTreeMap::from([(0, (9, n))]));
            assert_eq!(paths.is_empty(), n <= LEGACY_GPU_SLOTS);
            assert!(Limits::for_path(1, 9, n).is_err());
            assert_eq!(
                Routes::select(&BTreeMap::from([(0, (6, n))])),
                BTreeMap::from([(0, 6)])
            );
        }
        let mut mixed: BTreeMap<_, _> = (0..40).map(|slot| (slot, (1, 81))).collect();
        mixed.insert(99, (1, 4096));
        let selected = Routes::select(&mixed);
        assert!(selected.contains_key(&99) && selected.len() < mixed.len() && selected.len() > 1);
        for (&slot, &instances) in &selected {
            let n = mixed[&slot].1;
            assert!(Limits::for_path(selected.len(), instances, n).is_ok());
            assert!(Limits::for_path(selected.len() + 1, instances, n).is_err());
        }
    }

    #[test]
    fn terrain_view_replacing_legacy_restores_the_complete_planned_area_in_one_cut() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[[8., 8.]]);
        i.request.far = 80. * 256.;
        i.replacing_legacy = true;
        let expected = i.desired(&BTreeSet::new());
        let packet = Builder::default().build(&i).unwrap();
        assert!(!packet.more);
        assert_eq!(packet.desired, expected);
        assert!(confirmed_roots(&packet).len() > 1);
    }

    #[test]
    fn terrain_view_capture_refuses_only_the_third_view_of_six_instances() {
        let files = Files::new(grid(9, 17));
        let mut text = SCENE.to_owned();
        for i in 0..5 {
            text.push_str(&format!("[[objects]]\nid='copy{i}'\nstatic=true\n[objects.terrain]\nterrain='/land.rveterrain'\n"));
        }
        let scene = files.open_as(&text);
        assert_eq!(Routes::new(&scene).streaming, BTreeMap::from([(0, 6)]));
        assert_eq!(Limits::for_path(1, 6, 81).unwrap().views, 2);
        assert!(
            check_capture(&scene)
                .unwrap_err()
                .contains("third terrain view")
        );
        assert_eq!(Limits::for_path(1, 6, 81).unwrap().views, 2);
        let scene = files.open();
        check_capture(&scene).unwrap();
        assert!(Limits::for_path(128, 1, 4096).is_err());
        assert_eq!(
            scene
                .terrain_for_object("earth")
                .unwrap()
                .pages()
                .unwrap()
                .metrics()
                .0,
            0
        );
    }
    #[test]
    fn terrain_view_two_sets_of_eight_placements_keep_all_roots_within_replaceable_slots() {
        let files = Files::new(grid(9, 17));
        let mut scene = files.open();
        let mut i = input(&mut scene, &[]);
        let mut desc = i.data.desc().clone();
        // Occupied siblings on every level make a disjoint chain cost 17.
        desc.chunks.clear();
        let step = 256. * desc.cell_size;
        for x in -8..8 {
            let c = x * 16;
            i.request.cameras.push([f64::from(c) * step + 1., 1.]);
            desc.chunks.push(ChunkCoord::new(c, 0));
            for d in [1, 2, 4, 8] {
                for (u, v) in [(d, 0), (d, d), (0, d)] {
                    desc.chunks.push(ChunkCoord::new(c + u, v));
                }
            }
        }
        desc.chunks.sort_unstable();
        i.data = Arc::new(i.data.with_desc(desc).unwrap());
        i.limits = Limits::for_path(1, 8, i.data.desc().chunks.len()).unwrap();
        let desired = i.desired(&BTreeSet::new());
        for x in -8..8 {
            assert!(desired.contains(&(key(ChunkCoord::new(x * 16, 0), 4), false)));
        }
        assert!(desired.iter().any(|(_, f)| *f));
        assert!(desired.len() <= i.limits.pages());
        assert_eq!(i.data.metrics().0, 0);
        assert!(
            Limits {
                views: 3,
                ..i.limits
            }
            .check(i.data.desc().chunks.len())
            .is_err()
        );
    }

    #[test]
    #[ignore = "explicit large-world editor movement, CPU hierarchy and physical loose I/O"]
    fn terrain_editor_move_16384() {
        use crate::terrain_edit::{pages::version_io, streaming_tests::peak_rss};
        for stride in [1, 17] {
            let files = Files::new(grid(128, stride));
            let start = Instant::now();
            let mut scene = files.open();
            let mut i = input(&mut scene, &[]);
            let opened = start.elapsed();
            assert_eq!(i.data.metrics().0, 0);
            let mut builder = Builder::default();
            let mut peak = [0; 3];
            let origin_io = version_io();
            let step = i.data.desc().cell_size * 256. * f64::from(stride);
            for (n, x) in [-52, -50, 44, -52].into_iter().enumerate() {
                let start = Instant::now();
                i.request.cameras = vec![
                    [f64::from(x) * step + 10., 6. * step + 10.],
                    [24. * step + 10., -50. * step + 10.],
                ];
                for batch in 0..=i.limits.pages() {
                    let packet = builder.build(&i).unwrap();
                    i.displayed = Some(packet.confirmed(packet.desired.clone()).unwrap());
                    let current = [
                        packet.desired.len(),
                        packet.desired.iter().filter(|(_, f)| *f).count(),
                        builder.tiles.len(),
                    ];
                    for (v, used) in peak.iter_mut().zip(current) {
                        *v = (*v).max(used);
                    }
                    assert!(current[0] <= i.limits.pages() && current[1] <= i.limits.full());
                    assert!(
                        packet
                            .desired
                            .contains(&(key(ChunkCoord::new(x * stride, 6 * stride), 0), true))
                    );
                    assert!(
                        packet
                            .desired
                            .contains(&(key(ChunkCoord::new(24 * stride, -50 * stride), 0), true))
                    );
                    if !packet.more {
                        break;
                    }
                    assert!(batch < i.limits.pages());
                }
                let (r, w) = version_io();
                eprintln!(
                    "editor 16384 stride={stride} opened={opened:?} move={n} time={:?} prepared_pages_full_retained_peak={peak:?} source_read_calls_bytes_cache_peak={:?} version_io=({}, {}) peak_rss={}",
                    start.elapsed(),
                    i.data.metrics(),
                    r - origin_io.0,
                    w - origin_io.1,
                    peak_rss()
                );
            }
            assert!(i.data.metrics().0 < 4096);
            assert!(i.data.metrics().2 <= crate::terrain_edit::pages::CACHE_PAGES as u64);
        }
    }
}
