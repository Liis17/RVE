use super::*;
use crate::pipeline::GpuSceneTable;
use engine_physics::{
    BodyChange, BodyHandle, PhysicsCommand, PhysicsSceneSync, QuerySnapshot, WorldBounds,
    query::TerrainMotion,
};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;

pub(super) type Requests = HashMap<BodyHandle, Option<(WorldBounds, u32)>>;

struct Job {
    key: Key,
    source: Arc<Source>,
    cancelled: Arc<AtomicBool>,
}

pub(super) struct Loaded {
    pub chunk: Arc<TerrainChunk>,
    pub shape: TerrainChunkShape,
}

impl Job {
    fn load(&self) -> Result<Loaded, ReadError> {
        let cancel = self.cancelled.clone();
        let stop: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || cancel.load(Ordering::Acquire));
        let source = &self.source;
        let c = self.key.1;
        let (chunk, _, _) = read(
            &source.resources.interruptible(&stop),
            &source.manifest,
            c,
            Some(&source.revisions[&c]),
        )?;
        if stop() {
            return Err(ReadError::Retry);
        }
        let shape = TerrainChunkShape::from_chunk(&chunk, source.desc())
            .map_err(|e| ReadError::Failed(format!("/{} {c:?}: {e}", source.path())))?;
        Ok(Loaded {
            chunk: Arc::new(chunk),
            shape,
        })
    }
}

/// One queue per committed scene. A permit stays occupied until the
/// result is consumed, including encoded bytes, decode and staging.
pub(crate) struct Stream {
    tx: Option<mpsc::SyncSender<Job>>,
    rx: mpsc::Receiver<(Key, Result<Loaded, ReadError>)>,
    thread: Option<thread::JoinHandle<()>>,
    pending: BTreeMap<Key, Arc<AtomicBool>>,
    pub(super) failed: BTreeSet<Key>,
    controllers: BTreeMap<BodyHandle, (WorldBounds, u32)>,
    overloaded: bool,
}

