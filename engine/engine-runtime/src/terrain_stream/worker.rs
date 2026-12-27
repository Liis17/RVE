use super::*;
use crate::pipeline::{GpuSceneTable, TerrainResourceKey};
use engine_core::profile::{ProfileGroup, ProfileRow, ProfileValue, RollingStat};
use engine_physics::{BodyChange, PhysicsSceneSync};
use engine_render::PreparedTerrainChunk;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Default)]
struct Interest {
    /// Экземпляры каждого тирейна: положение для тел и камера в их координатах.
    terrains: HashMap<String, Instances>,
    moving: Option<Vec<(WorldBounds, Vec3)>>,
}

#[derive(Default)]
struct Instances {
    origins: Vec<[f64; 3]>,
    cameras: Vec<[f64; 2]>,
}

struct Bodies {
    key: TerrainResourceKey,
    add: Vec<TerrainChunkShape>,
    remove: Vec<ChunkCoord>,
}

#[derive(Debug)]
struct Group {
    key: TerrainResourceKey,
    coords: Vec<ChunkCoord>,
    add: Vec<PreparedTerrainChunk>,
}

#[derive(Debug, Default)]
enum Publication {
    #[default]
    Empty,
    Ready(Group),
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
        physics: &mut PhysicsSceneSync,
        changes: &mut Vec<BodyChange>,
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
        if let Some(worker) = worker
            && let Some(batch) = worker.shared.bodies.lock().unwrap().take()
            && scene.terrain_streams.contains_key(&batch.key)
        {
            changes.extend(physics.remove_terrain_chunks(&batch.key.path, &batch.remove));
            changes.extend(
                physics
                    .insert_terrain_chunks(&batch.key.path, batch.add)
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(())
    }

    /// `frame` — кадр мира до перевода в координаты вида.
    pub fn update(
        &self,
        frame: &engine_scene::world::SceneFrame,
        moving: Option<Vec<(WorldBounds, Vec3)>>,
    ) -> Arc<Output> {
        let mut interest = Interest {
            moving,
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
    let mut started = false;
    let mut read = RollingStat::new(240);
    let mut prepare = RollingStat::new(240);
    let mut publish = RollingStat::new(240);
    let mut last = Instant::now();
    while !shared.output.stopped.load(Ordering::Acquire) {
        let mut progress = false;
        let latest = shared.interest.lock().unwrap().take();
        if let Some(new) = latest {
            interest = new;
            started = true;
            for (key, item) in &mut active {
                let instances = interest.terrains.get(&key.path).unwrap_or(&nowhere);
                item.state.update(
                    &instances.cameras,
                    &instances.origins,
                    interest.moving.as_deref(),
                );
            }
        }
        if !started {
            thread::park();
            continue;
        }
        let available = {
            let mut slot = shared.output.group.lock().unwrap();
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
        let mut can_send = shared.bodies.lock().unwrap().is_none();
        for (key, item) in &mut active {
            let state = &mut item.state;
            let mut errors = state.start_reads(item.reader.as_ref());
            errors.extend(state.poll_reads(&mut context, |elapsed| read.push(elapsed)));
            let begin = Instant::now();
            let mut prepared = false;
            if let Some(result) = state.decode_next() {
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
                if !remove.is_empty() || !add.is_empty() {
                    state.bodies_removed(&remove);
                    *shared.bodies.lock().unwrap() = Some(Bodies {
                        key: key.clone(),
                        add,
                        remove,
                    });
                    can_send = false;
                }
            }
            if can_publish {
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
                state.snapshot(&item.far),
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
