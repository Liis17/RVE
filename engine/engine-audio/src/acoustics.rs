//! `rve-acoustics`: the thread that owns the acoustic scene and runs Steam Audio simulation.
//!
//! Scene, mesh, source and simulator changes and their commits happen only in this thread
//! between simulation runs. Results reach the callback through [`Spatial`]: direct-path
//! parameters per lane and the listener-centric reverb IR. A retired simulator (after an output
//! device change) stays alive until the callback acknowledges an IR from its successor or the
//! thread stops, so the callback never reads a released IR.

#![cfg_attr(not(feature = "device"), allow(dead_code))]

use crate::Lanes;
use crate::acoustic::{DirectParams, ReverbIr};
use crate::acoustic_bake::{
    AcousticBakeInputs, AcousticBakeProbeVolume, AcousticBakeSettings, AcousticBatchId,
    BakedAcoustics, probe_origins, select_baked_reverb_state,
};
use crate::acoustic_scene::{
    AcousticGroupKey, AcousticGroupMode, AcousticModel, AcousticOrigin, AcousticShapeInstance,
    MeshData, MeshKey, origin_position, origin_reaches,
};
use crate::mixer::{
    DirectTag, Listener, ListenerEpoch, Spatial, WorldListener, offset_from, world_origin,
};
use engine_scene::{AcousticMaterialAsset, WorldPosition};
use flume::{Receiver, RecvTimeoutError};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Direct simulation period: occlusion follows moving sources and listeners within ~2 frames
/// at 60 FPS while the ray cost stays far below one core.
pub(crate) const DIRECT_INTERVAL: Duration = Duration::from_millis(33);
/// Real-time reverb period: room acoustics change slowly; the IR convolution in the callback
/// is smoothed by Steam Audio, so four updates per second are enough.
pub(crate) const REVERB_INTERVAL: Duration = Duration::from_millis(250);
/// Closest lanes that get a direct-path source per run; matches the mixer's real-voice pool.
pub(crate) const MAX_DIRECT_SOURCES: usize = crate::mixer::VOICE_SLOTS;

/// Delay before a probe batch that Steam Audio refused is loaded again; doubles every time.
const BATCH_RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_BATCH_RETRY_DELAY: Duration = Duration::from_secs(30);
/// Load attempts for one batch before real-time reverb stays until the bake or device changes.
const MAX_BATCH_ATTEMPTS: u32 = 5;

/// Simulation backend owned by `rve-acoustics`. Implementations create, change and release
/// their native objects only from these calls. Every position is relative to one local origin;
/// when it moves, all meshes are replaced between two runs.
pub(crate) trait AcousticSimulator: Send {
    fn device_generation(&self) -> u64;
    /// Creates a static mesh and adds it to the scene; visible after [`Self::commit`].
    fn add_mesh(&mut self, mesh: &MeshData) -> Result<u64, String>;
    /// Removes a static mesh from the scene and releases it.
    fn remove_mesh(&mut self, mesh: u64);
    /// Makes exactly these lanes own a direct-path source.
    fn set_sources(&mut self, lanes: &[usize]) -> Result<(), String>;
    /// Replaces the simulator's active baked probe batch; commit follows before the next run.
    fn set_baked_probe_batch(&mut self, _serialized_batch: Option<&[u8]>) -> Result<(), String> {
        Ok(())
    }
    /// `iplSceneCommit` and `iplSimulatorCommit`.
    fn commit(&mut self);
    fn run_direct(
        &mut self,
        listener: Listener,
        sources: &[(usize, [f32; 3])],
        results: &mut Vec<(usize, DirectParams)>,
    );
    /// Runs the listener-centric reverb and returns `(ir, channels, ir_size)`.
    fn run_reflections(&mut self, listener: Listener) -> Option<(usize, i32, i32)>;
}

pub(crate) type SimulatorFactory =
    Box<dyn FnMut(u32, u64) -> Result<Box<dyn AcousticSimulator>, String> + Send>;