impl Drop for Stream {
    fn drop(&mut self) {
        for cancel in self.pending.values() {
            cancel.store(true, Ordering::Release);
        }
        self.tx.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

impl Stream {
    pub fn new() -> Result<Self, String> {
        let (tx, jobs) = mpsc::sync_channel::<Job>(STAGING);
        let (results, rx) = mpsc::sync_channel(STAGING);
        let thread = thread::Builder::new()
            .name("rve-terrain-cpu".into())
            .spawn(move || {
                for job in jobs {
                    let result = job.load();
                    if results.send((job.key, result)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            rx,
            thread: Some(thread),
            pending: Default::default(),
            failed: Default::default(),
            controllers: Default::default(),
            overloaded: false,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        table: &mut GpuSceneTable,
        world: &World,
        sync: &mut PhysicsSceneSync,
        snapshot: &QuerySnapshot,
        changes: &mut Vec<BodyChange>,
        commands: &[PhysicsCommand],
        mut requests: Requests,
        observers: &[(u32, engine_scene::WorldPosition)],
    ) -> Result<(), String> {
        let mut moving = snapshot
            .terrain_demand_after_with_controllers(changes.iter(), commands, sync.bindings())
            .map_err(|e| e.to_string())?;
        self.controllers.retain(|body, (bounds, mask)| {
            requests.contains_key(body)
                && snapshot.pending_regions().overlaps_layers(*bounds, *mask)
        });
        for cmd in commands {
            if let PhysicsCommand::Teleport { body, .. }
            | PhysicsCommand::SetColliderEnabled {
                body,
                enabled: false,
            } = cmd
            {
                self.controllers.remove(body);
                requests.remove(body);
            }
        }
        for (body, request) in requests {
            if let Some((bounds, mask)) = request {
                self.controllers
                    .entry(body)
                    .and_modify(|v| {
                        v.0 = v.0.union(bounds);
                        v.1 = mask;
                    })
                    .or_insert((bounds, mask));
            }
        }
        for &(bounds, mask) in self.controllers.values() {
            moving.push(TerrainMotion {
                bounds,
                mask,
                velocity: glam::Vec3::ZERO,
                dynamic: false,
                held: true,
            });
        }
        let sources = &table.server_terrains;
        let mut resident = BTreeSet::new();
        for (i, source) in sources.iter().enumerate() {
            if let TerrainSnapshot::Regional { chunks, .. } = &table.full_terrains[source.path()] {
                resident.extend(chunks.keys().map(|&c| (i, c)));
            }
        }
        let plan = demand::plan(
            sources,
            sync,
            world,
            &moving,
            observers,
            &resident,
            &self.failed,
        );
        if self.overloaded != plan.overflow {
            self.overloaded = plan.overflow;
            if self.overloaded {
                log::warn!("[terrain] insufficient terrain body slots, holding affected bodies");
            } else {
                log::info!("[terrain] terrain body capacity recovered");
            }
        }
        let wanted = |k: &Key| plan.shapes.contains(k) || plan.samples.contains(k);
        for (k, cancel) in &self.pending {
            if !wanted(k) {
                cancel.store(true, Ordering::Release);
            }
        }
        let mut ready = BTreeMap::new();
        while let Ok((k, result)) = self.rx.try_recv() {
            let cancelled = self.pending.remove(&k).expect("admitted terrain request");
            if cancelled.load(Ordering::Acquire) || !wanted(&k) {
                continue;
            }
            match result {
                Ok(data) => {
                    ready.insert(k, data);
                }
                Err(ReadError::Retry) => {}
                Err(ReadError::Failed(e)) => {
                    log::warn!("[terrain] {e}; unavailable until scene reload");
                    self.failed.insert(k);
                }
            }
        }
        if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
            return Err("terrain worker stopped".into());
        }
        publish(sources, sync, changes, &plan, &ready, &self.failed)?;
        for (i, source) in sources.iter().enumerate() {
            let Some(TerrainSnapshot::Regional { chunks, .. }) =
                table.full_terrains.get_mut(source.path())
            else {
                continue;
            };
            if chunks
                .keys()
                .any(|&c| !plan.samples.contains(&(i, c)) || self.failed.contains(&(i, c)))
            {
                Arc::make_mut(chunks).retain(|&c, _| {
                    plan.samples.contains(&(i, c)) && !self.failed.contains(&(i, c))
                });
            }
        }
        for (&(i, c), loaded) in &ready {
            if plan.samples.contains(&(i, c))
                && let Some(TerrainSnapshot::Regional { chunks, .. }) =
                    table.full_terrains.get_mut(sources[i].path())
            {
                Arc::make_mut(chunks).insert(c, loaded.chunk.clone());
                resident.insert((i, c));
            }
        }
        drop(ready);
        for &k in &plan.order {
            if self.pending.len() == STAGING {
                break;
            }
            let source = &sources[k.0];
            if self.pending.contains_key(&k) || self.failed.contains(&k) {
                continue;
            }
            if (plan.samples.contains(&k) && !resident.contains(&k))
                || (plan.shapes.contains(&k) && sync.streamed_shape(source.path(), k.1).is_none())
            {
                let cancelled = Arc::new(AtomicBool::new(false));
                self.tx
                    .as_ref()
                    .unwrap()
                    .try_send(Job {
                        key: k,
                        source: source.clone(),
                        cancelled: cancelled.clone(),
                    })
                    .map_err(|e| e.to_string())?;
                self.pending.insert(k, cancelled);
            }
        }
        Ok(())
    }
}

pub(super) fn publish(
    sources: &[Arc<Source>],
    sync: &mut PhysicsSceneSync,
    changes: &mut Vec<BodyChange>,
    plan: &demand::Plan,
    ready: &BTreeMap<Key, Loaded>,
    failed: &BTreeSet<Key>,
) -> Result<(), String> {
    // Stage against live coverage, including partial bindings from late
    // activation. No path can spend a slot before all releases are staged.
    let mut remove = Vec::new();
    let mut add = BTreeMap::<usize, Vec<TerrainChunkShape>>::new();
    for (i, source) in sources.iter().enumerate() {
        let path = source.path();
        let drop: Vec<_> = sync
            .streamed_shape_coords(path)
            .filter(|&c| {
                let key = (i, c);
                failed.contains(&key)
                    || !(plan.shapes.contains(&key) || plan.partial.contains(&key))
            })
            .collect();
        if !drop.is_empty() {
            remove.push((path, drop));
        }
        for &(_, c) in plan
            .shapes
            .range((i, ChunkCoord::new(i32::MIN, i32::MIN))..)
            .take_while(|k| k.0 == i)
        {
            if plan.complete.contains(&(i, c)) || failed.contains(&(i, c)) {
                continue;
            }
            if let Some(shape) = sync
                .streamed_shape(path, c)
                .or_else(|| ready.get(&(i, c)).map(|r| &r.shape))
            {
                add.entry(i).or_default().push(shape.clone());
            }
        }
    }
    let mut pending = None;
    let mut delta = Vec::new();
    if !remove.is_empty() || !add.is_empty() {
        let mut trial = sync.clone();
        for (path, coords) in remove {
            delta.extend(trial.remove_terrain_chunks(path, &coords));
        }
        for (i, shapes) in add {
            delta.extend(
                trial
                    .replace_terrain_chunks(sources[i].path(), &[], shapes, None)
                    .map_err(|e| e.to_string())?,
            );
        }
        *sync = trial;
    }
    changes.extend(delta);
    // Includes activation and scene replacement even without a load result.
    changes.retain(|change| {
        if let BodyChange::PendingRegions(regions) = change {
            pending = Some(regions.clone());
            false
        } else {
            true
        }
    });
    if let Some(regions) = pending {
        changes.push(BodyChange::PendingRegions(regions));
    }
    Ok(())
}
