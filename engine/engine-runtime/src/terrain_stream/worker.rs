use super::*;
use crate::pipeline::{GpuSceneTable, TerrainResourceKey};
use engine_core::profile::{ProfileGroup, ProfileRow, ProfileValue, RollingStat};
use engine_physics::{BodyChange, PhysicsSceneSync};
use engine_render::{PreparedTerrainChunk, PreparedTerrainPage, TerrainDemand, TerrainPublication};
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Default)]
struct Interest {
    /// Экземпляры каждого тирейна: положение для тел и камера в их координатах.
    terrains: HashMap<String, Instances>,

    far: f64,
}

#[derive(Default)]
struct Instances {
    origins: Vec<[f64; 3]>,
    cameras: Vec<[f64; 2]>,
}

#[derive(Default)]
struct Motion {
    moving: Option<Vec<(WorldBounds, Vec3, u32)>>,
    requests: Vec<(WorldBounds, u32)>,
    paths: HashMap<String, PhysicsState>,
}
#[derive(Default)]
struct PhysicsState {
    collisions: Vec<([f64; 3], u32)>,
    installed: BTreeSet<ChunkCoord>,
    cached: BTreeSet<ChunkCoord>,
    capacity: usize,
}
struct Bodies {
    key: TerrainResourceKey,
    add: Vec<TerrainChunkShape>,
    remove: Vec<ChunkCoord>,
    ranges: Option<Arc<BTreeMap<ChunkCoord, [f64; 2]>>>,
}

#[derive(Debug)]
struct Group {
    key: TerrainResourceKey,
    coords: Vec<ChunkCoord>,
    add: Vec<PreparedTerrainChunk>,
}

struct Pages {
    key: TerrainResourceKey,
    desired: Vec<TerrainDemand>,
    pages: Vec<PreparedTerrainPage>,
    pending: bool,
}
impl std::fmt::Debug for Pages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Terrain pages").field(&self.key).finish()
    }
}
#[derive(Debug, Default)]
enum Publication {
    #[default]
    Empty,
    Ready(Group),
    Pages(Pages),
    Installed(TerrainResourceKey, Vec<TerrainDemand>),
    Done(TerrainResourceKey, Vec<ChunkCoord>, bool),
}

#[derive(Debug, Default)]
pub(crate) struct Output {
    stopped: AtomicBool,
    group: Mutex<Publication>,
    profile: Mutex<Option<ProfileGroup>>,
    publication: Mutex<Vec<Duration>>,
}

impl Output {
    pub fn profile(&self) -> Option<ProfileGroup> {
        self.profile.try_lock().ok()?.clone()
    }

    pub fn publish(
        &self,
        renderer: &mut Renderer,
        resources: &HashMap<TerrainResourceKey, TerrainId>,
    ) -> Result<(), String> {
        if self.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.publish_pages(resources, |id, group| {
            if group.pending {
                renderer.resume_terrain_window(id)
            } else {
                renderer.publish_terrain_window(
                    id,
                    &group.desired,
                    std::mem::take(&mut group.pages),
                )
            }
            .map_err(|e| e.to_string())
        })? {
            return Ok(());
        }
        self.publish_with(resources, |id, group| {
            let adding = !group.add.is_empty();
            if adding
                && renderer
                    .terrain_free_chunk_slots(id)
                    .map_err(|e| e.to_string())?
                    < group.add.len()
            {
                return Ok(false);
            }
            if adding {
                renderer.set_prepared_terrain_chunks(id, std::mem::take(&mut group.add))
            } else {
                let coords = group.coords.iter().map(|c| [c.x, c.z]).collect::<Vec<_>>();
                renderer.remove_terrain_chunks(id, &coords, &[])
            }
            .map_err(|e| e.to_string())?;
            Ok(true)
        })
    }

    fn publish_pages<T: Copy>(
        &self,
        resources: &HashMap<TerrainResourceKey, T>,
        submit: impl FnOnce(T, &mut Pages) -> Result<TerrainPublication, String>,
    ) -> Result<bool, String> {
        let Ok(mut slot) = self.group.try_lock() else {
            return Ok(true);
        };
        let Publication::Pages(group) = &mut *slot else {
            return Ok(false);
        };
        let Some(&id) = resources.get(&group.key) else {
            return Ok(true);
        };
        let started = Instant::now();
        match submit(id, group)? {
            TerrainPublication::Busy(pages) => group.pages = pages,
            TerrainPublication::Pending => group.pending = true,
            TerrainPublication::Installed(actual) => {
                *slot = Publication::Installed(group.key.clone(), actual);
                if let Ok(mut times) = self.publication.try_lock() {
                    times.push(started.elapsed());
                }
            }
        }
        Ok(true)
    }