pub(crate) type MaterialLoader =
    Box<dyn FnMut(&str) -> Result<AcousticMaterialAsset, String> + Send>;

pub(crate) enum AcousticCommand {
    Shapes(Vec<AcousticShapeInstance>),
    Geometry {
        shapes: Vec<AcousticShapeInstance>,
        probes: Vec<AcousticBakeProbeVolume>,
    },
    /// The scene's `.rveacoustics`; [`Self::WorldReplaced`] forgets it.
    BakedData(Vec<u8>),
    GroupMode(AcousticGroupKey, AcousticGroupMode),
    /// A spatial voice started: wakes the thread so its direct path runs without waiting for
    /// the next period.
    SourceStarted,
    /// The listener or a source jumped: wakes the thread for new results.
    Moved,
    /// The world was replaced: its handles mean other objects, so every group mode is
    /// forgotten, and materials are read again, so edited `.rveacoustic` files apply. Nothing is
    /// simulated until the new world's geometry arrives. Carries the new scene generation.
    WorldReplaced(u32),
    /// The output callback runs Steam Audio at this rate and device generation.
    Device {
        sample_rate: u32,
        generation: u64,
    },
    /// Ends the thread after the output callback has stopped.
    Stop,
}

struct Active {
    simulator: Box<dyn AcousticSimulator>,
    meshes: HashMap<MeshKey, u64>,
    sources: Vec<(usize, u32)>,
    /// Loaded probe batch and the bake it came from.
    batch: Option<(u64, AcousticBatchId)>,
}

/// A spatial lane with a position.
struct DirectSource {
    lane: usize,
    lane_generation: u32,
    emitter_generation: u32,
    position: WorldPosition,
}

/// Failed loads of one probe batch.
struct BatchRetry {
    attempts: u32,
    at: Instant,
}

/// Simulation state; [`Self::step`] is one iteration of the `rve-acoustics` loop.
pub(crate) struct Simulation {
    model: AcousticModel,
    factory: SimulatorFactory,
    materials: MaterialLoader,
    material_cache: HashMap<String, AcousticMaterialAsset>,
    probes: Vec<AcousticBakeProbeVolume>,
    probe_origins: Vec<AcousticOrigin>,
    /// The world was replaced and its geometry has not arrived yet.
    awaiting_geometry: bool,
    geometry_ready: bool,
    /// Validated bake of the current scene; it is used only while its inputs match the geometry.
    baked: Option<BakedAcoustics>,
    baked_current: bool,
    /// Counts bakes, so a new file replaces a loaded batch with the same id.
    bake_generation: u64,
    bake_warning_emitted: bool,
    batch_retries: HashMap<AcousticBatchId, BatchRetry>,
    active: Option<Active>,
    /// Simulators replaced by a device change, with the first serial their successor may
    /// publish: they are released once the callback acknowledges that serial.
    retiring: Vec<(Box<dyn AcousticSimulator>, u64)>,
    spatial: Arc<Spatial>,
    lanes: Arc<Mutex<Lanes>>,
    listener: WorldListener,
    /// Place of `listener`, the world of the current geometry and the state of the simulated scene.
    epoch: ListenerEpoch,
    /// Places of the last runs.
    direct_epoch: ListenerEpoch,
    direct_jumps: Vec<(usize, u32)>,
    reverb_epoch: ListenerEpoch,
    /// First state of the simulated scene whose reverb may still sound: moved geometry keeps it.
    reverb_kept_since: u32,
    serial: u64,
    next_direct: Instant,
    next_reverb: Instant,
    results: Vec<(usize, DirectParams)>,
}

