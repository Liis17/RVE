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
    AcousticBakeInputs, AcousticBakeProbeVolume, AcousticBakeSettings, AcousticBakeStateKey,
    BakedAcoustics, select_baked_reverb_state,
};
use crate::acoustic_scene::{
    AcousticGroupKey, AcousticGroupMode, AcousticModel, AcousticShapeInstance, MeshData, MeshKey,
};
use crate::mixer::{DirectTag, Listener, Spatial};
use engine_scene::AcousticMaterialAsset;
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

/// Simulation backend owned by `rve-acoustics`. Implementations create, change and release
/// their native objects only from these calls.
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
    BakedDataPath(Option<std::path::PathBuf>),
    GroupMode(AcousticGroupKey, AcousticGroupMode),
    /// A spatial voice started: wakes the thread so its direct path runs without waiting for
    /// the next period.
    SourceStarted,
    /// The world was replaced: its handles mean other objects, so every group mode is
    /// forgotten, and materials are read again, so edited `.rveacoustic` files apply.
    WorldReplaced,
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
    baked_key: Option<AcousticBakeStateKey>,
}

/// Simulation state; [`Self::step`] is one iteration of the `rve-acoustics` loop.
pub(crate) struct Simulation {
    model: AcousticModel,
    factory: SimulatorFactory,
    materials: MaterialLoader,
    material_cache: HashMap<String, AcousticMaterialAsset>,
    probes: Vec<AcousticBakeProbeVolume>,
    geometry_snapshot: Option<(Vec<AcousticShapeInstance>, Vec<AcousticBakeProbeVolume>)>,
    geometry_unchanged: bool,
    geometry_ready: bool,
    force_baked_refresh: bool,
    bake_path: Option<std::path::PathBuf>,
    bake_bytes: Option<Vec<u8>>,
    baked: Option<BakedAcoustics>,
    bake_warning_emitted: bool,
    failed_baked_keys: std::collections::HashSet<AcousticBakeStateKey>,
    active: Option<Active>,
    /// Simulators replaced by a device change, with the first serial their successor may
    /// publish: they are released once the callback acknowledges that serial.
    retiring: Vec<(Box<dyn AcousticSimulator>, u64)>,
    spatial: Arc<Spatial>,
    lanes: Arc<Mutex<Lanes>>,
    listener: Listener,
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
            geometry_snapshot: None,
            geometry_unchanged: true,
            geometry_ready: false,
            force_baked_refresh: false,
            bake_path: None,
            bake_bytes: None,
            baked: None,
            bake_warning_emitted: false,
            failed_baked_keys: std::collections::HashSet::new(),
            active: None,
            retiring: Vec::new(),
            spatial,
            lanes,
            listener: ([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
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
            AcousticCommand::BakedDataPath(path) => self.set_bake_path(path),
            AcousticCommand::GroupMode(key, mode) => self.model.set_group_mode(key, mode),
            AcousticCommand::WorldReplaced => {
                self.model.clear_group_modes();
                self.material_cache.clear();
                self.probes.clear();
                self.geometry_snapshot = None;
                self.geometry_unchanged = true;
                self.geometry_ready = false;
                self.bake_path = None;
                self.bake_bytes = None;
                self.baked = None;
                self.bake_warning_emitted = false;
                self.failed_baked_keys.clear();
                self.force_baked_refresh = true;
            }
            AcousticCommand::SourceStarted => {}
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
        let probes = probes.unwrap_or_else(|| self.probes.clone());
        if self
            .geometry_snapshot
            .as_ref()
            .is_some_and(|(previous_shapes, previous_probes)| {
                previous_shapes != &shapes || previous_probes != &probes
            })
        {
            self.geometry_unchanged = false;
        }
        self.geometry_snapshot = Some((shapes.clone(), probes.clone()));
        self.probes = probes;
        self.geometry_ready = true;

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
        self.refresh_baked();
    }

    fn set_bake_path(&mut self, path: Option<std::path::PathBuf>) {
        self.force_baked_refresh = true;
        self.bake_path = path;
        self.bake_bytes = None;
        self.baked = None;
        let Some(path) = self.bake_path.as_ref() else {
            return;
        };
        match std::fs::read(path) {
            Ok(bytes) => self.bake_bytes = Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                self.warn_bake_once(format!("failed to read {}: {error}", path.display()));
                return;
            }
        }
        self.refresh_baked();
    }

