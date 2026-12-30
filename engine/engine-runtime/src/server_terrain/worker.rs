use super::*;
use crate::pipeline::GpuSceneTable;
use engine_physics::{
    BodyChange, BodyHandle, PhysicsCommand, PhysicsSceneSync, QuerySnapshot, WorldBounds,
};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;

pub(super) type Requests = HashMap<BodyHandle, Option<(WorldBounds, u32)>>;

type Reply = (Key, Result<Loaded, ReadError>);
struct Job {
    reply: mpsc::SyncSender<Reply>,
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
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ReadError::Retry);
        }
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
    results: mpsc::SyncSender<Reply>,
    rx: mpsc::Receiver<Reply>,
    retry: BTreeMap<Key, u8>,
    cursors: [usize; 3],
    thread: Option<thread::JoinHandle<()>>,
    pending: BTreeMap<Key, Arc<AtomicBool>>,
    pub(super) failed: BTreeSet<Key>,
    controllers: BTreeMap<BodyHandle, WorldBounds>,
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
                    // A scene change drops only the old reply channel.
                    let _ = job.reply.send((job.key, result));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            rx,
            results,
            retry: Default::default(),
            cursors: Default::default(),
            thread: Some(thread),
            pending: Default::default(),
            failed: Default::default(),
            controllers: Default::default(),
            overloaded: false,
        })
    }

    /// Retire one generation without waiting on its in-flight I/O or
    /// decoder. The worker is joined only during script-thread shutdown.
    pub fn reset(&mut self) {
        for (_, cancel) in std::mem::take(&mut self.pending) {
            cancel.store(true, Ordering::Release);
        }
        (self.results, self.rx) = mpsc::sync_channel(STAGING);
        self.retry.clear();
        self.cursors = [0; 3];
        self.failed.clear();
        self.controllers.clear();
        self.overloaded = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        table: &mut GpuSceneTable,
        world: &World,
        sync: &mut PhysicsSceneSync,
        snapshot: &QuerySnapshot,
        changes: &mut Vec<BodyChange>,
        commands: &mut Vec<PhysicsCommand>,
        mut requests: Requests,
        observers: &[(u32, engine_scene::WorldPosition)],
    ) -> Result<(), String> {
        let mut moving = snapshot
            .terrain_demand_by_body(changes.iter(), commands, sync.bindings())
            .map_err(|e| e.to_string())?;
        for cmd in commands.iter() {
            if let PhysicsCommand::Teleport { body, .. }
            | PhysicsCommand::SetColliderEnabled {
                body,
                enabled: false,
            } = cmd
            {
                requests.remove(body);
            }
        }
        // A controller can change layer after move(), or on a later
        // tick. Both sweeps use the final mask, never the one at call time.
        let previous = std::mem::take(&mut self.controllers);
        for demand in &mut moving {
            let Some(request) = requests.get(&demand.body) else {
                continue;
            };
            let motion = &mut demand.motion;
            let old = previous
                .get(&demand.body)
                .copied()
                .filter(|&b| snapshot.pending_regions().overlaps_layers(b, motion.mask));
            let pending = match *request {
                Some((bounds, _)) => Some(old.map_or(bounds, |b| b.union(bounds))),
                None => old,
            };
            if let Some(bounds) = pending {
                self.controllers.insert(demand.body, bounds);
                motion.bounds = motion.bounds.union(bounds);
            }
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
            changes,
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
        self.retry.retain(|k, ticks| {
            *ticks -= 1;
            *ticks != 0 && wanted(k)
        });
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
                Err(ReadError::Retry | ReadError::Budget(_)) => {
                    // A validated chunk previously fit. An unreceived result
                    // elsewhere can hold the shared byte budget temporarily.
                    self.retry.insert(k, 3);
                }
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
        if let Some(pending) = sync.sync_streamed_layers(world, commands) {
            if matches!(changes.last(), Some(BodyChange::PendingRegions(_))) {
                changes.pop();
            }
            changes.push(pending);
        }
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
        let queues = [
            &plan.order[..plan.mandatory_end],
            &plan.order[plan.mandatory_end..plan.centers_end],
            &plan.order[plan.centers_end..],
        ];
        // Rotate I/O admission within each priority, not window membership.
        for (keys, cursor) in queues.into_iter().zip(&mut self.cursors) {
            let start = *cursor;
            for offset in 0..keys.len() {
                if self.pending.len() == STAGING {
                    return Ok(());
                }
                let index = (start + offset) % keys.len();
                let k = keys[index];
                if self.pending.contains_key(&k)
                    || self.failed.contains(&k)
                    || self.retry.contains_key(&k)
                {
                    continue;
                }
                let source = &sources[k.0];
                if (plan.samples.contains(&k) && !resident.contains(&k))
                    || (plan.shapes.contains(&k)
                        && sync.streamed_shape(source.path(), k.1).is_none())
                {
                    let cancelled = Arc::new(AtomicBool::new(false));
                    let job = Job {
                        key: k,
                        source: source.clone(),
                        cancelled: cancelled.clone(),
                        reply: self.results.clone(),
                    };
                    match self.tx.as_ref().unwrap().try_send(job) {
                        Ok(()) => {
                            self.pending.insert(k, cancelled);
                            *cursor = index + 1;
                        }
                        Err(mpsc::TrySendError::Full(_)) => return Ok(()),
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            return Err("terrain worker stopped".into());
                        }
                    }
                }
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
    if !remove.is_empty() || !add.is_empty() || !plan.trim.is_empty() {
        let mut trial = sync.clone();
        if !plan.trim.is_empty() {
            delta.extend(trial.remove_terrain_bindings(&plan.trim));
        }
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
        // Activation may already have queued an insert, including for a
        // coordinate evicted in this very tick. Never resurrect that handle.
        let removed = changes
            .iter()
            .filter_map(|change| match change {
                BodyChange::Remove { handle } => Some(*handle),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if !removed.is_empty() {
            let mut cancelled = BTreeSet::new();
            changes.retain(|change| {
                if let BodyChange::Insert { handle, .. } = change
                    && removed.contains(handle)
                {
                    cancelled.insert(*handle);
                    return false;
                }
                true
            });
            // The worker never saw these staged handles.
            changes.retain(
                |c| !matches!(c, BodyChange::Remove { handle } if cancelled.contains(handle)),
            );
            changes.sort_by_key(|c| !matches!(c, BodyChange::Remove { .. }));
        }
        changes.push(BodyChange::PendingRegions(regions));
    }
    Ok(())
}