impl Simulation {
    pub fn new(
        margin: f32,
        factory: SimulatorFactory,
        materials: MaterialLoader,
        spatial: Arc<Spatial>,
        lanes: Arc<Mutex<Lanes>>,
        now: Instant,
    ) -> Self {
        Self {
            model: AcousticModel::new(margin),
            factory,
            materials,
            material_cache: HashMap::new(),
            probes: Vec::new(),
            probe_origins: Vec::new(),
            awaiting_geometry: false,
            geometry_ready: false,
            baked: None,
            baked_current: false,
            bake_generation: 0,
            bake_warning_emitted: false,
            batch_retries: HashMap::new(),
            active: None,
            retiring: Vec::new(),
            spatial,
            lanes,
            listener: WorldListener {
                position: world_origin(),
                right: [1.0, 0.0, 0.0],
                forward: [0.0, 0.0, -1.0],
            },
            epoch: ListenerEpoch::default(),
            direct_epoch: ListenerEpoch::default(),
            direct_jumps: Vec::new(),
            reverb_epoch: ListenerEpoch::default(),
            reverb_kept_since: 0,
            serial: 0,
            next_direct: now,
            next_reverb: now,
            results: Vec::with_capacity(MAX_DIRECT_SOURCES),
        }
    }

    pub fn apply(&mut self, command: AcousticCommand) {
        match command {
            AcousticCommand::Shapes(shapes) => {
                self.replace_geometry(shapes, None);
            }
            AcousticCommand::Geometry { shapes, probes } => {
                self.replace_geometry(shapes, Some(probes));
            }
            AcousticCommand::BakedData(bytes) => self.set_baked_data(Some(bytes)),
            AcousticCommand::GroupMode(key, mode) => self.model.set_group_mode(key, mode),
            AcousticCommand::WorldReplaced(generation) => {
                self.epoch.scene = generation;
                self.model.clear_group_modes();
                self.material_cache.clear();
                self.probes.clear();
                self.probe_origins.clear();
                self.awaiting_geometry = true;
                self.geometry_ready = false;
                self.set_baked_data(None);
            }
            AcousticCommand::SourceStarted | AcousticCommand::Moved => {}
            AcousticCommand::Device {
                sample_rate,
                generation,
            } => self.open_device(sample_rate, generation),
            AcousticCommand::Stop => {}
        }
    }

    fn replace_geometry(
        &mut self,
        shapes: Vec<AcousticShapeInstance>,
        probes: Option<Vec<AcousticBakeProbeVolume>>,
    ) {
        if let Some(probes) = probes {
            self.probe_origins = probe_origins(&probes);
            self.probes = probes;
        }
        self.geometry_ready = true;
        self.awaiting_geometry = false;

        let cache = &mut self.material_cache;
        let loader = &mut self.materials;
        self.model.set_shapes(shapes, |path| {
            if let Some(material) = cache.get(path) {
                return *material;
            }
            match loader(path) {
                Ok(material) => {
                    cache.insert(path.to_owned(), material);
                    material
                }
                // Not cached: the next shape change tries the file again.
                Err(error) => {
                    log::warn!(
                        "акустический материал {path} не загружен: {error}; используется generic"
                    );
                    AcousticMaterialAsset::default()
                }
            }
        });
        self.check_baked_inputs();
    }

    fn set_baked_data(&mut self, bytes: Option<Vec<u8>>) {
        self.bake_generation += 1;
        self.bake_warning_emitted = false;
        self.batch_retries.clear();
        self.baked = None;
        match bytes.map(|bytes| BakedAcoustics::parse(&bytes, None)) {
            Some(Ok(baked)) => self.baked = Some(baked),
            Some(Err(error)) => self.warn_bake_once(error),
            None => {}
        }
        self.check_baked_inputs();
    }

    /// Compares the bake with the current geometry. A moved wall turns the bake off, and its
    /// return to the baked place turns it on again.
    fn check_baked_inputs(&mut self) {
        self.baked_current = false;
        let Some(baked) = self.baked.as_ref().filter(|_| self.geometry_ready) else {
            return;
        };
        let inputs = AcousticBakeInputs::from_resolved(
            self.model.bake_shapes(),
            self.probes.clone(),
            AcousticBakeSettings {
                acoustic_group_margin: self.model.margin(),
            },
        );
        self.baked_current = *baked.input_hash() == inputs.input_hash();
        if !self.baked_current {
            self.warn_bake_once(".rveacoustics inputs are stale".to_owned());
        }
    }