    fn refresh_baked(&mut self) {
        self.baked = None;
        if !self.geometry_ready {
            return;
        }
        let Some(bytes) = self.bake_bytes.as_ref() else {
            return;
        };
        let inputs = AcousticBakeInputs::from_resolved(
            self.model.bake_shapes(),
            self.probes.clone(),
            AcousticBakeSettings {
                acoustic_group_margin: self.model.margin(),
            },
        );
        match BakedAcoustics::decode(bytes, inputs.input_hash()) {
            Ok(baked) => self.baked = Some(baked),
            Err(error) => self.warn_bake_once(error),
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
                    baked_key: None,
                });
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
        if let Some(listener) = self.spatial.listener() {
            self.listener = listener;
        }
        self.model.set_listener(self.listener.0);
        if self.active.is_none() {
            // Without a simulator the plan is kept until one exists.
            return now + REVERB_INTERVAL;
        }
        let plan = self.model.plan();
        let batches = self.baked.as_ref().map_or(&[][..], |baked| baked.batches());
        let baked_state = select_baked_reverb_state(
            self.model.baked_state_key(),
            self.probes
                .iter()
                .any(|probe| probe.contains(self.listener.0)),
            self.geometry_unchanged,
            batches,
            &self.failed_baked_keys,
        );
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

        // A new source gets its direct path in this step instead of after the period: a
        // one-shot behind a wall is otherwise heard unoccluded until the next run.
        let sources_changed = sources
            .iter()
            .map(|source| (source.0, source.1))
            .ne(active.sources.iter().copied());
        if sources_changed {
            let owners = sources
                .iter()
                .map(|source| (source.0, source.1))
                .collect::<Vec<_>>();
            let lanes = owners.iter().map(|source| source.0).collect::<Vec<_>>();
            match active.simulator.set_sources(&lanes) {
                Ok(()) => active.sources = owners,
                Err(error) => log::warn!("источники акустики не созданы: {error}"),
            }
            changed = true;
        }
        if active.baked_key != baked_state || self.force_baked_refresh {
            let serialized_batch = baked_state.and_then(|key| {
                self.baked
                    .as_ref()
                    .and_then(|baked| baked.batch(key))
                    .map(|batch| batch.data.as_slice())
            });
            match active.simulator.set_baked_probe_batch(serialized_batch) {
                Ok(()) => {
                    active.baked_key = baked_state;
                    self.force_baked_refresh = false;
                }
                Err(error) => {
                    active.baked_key = None;
                    if let Some(key) = baked_state {
                        self.failed_baked_keys.insert(key);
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

        let device_generation = active.simulator.device_generation();
        if now >= self.next_direct || sources_changed {
            self.next_direct = now + DIRECT_INTERVAL;
            let positions = sources
                .iter()
                .filter(|source| active.sources.contains(&(source.0, source.1)))
                .map(|source| (source.0, source.2))
                .collect::<Vec<_>>();
            self.results.clear();
            active
                .simulator
                .run_direct(self.listener, &positions, &mut self.results);
            for &(lane, params) in &self.results {
                if let Some(&(_, lane_generation, _)) =
                    sources.iter().find(|source| source.0 == lane)
                {
                    let tag = DirectTag {
                        lane_generation,
                        device_generation,
                    };
                    self.spatial.publish_direct(lane, tag, params);
                }
            }
        }
        if now >= self.next_reverb {
            self.next_reverb = now + REVERB_INTERVAL;
            if let Some((ir, num_channels, ir_size)) =
                active.simulator.run_reflections(self.listener)
            {
                self.serial += 1;
                self.spatial.publish_reverb(ReverbIr {
                    ir,
                    num_channels,
                    ir_size,
                    serial: self.serial,
                    device_generation,
                });
            }
        }
        self.next_direct.min(self.next_reverb)
    }

    /// Closest spatial lanes with a position: `(lane, lane generation, position)`.
    /// Generation and position are read under the lane lock, so they belong to one owner.
    fn direct_sources(&self) -> Vec<(usize, u32, [f32; 3])> {
        let lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        let listener = self.listener.0;
        let mut sources = lanes
            .spatial_lanes()
            .filter_map(|lane| {
                let position = self.spatial.fresh_emitter(lane)?;
                Some((lane, self.spatial.lane_generation(lane), position))
            })
            .collect::<Vec<_>>();
        drop(lanes);
        let distance = |position: [f32; 3]| {
            (0..3)
                .map(|axis| (position[axis] - listener[axis]).powi(2))
                .sum::<f32>()
        };
        sources.sort_by(|a, b| distance(a.2).total_cmp(&distance(b.2)));
        sources.truncate(MAX_DIRECT_SOURCES);
        sources.sort_by_key(|source| source.0);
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
pub(crate) fn group_key(
    instance: Option<engine_scene::ObjectHandle>,
    name: &str,
) -> AcousticGroupKey {
    AcousticGroupKey {
        instance,
        name: name.to_owned(),
    }
}

#[cfg(test)]
mod tests;