    fn publish_with<T: Copy>(
        &self,
        resources: &HashMap<TerrainResourceKey, T>,
        apply: impl FnOnce(T, &mut Group) -> Result<bool, String>,
    ) -> Result<(), String> {
        if self.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let Ok(mut slot) = self.group.try_lock() else {
            return Ok(());
        };
        let Publication::Ready(group) = &mut *slot else {
            return Ok(());
        };
        let Some(&id) = resources.get(&group.key) else {
            return Ok(());
        };
        let now = Instant::now();
        let adding = !group.add.is_empty();
        if !apply(id, group)? {
            return Ok(());
        }
        if let Ok(mut times) = self.publication.try_lock() {
            let elapsed = now.elapsed();
            times.push(elapsed);
        }
        *slot = Publication::Done(group.key.clone(), std::mem::take(&mut group.coords), adding);
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    interest: Mutex<Option<Interest>>,
    bodies: Mutex<Option<Bodies>>,
    #[cfg(test)]
    ready: std::sync::Condvar,
    motion: Mutex<Option<Motion>>,
    output: Arc<Output>,
}

pub(crate) struct Worker {
    shared: Arc<Shared>,
    thread: Option<thread::JoinHandle<()>>,
    owner: u64,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.output.stopped.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            if thread.join().is_err() {
                log::error!("[terrain] streaming thread panicked");
            }
        }
    }
}