    fn warn_bake_once(&mut self, message: String) {
        if !self.bake_warning_emitted {
            self.bake_warning_emitted = true;
            log::warn!("запечённая акустика недоступна: {message}; используется реальное время");
        }
    }

    fn open_device(&mut self, sample_rate: u32, generation: u64) {
        if let Some(previous) = self.active.take() {
            let mut simulator = previous.simulator;
            for mesh in previous.meshes.into_values() {
                simulator.remove_mesh(mesh);
            }
            self.retiring.push((simulator, self.serial + 1));
        }
        match (self.factory)(sample_rate, generation) {
            Ok(simulator) => {
                self.active = Some(Active {
                    simulator,
                    meshes: HashMap::new(),
                    sources: Vec::new(),
                    batch: None,
                });
                self.batch_retries.clear();
                // Every mesh is built again for the new simulator.
                self.model.rebuild_all();
                self.next_direct = Instant::now();
                self.next_reverb = Instant::now();
            }
            Err(error) => log::warn!("акустическая симуляция не запущена: {error}"),
        }
    }

    /// Applies pending geometry and source changes, commits them, then runs the simulations
    /// that are due. Returns when the next run is due.
    pub fn step(&mut self, now: Instant) -> Instant {
        let acknowledged = self.spatial.reverb_acknowledged();
        self.retiring.retain(|(_, serial)| acknowledged < *serial);
        // The generation is read before the position: a jump in between makes this step's results
        // stale instead of passing an old position off as the new one.
        let listener_generation = self.spatial.direct_epoch().listener;
        if let Some(listener) = self.spatial.listener() {
            self.listener = listener;
            self.epoch.listener = listener_generation;
        }
        if self.active.is_none() || self.awaiting_geometry {
            // The plan is kept until there is a simulator and the new world's geometry.
            return now + REVERB_INTERVAL;
        }
        let volume_origin = self.volume_origin();
        let previous_origin = self.model.origin();
        self.model.set_origin(self.choose_origin(volume_origin));
        let moved_origin = self.model.origin() != previous_origin;
        self.model.set_listener(self.listener.position);
        let origin = origin_position(self.model.origin());
        let listener = self.listener.at(origin);
        let plan = self.model.plan();
        let batches = self
            .baked
            .as_ref()
            .filter(|_| self.baked_current)
            .map_or(&[][..], |baked| baked.batches());
        let wanted_batch =
            select_baked_reverb_state(self.model.baked_state_key(), volume_origin, batches)
                .filter(|id| {
                    self.batch_retries
                        .get(id)
                        .is_none_or(|retry| retry.attempts < MAX_BATCH_ATTEMPTS && now >= retry.at)
                })
                .map(|id| (self.bake_generation, id));
        let sources = self.direct_sources();
        let Some(active) = self.active.as_mut() else {
            // Without a simulator the plan is kept until one exists.
            return now + REVERB_INTERVAL;
        };

        let mut changed = false;
        for key in plan.remove {
            if let Some(mesh) = active.meshes.remove(&key) {
                active.simulator.remove_mesh(mesh);
                changed = true;
            }
        }
        for (key, mesh) in plan.create {
            if mesh.triangles.is_empty() {
                continue;
            }
            match active.simulator.add_mesh(&mesh) {
                Ok(id) => {
                    active.meshes.insert(key, id);
                    changed = true;
                }
                Err(error) => log::warn!("акустическая форма не добавлена: {error}"),
            }
        }

        let mut scene_changed = changed || moved_origin;

        // A new source gets its direct path in this step instead of after the period: a
        // one-shot behind a wall is otherwise heard unoccluded until the next run.
        let sources_changed = sources
            .iter()
            .map(|source| (source.lane, source.lane_generation))
            .ne(active.sources.iter().copied());
        if sources_changed {
            let owners = sources
                .iter()
                .map(|source| (source.lane, source.lane_generation))
                .collect::<Vec<_>>();
            let lanes = owners.iter().map(|source| source.0).collect::<Vec<_>>();
            match active.simulator.set_sources(&lanes) {
                Ok(()) => active.sources = owners,
                Err(error) => log::warn!("источники акустики не созданы: {error}"),
            }
            changed = true;
        }
        let previous_batch = active.batch;
        if active.batch != wanted_batch {
            let data = wanted_batch.and_then(|(_, id)| {
                let baked = self.baked.as_ref()?;
                baked.batch(id).map(|batch| batch.data.as_slice())
            });
            match active.simulator.set_baked_probe_batch(data) {
                Ok(()) => {
                    active.batch = wanted_batch;
                    if let Some((_, id)) = wanted_batch {
                        self.batch_retries.remove(&id);
                    }
                }
                Err(error) => {
                    active.batch = None;
                    if let Some((_, id)) = wanted_batch {
                        let retry = self.batch_retries.entry(id).or_insert(BatchRetry {
                            attempts: 0,
                            at: now,
                        });
                        retry.at = now
                            + (BATCH_RETRY_DELAY * (1 << retry.attempts))
                                .min(MAX_BATCH_RETRY_DELAY);
                        retry.attempts += 1;
                    }
                    if !self.bake_warning_emitted {
                        self.bake_warning_emitted = true;
                        log::warn!(
                            "запечённая акустика не загружена: {error}; используется реальное время"
                        );
                    }
                }
            }
            changed = true;
        }
        if changed {
            active.simulator.commit();
        }
        // A refused batch that leaves real-time reverb in place changes nothing.
        let batch_changed = active.batch != previous_batch;
        scene_changed |= batch_changed;
        if scene_changed {
            self.epoch.scene_state = self.epoch.scene_state.wrapping_add(1);
            self.spatial.expire_reverb(self.epoch.scene_state);
        }
        // Moving geometry waits for the reverb period: a door would otherwise run it every step.
        if batch_changed || moved_origin {
            self.reverb_kept_since = self.epoch.scene_state;
            self.next_reverb = now;
        }

        let device_generation = active.simulator.device_generation();
        let jumps = sources
            .iter()
            .map(|source| (source.lane, source.emitter_generation))
            .collect::<Vec<_>>();
        if now >= self.next_direct
            || sources_changed
            || self.direct_epoch != self.epoch
            || self.direct_jumps != jumps
        {
            self.next_direct = now + DIRECT_INTERVAL;
            self.direct_epoch = self.epoch;
            self.direct_jumps = jumps;
            let positions = sources
                .iter()
                .filter(|source| {
                    active
                        .sources
                        .contains(&(source.lane, source.lane_generation))
                })
                .map(|source| (source.lane, offset_from(source.position, origin)))
                .collect::<Vec<_>>();
            self.results.clear();
            active
                .simulator
                .run_direct(listener, &positions, &mut self.results);
            for &(lane, params) in &self.results {
                if let Some(source) = sources.iter().find(|source| source.lane == lane) {
                    let tag = DirectTag {
                        lane_generation: source.lane_generation,
                        emitter_generation: source.emitter_generation,
                        listener: self.epoch,
                        device_generation,
                    };
                    self.spatial.publish_direct(lane, tag, params);
                }
            }
            self.spatial.accept_direct(self.epoch.scene_state);
        }
        let place = |epoch: ListenerEpoch| (epoch.scene, epoch.listener);
        if now >= self.next_reverb || place(self.reverb_epoch) != place(self.epoch) {
            self.next_reverb = now + REVERB_INTERVAL;
            self.reverb_epoch = self.epoch;
            if let Some((ir, num_channels, ir_size)) = active.simulator.run_reflections(listener) {
                self.serial += 1;
                self.spatial.publish_reverb(ReverbIr {
                    ir,
                    num_channels,
                    ir_size,
                    serial: self.serial,
                    device_generation,
                    epoch: self.epoch,
                });
            } else {
                // The previous IR has no replacement and must not outlive its period.
                self.reverb_kept_since = self.epoch.scene_state;
            }
            self.spatial.keep_reverb_since(self.reverb_kept_since);
        }
        self.next_direct.min(self.next_reverb)
    }

    /// Origin of the probe volume the listener is in. Overlapping volumes keep the current one.
    fn volume_origin(&self) -> Option<AcousticOrigin> {
        let mut origins = self
            .probes
            .iter()
            .zip(&self.probe_origins)
            .filter(|(probe, _)| probe.contains(self.listener.position))
            .map(|(_, origin)| *origin)
            .collect::<Vec<_>>();
        if origins.contains(&self.model.origin()) {
            return Some(self.model.origin());
        }
        origins.sort_unstable();
        origins.first().copied()
    }

    /// Probe batches fix the origin inside their volume. Elsewhere it stays until the listener
    /// leaves its reach, so walking along a sector border does not rebuild the scene.
    fn choose_origin(&self, volume_origin: Option<AcousticOrigin>) -> AcousticOrigin {
        let current = self.model.origin();
        volume_origin.unwrap_or_else(|| {
            if origin_reaches(current, self.listener.position) {
                current
            } else {
                self.listener.position.parts().0
            }
        })
    }

    /// Closest spatial lanes with a position. Generations and position are read under the lane
    /// lock, so they belong to one owner.
    fn direct_sources(&self) -> Vec<DirectSource> {
        let lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        let mut sources = lanes
            .spatial_lanes()
            .filter_map(|lane| {
                let emitter_generation = self.spatial.emitter_generation(lane);
                Some(DirectSource {
                    lane,
                    lane_generation: self.spatial.lane_generation(lane),
                    emitter_generation,
                    position: self.spatial.fresh_emitter(lane)?,
                })
            })
            .collect::<Vec<_>>();
        drop(lanes);
        let distance = |source: &DirectSource| {
            source
                .position
                .relative_to(self.listener.position)
                .iter()
                .map(|value| value * value)
                .sum::<f64>()
        };
        sources.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
        sources.truncate(MAX_DIRECT_SOURCES);
        sources.sort_by_key(|source| source.lane);
        sources
    }