impl Worker {
    pub fn sync(
        worker: &mut Option<Self>,
        scene: &GpuSceneTable,
        physics: Option<&mut PhysicsSceneSync>,
        changes: &mut Vec<BodyChange>,
        mut motion: Option<Vec<(WorldBounds, Vec3, u32)>>,
        mut requests: Vec<(WorldBounds, u32)>,
    ) -> Result<(), String> {
        let owner = scene.terrain_streams.keys().next().map(|k| k.owner);
        if worker.as_ref().map(|w| w.owner) != owner {
            *worker = None;
            if let Some(owner) = owner {
                let mut active = HashMap::new();
                for (key, seed) in &scene.terrain_streams {
                    if let Some(value) = seed.active.lock().unwrap().take() {
                        active.insert(key.clone(), value);
                    }
                }
                let shared = Arc::new(Shared::default());
                let state = shared.clone();
                let thread = thread::Builder::new()
                    .name("terrain streaming".into())
                    .spawn(move || run(state, active))
                    .map_err(|e| e.to_string())?;
                *worker = Some(Self {
                    shared,
                    thread: Some(thread),
                    owner,
                });
            }
        }
        let (Some(worker), Some(physics)) = (worker, physics) else {
            return Ok(());
        };
        // Preserve committed controller sweeps even if a newer camera frame overtakes us.
        let mut handoff = worker.shared.motion.lock().unwrap();
        if let Some(old) = handoff.take() {
            if motion.is_none() {
                motion = old.moving;
            }
            requests.extend(old.requests);
            requests.truncate(engine_physics::MAX_TERRAIN_BODIES);
        }
        if let Some(batch) = worker.shared.bodies.lock().unwrap().take()
            && scene.terrain_streams.contains_key(&batch.key)
        {
            match physics.replace_terrain_chunks(
                &batch.key.path,
                &batch.remove,
                batch.add,
                batch.ranges,
            ) {
                Ok(delta) => changes.extend(delta),
                Err(engine_physics::PhysicsSceneSyncError::Scene(
                    engine_physics::PhysicsSceneError::TerrainBodyLimit { .. },
                )) => {
                    log::warn!(
                        "[terrain] {}: physics capacity changed during publication",
                        batch.key.path
                    );
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let paths = scene
            .terrain_streams
            .keys()
            .map(|k| {
                let (capacity, installed) = physics.terrain_residency(&k.path);
                let cached = physics.streamed_shape_coords(&k.path).collect();
                let collisions = physics.terrain_instances(&k.path).collect();
                (
                    k.path.clone(),
                    PhysicsState {
                        capacity,
                        installed,
                        cached,
                        collisions,
                    },
                )
            })
            .collect();
        *handoff = Some(Motion {
            moving: motion,
            requests,
            paths,
        });
        drop(handoff);
        worker.thread.as_ref().unwrap().thread().unpark();
        Ok(())
    }

    /// `frame` — кадр мира до перевода в координаты вида.
    pub fn update(&self, frame: &engine_scene::world::SceneFrame) -> Arc<Output> {
        let mut interest = Interest {
            far: f64::from(frame.camera.far),
            ..Default::default()
        };
        for terrain in &frame.terrains {
            let instances = interest
                .terrains
                .entry(terrain.path.as_str().to_owned())
                .or_default();
            instances.origins.push(terrain.position.to_meters());
            instances.cameras.push(camera_in_terrain(
                frame.world_camera.position,
                terrain.position,
            ));
        }
        *self.shared.interest.lock().unwrap() = Some(interest);
        self.thread.as_ref().unwrap().thread().unpark();
        self.shared.output.clone()
    }
}

fn run(shared: Arc<Shared>, mut active: HashMap<TerrainResourceKey, Active>) {
    let waker = Waker::from(Arc::new(Notify(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut interest = Interest::default();
    let nowhere = Instances::default();
    let mut motion = Motion::default();
    let mut awaiting = false;
    if active.is_empty() {
        return;
    }
    let output = shared.output.clone();
    let stop: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || output.stopped.load(Ordering::Acquire));
    for item in active.values_mut() {
        if let Some(r) = &mut item.state.regional {
            r.interruptible(&stop);
        }
    }
    let mut started = false;
    let mut keys: Vec<_> = active.keys().cloned().collect();
    keys.sort_by(|a, b| a.path.cmp(&b.path));
    let count = keys.len().max(1);
    let mut exhausted = HashSet::new();
    let mut read = RollingStat::new(240);
    let mut prepare = RollingStat::new(240);
    let mut publish = RollingStat::new(240);
    let mut last = Instant::now();
    while !shared.output.stopped.load(Ordering::Acquire) {
        let mut progress = false;
        let latest = shared.interest.lock().unwrap().take();
        // Read feedback and its acknowledgement under the same lock order as sync.
        let (feedback, acknowledged) = {
            let mut feedback = shared.motion.lock().unwrap();
            let acknowledged = feedback.is_some() && shared.bodies.lock().unwrap().is_none();
            (feedback.take(), acknowledged)
        };
        let changed = feedback.is_some() || latest.is_some();
        if let Some(mut new) = feedback {
            if new.moving.is_none() {
                new.moving = motion.moving.take();
            }
            new.requests.append(&mut motion.requests);
            motion = new;
            if acknowledged {
                awaiting = false;
            }
        }
        if let Some(new) = latest {
            interest = new;
            started = true;
        }
        if !started {
            // A sync can precede the first scene frame. Keep the initial camera window.
            thread::park();
            continue;
        }
        if changed {
            for (key, item) in &mut active {
                let v = interest.terrains.get(&key.path).unwrap_or(&nowhere);
                let state = &mut item.state;
                state.far_distance = interest.far;
                let empty = PhysicsState::default();
                let phys = motion.paths.get(&key.path).unwrap_or(&empty);
                if !awaiting && motion.paths.contains_key(&key.path) {
                    state.reconcile(&phys.installed, &phys.cached);
                    state.body_limit = phys.capacity.min(256 / count).min(
                        engine_physics::MAX_TERRAIN_BODIES / count / phys.collisions.len().max(1),
                    );
                }
                state.probes.clear();
                let mut visit = |b: WorldBounds, mask: u32, coords: &mut BTreeSet<ChunkCoord>| {
                    for &(o, l) in &phys.collisions {
                        if mask & (1 << l) == 0 {
                            continue;
                        }
                        state.source.area.visit(
                            [
                                (b.min.x.next_down().next_down() - o[0]).next_down(),
                                (b.min.z.next_down().next_down() - o[2]).next_down(),
                            ],
                            [
                                (b.max.x.next_up().next_up() - o[0]).next_up(),
                                (b.max.z.next_up().next_up() - o[2]).next_up(),
                            ],
                            |c| {
                                state.probes.insert(c);
                                if let Some([lo, hi]) =
                                    state.regional.as_ref().and_then(|r| r.ranges.get(&c))
                                    && (b.min.y > (o[1] + hi).next_up().next_up()
                                        || b.max.y < (o[1] + lo).next_down().next_down())
                                {
                                    return;
                                }
                                coords.insert(c);
                            },
                        );
                    }
                };
                for &(reach, mask) in &motion.requests {
                    visit(reach, mask, &mut state.requested);
                }
                state.urgent.clone_from(&state.requested);
                state.forecast.clear();
                for &(bounds, velocity, mask) in motion.moving.as_deref().unwrap_or_default() {
                    visit(bounds.swept(velocity / 60.), mask, &mut state.urgent);
                    visit(
                        bounds.swept(velocity).expanded(32.),
                        mask,
                        &mut state.forecast,
                    );
                }
                if state.urgent.len() > engine_physics::MAX_TERRAIN_BODIES {
                    state.urgent = state
                        .urgent
                        .iter()
                        .copied()
                        .take(engine_physics::MAX_TERRAIN_BODIES)
                        .collect();
                }
                if state.urgent.len() > state.body_limit && exhausted.insert(key.clone()) {
                    log::warn!(
                        "[terrain] {}: insufficient physics capacity, uncovered bodies wait",
                        key.path
                    );
                }
                state.update(&v.cameras, &v.origins, Some(&[]));
            }
        }
        motion.requests.clear();
        let available = {
            let mut slot = shared.output.group.lock().unwrap();
            if let Publication::Installed(key, actual) = &*slot {
                if let Some(r) = active.get_mut(key).and_then(|i| i.state.regional.as_mut()) {
                    r.installed = actual.iter().copied().collect();
                    r.pending = false;
                }
                *slot = Publication::Empty;
            }
            if let Publication::Pages(group) = &*slot
                && !group.pending
                && let Some(r) = active
                    .get_mut(&group.key)
                    .and_then(|i| i.state.regional.as_mut())
                && group.desired.iter().any(|page| !r.desired.contains(page))
            {
                r.dirty = true;
                *slot = Publication::Empty;
            }
            if let Publication::Ready(group) = &*slot
                && let Some(item) = active.get_mut(&group.key)
                && group
                    .coords
                    .iter()
                    .any(|coord| item.state.plan.full.contains(coord) == group.add.is_empty())
            {
                // A teleport can obsolete either half of a pending remove/publish cycle.
                for &coord in &group.coords {
                    item.state
                        .set_full(coord, group.add.is_empty().then_some(FullChunk::Published));
                }
                *slot = Publication::Empty;
            }
            if let Publication::Done(key, coords, adding) = &*slot {
                if let Some(item) = active.get_mut(key) {
                    for &coord in coords {
                        item.state
                            .set_full(coord, adding.then_some(FullChunk::Published));
                    }
                }
                *slot = Publication::Empty;
            }
            matches!(*slot, Publication::Empty)
        };
        let mut can_publish = available;
        let mut can_send = !awaiting && !motion.paths.is_empty();
        let mut allowance =
            7usize.saturating_sub(active.values().map(|i| i.state.outstanding()).sum());
        let mut far_step = true;
        let mut decoded = 0;
        allowance = allowance.min(1);
        keys.rotate_left(1);
        for key in &keys {
            let item = active.get_mut(key).unwrap();
            let state = &mut item.state;
            let before = state.outstanding();
            let mut errors = state.start_limited(item.reader.as_ref(), allowance.min(1));
            if !errors.is_empty() {
                allowance = 0;
            } else {
                allowance -= state.outstanding() - before;
            }
            progress |= state.outstanding() > before;
            errors.extend(state.poll_reads(&mut context, |elapsed| read.push(elapsed)));
            let begin = Instant::now();
            let mut prepared = false;
            if decoded < 2
                && let Some(result) = state.decode_next()
            {
                decoded += 1;
                progress = true;
                prepared = true;
                if let Err(error) = result {
                    errors.push(error);
                }
            }
            if can_send {
                let remove = state.surplus_bodies();
                let mut add = Vec::new();
                while add.len() < 2
                    && let Some(result) = state.next_body()
                {
                    match result {
                        Ok(shape) => add.push(shape),
                        Err(error) => errors.push(error),
                    }
                }
                let ranges = state
                    .regional
                    .as_mut()
                    .and_then(|r| std::mem::take(&mut r.ranges_dirty).then(|| r.ranges.clone()));
                if !remove.is_empty() || !add.is_empty() || ranges.is_some() {
                    awaiting = true;
                    state.bodies_removed(&remove);
                    *shared.bodies.lock().unwrap() = Some(Bodies {
                        key: key.clone(),
                        add,
                        remove,
                        ranges,
                    });
                    #[cfg(test)]
                    shared.ready.notify_one();
                    can_send = false;
                }
            }
            if let Some(r) = &mut state.regional {
                if far_step {
                    let step = r.refine_range(&state.urgent).and_then(|did| {
                        if did {
                            Ok(true)
                        } else {
                            r.advance(&state.source.area)
                        }
                    });
                    match step {
                        Ok(false) => {}
                        Ok(true) => {
                            progress = true;
                            far_step = false;
                        }
                        Err(e) => {
                            log::error!("[terrain] {e}");
                            far_step = false;
                        }
                    }
                }
                if can_publish {
                    let batch = if r.pending {
                        Ok(Vec::new())
                    } else {
                        r.batch(&item.format, &state.chunks, &state.source.area)
                    };
                    match batch {
                        Ok(pages)
                            if !pages.is_empty() || (r.dirty && r.can_retire()) || r.pending =>
                        {
                            *shared.output.group.lock().unwrap() = Publication::Pages(Pages {
                                key: key.clone(),
                                desired: r.desired.clone(),
                                pages,
                                pending: r.pending,
                            });
                            r.dirty = false;
                            can_publish = false;
                            prepared = true;
                        }
                        Ok(_) => {}
                        Err(e) => log::error!("[terrain] {e}"),
                    }
                }
            } else if can_publish {
                let instances = interest.terrains.get(&key.path).unwrap_or(&nowhere);
                let mut coords = state.surplus_full(&instances.cameras);
                coords.truncate(2);
                let mut add = Vec::new();
                if coords.is_empty() {
                    while add.len() < 2
                        && let Some(result) = state.next_full(&item.format)
                    {
                        match result {
                            Ok(chunk) => {
                                let [x, z] = chunk.coord();
                                coords.push(ChunkCoord::new(x, z));
                                add.push(chunk);
                            }
                            Err(error) => errors.push(error),
                        }
                    }
                } else {
                    for &coord in &coords {
                        state.set_full(coord, Some(FullChunk::Removing));
                    }
                }
                prepared |= !add.is_empty();
                if !coords.is_empty() {
                    *shared.output.group.lock().unwrap() = Publication::Ready(Group {
                        key: key.clone(),
                        coords,
                        add,
                    });
                    can_publish = false;
                }
            }
            // Only swap Arc handles under the lock. Reads, decoding and preparation run outside it.
            let previous = std::mem::replace(
                &mut *item.snapshot.lock().unwrap(),
                state.snapshot(item.far.as_ref()),
            );
            drop(previous);
            if prepared {
                prepare.push(begin.elapsed());
            }
            for error in errors {
                log::error!("[terrain] {}: {}", error.coord, error.message);
            }
        }
        if last.elapsed() >= crate::profiling::PUBLISH_INTERVAL {
            let mut totals = state::StreamCounts::default();
            for item in active.values() {
                let counts = item.state.counts();
                totals.full += counts.full;
                totals.queued += counts.queued;
                totals.failed += counts.failed;
                totals.decoded += counts.decoded;
                totals.bodies += counts.bodies;
            }
            for value in shared.output.publication.lock().unwrap().drain(..) {
                publish.push(value);
            }
            let count = |label, value: usize| ProfileRow {
                label,
                value: ProfileValue::Count(value as u64),
            };
            let time = |label, stat: &RollingStat| ProfileRow {
                label,
                value: ProfileValue::from_summary(stat.summary()),
            };
            let bytes = totals.decoded * 791_570 + totals.bodies * 257 * 257 * 4;
            *shared.output.profile.lock().unwrap() = Some(ProfileGroup {
                name: "Terrain streaming",
                rows: vec![
                    count("full", totals.full),
                    count("queued", totals.queued),
                    count("failed", totals.failed),
                    count("decoded + physics MiB", bytes >> 20),
                    time("read", &read),
                    time("prepare", &prepare),
                    time("publication", &publish),
                ],
            });
            last = Instant::now();
        }
        if !progress {
            thread::park_timeout(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests;