    /// Releases every native object: meshes, sources and simulators.
    fn shutdown(&mut self) {
        if let Some(mut active) = self.active.take() {
            for mesh in active.meshes.drain().map(|(_, mesh)| mesh) {
                active.simulator.remove_mesh(mesh);
            }
        }
        self.retiring.clear();
    }
}

impl Drop for Simulation {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Runs the simulation loop until `commands` disconnects. Called after the output device has
/// stopped, the thread releases every remaining object on exit.
pub(crate) fn spawn(
    mut simulation: Simulation,
    commands: Receiver<AcousticCommand>,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("rve-acoustics".into())
        .spawn(move || {
            let mut next = Instant::now();
            'run: loop {
                let timeout = next.saturating_duration_since(Instant::now());
                let first = match commands.recv_timeout(timeout) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                for command in first.into_iter().chain(commands.try_iter()) {
                    if matches!(command, AcousticCommand::Stop) {
                        break 'run;
                    }
                    simulation.apply(command);
                }
                next = simulation.step(Instant::now());
            }
            drop(simulation);
        })
}

/// Group modes that scripts set by name; unknown names are kept for shapes that appear later.
pub(crate) fn group_key(instance: Option<String>, name: &str) -> AcousticGroupKey {
    AcousticGroupKey {
        instance,
        name: name.to_owned(),
    }
}

#[cfg(test)]
mod tests;
