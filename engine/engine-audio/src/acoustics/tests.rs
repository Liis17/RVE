use super::*;
use crate::acoustic_bake::BakedProbeBatch;
use crate::acoustic_scene::AcousticPlacement;
use crate::acoustic_scene::tests::{placed, shape};
use crate::mixer::tests::{render_reverb, reverb_mixer_with};
use engine_scene::{AcousticProbesComponent, AcousticShapeRole, ObjectHandle, VoiceId};

#[derive(Clone, Debug, PartialEq)]
enum SimEvent {
    AddMesh(u64),
    RemoveMesh(u64),
    Sources(Vec<usize>),
    Commit,
    RunBegin,
    RunEnd,
    Reflections,
}

#[derive(Default)]
struct Journal {
    events: Vec<SimEvent>,
    meshes: (usize, usize),
    sources: (usize, usize),
    simulators: (usize, usize),
}

type Hook = Box<dyn FnMut() + Send>;

struct TestSimulator {
    generation: u64,
    journal: Arc<Mutex<Journal>>,
    next_mesh: u64,
    sources: Vec<usize>,
    occlusion: f32,
    during_run: Option<Hook>,
    world: Arc<Mutex<SimWorld>>,
}

/// What the simulator was last told, in its local coordinates, and the failures to inject.
#[derive(Default)]
struct SimWorld {
    meshes: HashMap<u64, MeshData>,
    listener: [f32; 3],
    sources: Vec<(usize, [f32; 3])>,
    batch: Option<Vec<u8>>,
    batch_loads: usize,
    batch_failures: usize,
    /// Reflection runs return no IR.
    silent: bool,
}

impl AcousticSimulator for TestSimulator {
    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn add_mesh(&mut self, mesh: &MeshData) -> Result<u64, String> {
        self.next_mesh += 1;
        let mut world = self.world.lock().unwrap();
        world.meshes.insert(self.next_mesh, mesh.clone());
        let mut journal = self.journal.lock().unwrap();
        journal.meshes.0 += 1;
        journal.events.push(SimEvent::AddMesh(self.next_mesh));
        Ok(self.next_mesh)
    }

    fn remove_mesh(&mut self, mesh: u64) {
        self.world.lock().unwrap().meshes.remove(&mesh);
        let mut journal = self.journal.lock().unwrap();
        journal.meshes.1 += 1;
        journal.events.push(SimEvent::RemoveMesh(mesh));
    }

    fn set_sources(&mut self, lanes: &[usize]) -> Result<(), String> {
        let mut journal = self.journal.lock().unwrap();
        let added = lanes
            .iter()
            .filter(|lane| !self.sources.contains(lane))
            .count();
        let removed = self
            .sources
            .iter()
            .filter(|lane| !lanes.contains(lane))
            .count();
        journal.sources.0 += added;
        journal.sources.1 += removed;
        journal.events.push(SimEvent::Sources(lanes.to_vec()));
        self.sources = lanes.to_vec();
        Ok(())
    }

    fn set_baked_probe_batch(&mut self, batch: Option<&[u8]>) -> Result<(), String> {
        let mut world = self.world.lock().unwrap();
        world.batch = None;
        world.batch_loads += 1;
        if batch.is_some() && world.batch_failures > 0 {
            world.batch_failures -= 1;
            return Err("refused".to_owned());
        }
        world.batch = batch.map(<[u8]>::to_vec);
        Ok(())
    }

    fn commit(&mut self) {
        self.journal.lock().unwrap().events.push(SimEvent::Commit);
    }

    fn run_direct(
        &mut self,
        listener: Listener,
        sources: &[(usize, [f32; 3])],
        results: &mut Vec<(usize, DirectParams)>,
    ) {
        {
            let mut world = self.world.lock().unwrap();
            world.listener = listener.0;
            world.sources = sources.to_vec();
        }
        self.journal.lock().unwrap().events.push(SimEvent::RunBegin);
        if let Some(hook) = self.during_run.as_mut() {
            hook();
        }
        for &(lane, _) in sources {
            results.push((
                lane,
                DirectParams {
                    occlusion: self.occlusion,
                    transmission: [0.0; 3],
                    air_absorption: [1.0; 3],
                },
            ));
        }
        self.journal.lock().unwrap().events.push(SimEvent::RunEnd);
    }

    fn run_reflections(&mut self, _listener: Listener) -> Option<(usize, i32, i32)> {
        self.journal
            .lock()
            .unwrap()
            .events
            .push(SimEvent::Reflections);
        let silent = self.world.lock().unwrap().silent;
        (!silent).then_some((0x1000 + self.generation as usize, 4, 48_000))
    }
}

impl Drop for TestSimulator {
    fn drop(&mut self) {
        let mut journal = self.journal.lock().unwrap();
        journal.sources.1 += self.sources.len();
        journal.simulators.1 += 1;
    }
}

struct Fixture {
    simulation: Simulation,
    journal: Arc<Mutex<Journal>>,
    spatial: Arc<Spatial>,
    lanes: Arc<Mutex<Lanes>>,
    hooks: Arc<Mutex<Vec<Hook>>>,
    world: Arc<Mutex<SimWorld>>,
    now: Instant,
}

fn fixture(occlusion: f32) -> Fixture {
    let journal = Arc::new(Mutex::new(Journal::default()));
    let spatial = Arc::new(Spatial::new());
    spatial.set_listener([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    let lanes = Arc::new(Mutex::new(Lanes::default()));
    let hooks: Arc<Mutex<Vec<Hook>>> = Arc::default();
    let factory_journal = Arc::clone(&journal);
    let factory_hooks = Arc::clone(&hooks);
    let world: Arc<Mutex<SimWorld>> = Arc::default();
    let factory_world = Arc::clone(&world);
    let factory: SimulatorFactory = Box::new(move |_rate, generation| {
        factory_journal.lock().unwrap().simulators.0 += 1;
        Ok(Box::new(TestSimulator {
            generation,
            journal: Arc::clone(&factory_journal),
            next_mesh: generation * 1000,
            sources: Vec::new(),
            occlusion,
            during_run: factory_hooks.lock().unwrap().pop(),
            world: Arc::clone(&factory_world),
        }) as Box<dyn AcousticSimulator>)
    });
    let now = Instant::now();
    let simulation = Simulation::new(
        2.0,
        factory,
        Box::new(|_| Ok(AcousticMaterialAsset::default())),
        Arc::clone(&spatial),
        Arc::clone(&lanes),
        now,
    );
    Fixture {
        simulation,
        journal,
        spatial,
        lanes,
        hooks,
        world,
        now,
    }
}

impl Fixture {
    fn events(&self) -> Vec<SimEvent> {
        std::mem::take(&mut self.journal.lock().unwrap().events)
    }

    /// Advances past both run periods and steps once.
    fn step(&mut self) {
        self.now += REVERB_INTERVAL;
        self.simulation.step(self.now);
    }

    fn house(&self) -> Vec<AcousticShapeInstance> {
        vec![
            shape(1, None, "house", Some(AcousticShapeRole::Detail), [0.0; 3]),
            shape(2, None, "house", Some(AcousticShapeRole::Proxy), [0.0; 3]),
        ]
    }
}

/// Mesh, source and commit events never fall between the start and end of a run.
fn assert_changes_only_between_runs(events: &[SimEvent]) {
    let mut running = false;
    for event in events {
        match event {
            SimEvent::RunBegin => running = true,
            SimEvent::RunEnd => running = false,
            SimEvent::Reflections => assert!(!running),
            other => assert!(!running, "{other:?} happened during a run"),
        }
    }
}

#[test]
fn group_mode_change_swaps_meshes_and_commits_only_between_runs() {
    let mut fixture = fixture(1.0);
    let (sender, receiver) = flume::unbounded();
    let mut sent = false;
    fixture.hooks.lock().unwrap().push(Box::new(move || {
        if !sent {
            sent = true;
            sender
                .send(AcousticCommand::GroupMode(
                    group_key(None, "house"),
                    AcousticGroupMode::Detail,
                ))
                .unwrap();
        }
    }));
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let house = fixture.house();
    fixture.simulation.apply(AcousticCommand::Shapes(house));
    fixture
        .spatial
        .set_listener([50.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    fixture.step();
    let first = fixture.events();
    assert_eq!(
        first[..3],
        [
            SimEvent::AddMesh(1001),
            SimEvent::Commit,
            SimEvent::RunBegin
        ]
    );

    // The mode change arrived during the run; it is applied in the next step, before running.
    for command in receiver.try_iter() {
        fixture.simulation.apply(command);
    }
    fixture.step();
    let second = fixture.events();
    assert_eq!(
        second[..4],
        [
            SimEvent::RemoveMesh(1001),
            SimEvent::AddMesh(1002),
            SimEvent::Commit,
            SimEvent::RunBegin,
        ]
    );
    assert_changes_only_between_runs(&first);
    assert_changes_only_between_runs(&second);

    fixture.simulation.apply(AcousticCommand::GroupMode(
        group_key(None, "house"),
        AcousticGroupMode::Off,
    ));
    fixture.step();
    assert_eq!(
        fixture.events()[..3],
        [
            SimEvent::RemoveMesh(1002),
            SimEvent::Commit,
            SimEvent::RunBegin
        ]
    );
}

#[test]
fn moved_shape_rebuilds_its_group_mesh_between_runs() {
    let mut fixture = fixture(1.0);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let mut house = fixture.house();
    let mut other = shape(
        3,
        Some(7),
        "house",
        Some(AcousticShapeRole::Proxy),
        [90.0, 0.0, 0.0],
    );
    house.push(other.clone());
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(house.clone()));
    fixture
        .spatial
        .set_listener([50.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);
    fixture.step();
    let _ = fixture.events();

    house[1].placement = placed([0.0, 1.0, 0.0]);
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(house.clone()));
    fixture.step();
    let events = fixture.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SimEvent::AddMesh(_) | SimEvent::RemoveMesh(_)))
            .count(),
        2,
        "only the moved group's proxy mesh is rebuilt: {events:?}"
    );
    assert_changes_only_between_runs(&events);
    other.placement = placed([91.0, 0.0, 0.0]);
    assert_ne!(house[2], other);
}

#[test]
fn occlusion_is_published_with_the_voice_lane_and_device_tag() {
    let mut fixture = fixture(0.25);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 3,
    });
    let voice = VoiceId::allocate();
    let lane = fixture.lanes.lock().unwrap().allocate(voice, true).unwrap();
    fixture.spatial.renew_lane(lane);
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -5.0]);
    fixture.step();
    let events = fixture.events();
    assert!(events.contains(&SimEvent::Sources(vec![lane])));

    let (tag, params) = fixture.spatial.direct(lane).unwrap();
    assert_eq!(
        tag,
        DirectTag {
            lane_generation: fixture.spatial.lane_generation(lane),
            device_generation: 3,
            ..DirectTag::default()
        }
    );
    assert_eq!(params.occlusion, 0.25);
    let reverb = fixture.spatial.reverb().unwrap();
    assert_eq!(reverb.device_generation, 3);
    assert_eq!((reverb.num_channels, reverb.ir_size), (4, 48_000));
}

#[test]
fn direct_sources_skip_2d_lanes_and_spatial_lanes_without_a_fresh_position() {
    let mut fixture = fixture(0.5);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let mut lanes = fixture.lanes.lock().unwrap();
    let flat = lanes.allocate(VoiceId::allocate(), false).unwrap();
    let unplaced = lanes.allocate(VoiceId::allocate(), true).unwrap();
    let placed = lanes.allocate(VoiceId::allocate(), true).unwrap();
    drop(lanes);
    for lane in [flat, unplaced, placed] {
        // Every slot still holds a position from a previous owner.
        fixture.spatial.set_emitter(lane, [0.0, 0.0, -1.0]);
        fixture.spatial.renew_lane(lane);
    }
    fixture.spatial.set_emitter(flat, [0.0, 0.0, -2.0]);
    fixture.spatial.set_emitter(placed, [0.0, 0.0, -3.0]);
    fixture.step();
    assert!(fixture.events().contains(&SimEvent::Sources(vec![placed])));
    // Device generation 0: nothing was ever published for these lanes.
    assert_eq!(fixture.spatial.direct(flat).unwrap().0.device_generation, 0);
    assert_eq!(
        fixture
            .spatial
            .direct(unplaced)
            .unwrap()
            .0
            .device_generation,
        0
    );
    assert_eq!(
        fixture.spatial.direct(placed).unwrap().0.device_generation,
        1
    );
}

#[test]
fn a_new_source_gets_its_direct_path_before_the_period_ends() {
    let mut fixture = fixture(0.5);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    fixture.step();
    let lane = fixture
        .lanes
        .lock()
        .unwrap()
        .allocate(VoiceId::allocate(), true)
        .unwrap();
    fixture.spatial.renew_lane(lane);
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -3.0]);
    // One millisecond later, far inside the direct period.
    fixture
        .simulation
        .step(fixture.now + Duration::from_millis(1));
    assert_eq!(fixture.spatial.direct(lane).unwrap().0.device_generation, 1);
}

#[test]
fn a_reused_lane_gets_a_new_direct_result_without_waiting_for_the_period() {
    let mut fixture = fixture(0.25);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let old_owner = VoiceId::allocate();
    let lane = fixture
        .lanes
        .lock()
        .unwrap()
        .allocate(old_owner, true)
        .unwrap();
    fixture.spatial.renew_lane(lane);
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -3.0]);
    fixture.step();
    let old_tag = fixture.spatial.direct(lane).unwrap().0;

    let new_owner = VoiceId::allocate();
    {
        let mut lanes = fixture.lanes.lock().unwrap();
        assert_eq!(lanes.release(old_owner), Some(lane));
        assert_eq!(lanes.allocate(new_owner, true).unwrap(), lane);
    }
    fixture.spatial.renew_lane(lane);
    fixture.spatial.set_emitter(lane, [1.0, 0.0, -3.0]);
    fixture.simulation.apply(AcousticCommand::SourceStarted);
    fixture
        .simulation
        .step(fixture.now + Duration::from_millis(1));

    let (new_tag, params) = fixture.spatial.direct(lane).unwrap();
    assert_ne!(new_tag.lane_generation, old_tag.lane_generation);
    assert_eq!(
        new_tag.lane_generation,
        fixture.spatial.lane_generation(lane)
    );
    assert_eq!(new_tag.device_generation, 1);
    assert_eq!(params.occlusion, 0.25);
    assert!(fixture.events().contains(&SimEvent::Sources(vec![lane])));
}

#[test]
fn failed_and_edited_materials_are_read_again() {
    let mut fixture = fixture(1.0);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let file: Arc<Mutex<Result<AcousticMaterialAsset, String>>> =
        Arc::new(Mutex::new(Err("not found".to_owned())));
    let reads = Arc::new(Mutex::new(0));
    let (loader_file, loader_reads) = (Arc::clone(&file), Arc::clone(&reads));
    fixture.simulation.materials = Box::new(move |_| {
        *loader_reads.lock().unwrap() += 1;
        loader_file.lock().unwrap().clone()
    });
    let walls = |x: f32| {
        let mut wall = shape(1, None, "", None, [x, 0.0, 0.0]);
        wall.shape.material =
            Some(engine_files::VirtualPath::parse("materials/brick.rveacoustic").unwrap());
        vec![wall]
    };
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(walls(0.0)));
    fixture.step();
    // A failed read is not cached: the next shape change reads the file again.
    *file.lock().unwrap() = Ok(AcousticMaterialAsset::default());
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(walls(1.0)));
    assert_eq!(*reads.lock().unwrap(), 2);
    fixture.step();
    let _ = fixture.events();

    // An edited file applies after the world is replaced, even with unchanged shapes.
    let edited = AcousticMaterialAsset {
        absorption: [0.9; 3],
        ..AcousticMaterialAsset::default()
    };
    *file.lock().unwrap() = Ok(edited);
    fixture.simulation.apply(AcousticCommand::WorldReplaced(1));
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(walls(1.0)));
    assert_eq!(*reads.lock().unwrap(), 3);
    fixture.step();
    assert!(
        fixture
            .events()
            .iter()
            .any(|event| matches!(event, SimEvent::AddMesh(_))),
        "the wall is rebuilt with the edited material"
    );
}

#[test]
fn scene_replacement_device_change_and_shutdown_release_every_object() {
    let mut fixture = fixture(1.0);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let voice = VoiceId::allocate();
    let lane = fixture.lanes.lock().unwrap().allocate(voice, true).unwrap();
    fixture.spatial.set_emitter(lane, [1.0, 0.0, 0.0]);
    let house = fixture.house();
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(house.clone()));
    fixture.step();
    let first_ir = fixture.spatial.reverb().unwrap();
    fixture.spatial.acknowledge_reverb(first_ir.serial);

    // Scene replacement without shapes releases the scene's meshes.
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(Vec::new()));
    fixture.step();
    {
        let journal = fixture.journal.lock().unwrap();
        assert_eq!(journal.meshes.0, journal.meshes.1);
    }

    // A new device rate creates a new simulator; the old one, whose IR the callback still
    // uses, stays alive until the callback switches to an IR from the new one.
    fixture.simulation.apply(AcousticCommand::Shapes(house));
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 44_100,
        generation: 2,
    });
    fixture.step();
    fixture.step();
    assert_eq!(fixture.journal.lock().unwrap().simulators, (2, 0));
    let second_ir = fixture.spatial.reverb().unwrap();
    assert_eq!(second_ir.device_generation, 2);
    fixture.spatial.acknowledge_reverb(second_ir.serial);
    fixture.step();
    assert_eq!(fixture.journal.lock().unwrap().simulators, (2, 1));

    drop(fixture.simulation);
    let journal = fixture.journal.lock().unwrap();
    assert_eq!(journal.simulators, (2, 2));
    assert_eq!(journal.meshes.0, journal.meshes.1);
    assert_eq!(journal.sources.0, journal.sources.1);
    assert!(journal.meshes.0 >= 2 && journal.sources.0 >= 2);
}

#[test]
fn stopping_the_thread_releases_its_simulator() {
    let fixture = fixture(1.0);
    let (sender, receiver) = flume::unbounded();
    sender
        .send(AcousticCommand::Device {
            sample_rate: 48_000,
            generation: 1,
        })
        .unwrap();
    sender
        .send(AcousticCommand::Shapes(fixture.house()))
        .unwrap();
    let thread = spawn(fixture.simulation, receiver).unwrap();
    while fixture.spatial.reverb().is_none() {
        std::thread::yield_now();
    }
    drop(sender);
    thread.join().unwrap();
    let journal = fixture.journal.lock().unwrap();
    assert_eq!(journal.simulators, (1, 1));
    assert_eq!(journal.meshes.0, journal.meshes.1);
}

const FAR: [i32; 3] = [9_765, 0, -9_766];

fn position(sector: [i32; 3], offset: [f64; 3]) -> WorldPosition {
    origin_position(sector).translated(offset).unwrap()
}

fn wall_at(position: WorldPosition) -> AcousticShapeInstance {
    let mut wall = shape(1, None, "", None, [0.0; 3]);
    wall.placement.position = position;
    wall
}

fn probes_at(position: WorldPosition) -> AcousticBakeProbeVolume {
    AcousticBakeProbeVolume {
        object: ObjectHandle::from_abi(9).unwrap(),
        component: AcousticProbesComponent {
            half_extents: [10.0; 3],
            spacing: 1.0,
            height: 1.5,
        },
        placement: AcousticPlacement {
            position,
            ..placed([0.0; 3])
        },
    }
}

impl Fixture {
    fn open(&mut self) {
        self.simulation.apply(AcousticCommand::Device {
            sample_rate: 48_000,
            generation: 1,
        });
    }

    fn source(&self) -> usize {
        let lane = self
            .lanes
            .lock()
            .unwrap()
            .allocate(VoiceId::allocate(), true)
            .unwrap();
        self.spatial.renew_lane(lane);
        lane
    }

    fn listen(&self, position: WorldPosition) {
        self.spatial.set_listener_at(WorldListener {
            position,
            right: [1.0, 0.0, 0.0],
            forward: [0.0, 0.0, -1.0],
        });
    }

    /// The tag the callback would accept now.
    fn current_tag(&self, lane: usize) -> DirectTag {
        DirectTag {
            lane_generation: self.spatial.lane_generation(lane),
            emitter_generation: self.spatial.emitter_generation(lane),
            listener: self.spatial.direct_epoch(),
            device_generation: 1,
        }
    }

    /// Bake for the current shapes and probes, with `data` in every batch.
    fn bake(&self, data: u8) -> Vec<u8> {
        let model = &self.simulation.model;
        let inputs = AcousticBakeInputs::from_resolved(
            model.bake_shapes(),
            self.simulation.probes.clone(),
            AcousticBakeSettings {
                acoustic_group_margin: model.margin(),
            },
        );
        let batches = vec![BakedProbeBatch {
            state_key: model.baked_state_key().unwrap(),
            origin: self.simulation.probe_origins[0],
            data: vec![data],
        }];
        BakedAcoustics::new(inputs.input_hash(), batches)
            .unwrap()
            .encode()
            .unwrap()
    }
}

/// Centre of the only mesh relative to the listener, as Steam Audio sees them.
fn mesh_offset(world: &SimWorld) -> [f64; 3] {
    let mesh = world.meshes.values().next().unwrap();
    std::array::from_fn(|axis| {
        let (min, max) = mesh
            .vertices
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), vertex| {
                (min.min(vertex[axis]), max.max(vertex[axis]))
            });
        (f64::from(min) + f64::from(max)) * 0.5 - f64::from(world.listener[axis])
    })
}

#[test]
fn a_listener_source_and_wall_moving_together_keep_their_offsets_across_origins() {
    for sector in [[0; 3], FAR] {
        let mut fixture = fixture(0.5);
        fixture.open();
        let lane = fixture.source();
        let mut origins = std::collections::HashSet::new();
        // Starts inside the sector and leaves the first origin's reach.
        for step in 0..30 {
            let listener = position(sector, [f64::from(step) * 50.01, 1.7, 0.0]);
            let source = listener.translated([0.0, 0.0, -4.01]).unwrap();
            fixture.listen(listener);
            fixture.spatial.set_emitter_at(lane, source);
            let wall = wall_at(listener.translated([0.0, 0.0, -2.01]).unwrap());
            fixture
                .simulation
                .apply(AcousticCommand::Shapes(vec![wall]));
            fixture.step();

            let world = fixture.world.lock().unwrap();
            assert_eq!(world.meshes.len(), 1);
            let wall = mesh_offset(&world);
            let source: [f64; 3] = std::array::from_fn(|axis| {
                f64::from(world.sources[0].1[axis]) - f64::from(world.listener[axis])
            });
            for (actual, expected) in wall
                .into_iter()
                .chain(source)
                .zip([0.0, 0.0, -2.01, 0.0, 0.0, -4.01])
            {
                assert!((actual - expected).abs() < 1e-3, "{actual} {expected}");
            }
            assert!(world.listener.iter().all(|value| value.abs() <= 1024.0));
            origins.insert(fixture.simulation.model.origin());
        }
        assert_eq!(origins.len(), 2, "a new origin after 1024 m: {origins:?}");
        assert_changes_only_between_runs(&fixture.events());
    }
}

#[test]
fn walking_along_a_sector_border_does_not_rebuild_a_static_scene() {
    let mut fixture = fixture(1.0);
    fixture.open();
    fixture.listen(position(FAR, [510.0, 0.0, 0.0]));
    let wall = wall_at(position(FAR, [512.0, 0.0, 3.0]));
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(vec![wall]));
    for step in 0..10 {
        fixture.listen(position(FAR, [510.0 + f64::from(step % 2) * 5.0, 0.0, 0.0]));
        fixture.step();
    }
    assert_eq!(fixture.journal.lock().unwrap().meshes, (1, 0));
}

#[test]
fn a_result_computed_before_a_jump_is_tagged_as_stale_and_replaced_at_once() {
    let mut fixture = fixture(0.5);
    let spatial = Arc::clone(&fixture.spatial);
    let mut jumped = false;
    // The source and the listener teleport while the simulation runs.
    fixture.hooks.lock().unwrap().push(Box::new(move || {
        if !std::mem::replace(&mut jumped, true) {
            spatial.set_emitter_at(0, position(FAR, [2.0, 0.0, 0.0]));
            spatial.set_listener_at(WorldListener {
                position: position(FAR, [0.0; 3]),
                right: [1.0, 0.0, 0.0],
                forward: [0.0, 0.0, -1.0],
            });
        }
    }));
    fixture.open();
    let lane = fixture.source();
    assert_eq!(lane, 0);
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -2.0]);
    fixture.step();
    let current = fixture.current_tag(lane);
    assert_ne!(fixture.spatial.direct(lane).unwrap().0, current);
    let late = fixture.spatial.reverb().unwrap();
    assert_ne!(late.epoch, current.listener);

    // One millisecond later, far inside both periods.
    fixture
        .simulation
        .step(fixture.now + Duration::from_millis(1));
    let accepted = fixture.current_tag(lane);
    assert_eq!(accepted.listener.listener, current.listener.listener);
    assert_eq!(fixture.spatial.direct(lane).unwrap().0, accepted);
    let fresh = fixture.spatial.reverb().unwrap();
    assert_eq!(fresh.epoch, fixture.spatial.reverb_epoch());
    assert!(fresh.serial > late.serial);
    assert_eq!(
        fixture.world.lock().unwrap().sources,
        [(lane, [2.0, 0.0, 0.0])]
    );
}

#[test]
fn a_replaced_world_is_not_simulated_with_the_old_geometry() {
    let mut fixture = fixture(0.5);
    fixture.open();
    let lane = fixture.source();
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -2.0]);
    let wall = wall_at(position([0; 3], [0.0, 0.0, -1.0]));
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(vec![wall.clone()]));
    fixture.step();
    let old = fixture.spatial.direct(lane).unwrap().0;
    let _ = fixture.events();

    let generation = fixture.spatial.replace_scene();
    // The callback rejects the old world's results even before the thread sees the command.
    assert_ne!(old, fixture.current_tag(lane));
    fixture
        .simulation
        .apply(AcousticCommand::WorldReplaced(generation));
    fixture.step();
    assert_eq!(fixture.events(), []);
    // The same shape at the same handle: results still belong to the new world.
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(vec![wall]));
    fixture.step();
    assert_eq!(
        fixture.spatial.direct(lane).unwrap().0,
        fixture.current_tag(lane)
    );
}

#[test]
fn a_bake_is_used_in_its_volume_only_while_the_geometry_matches() {
    let mut fixture = fixture(1.0);
    fixture.open();
    // The volume stands across the border from the wall and the listener.
    let volume = position(FAR, [514.0, 0.0, 0.0]);
    let volume_origin = [FAR[0] + 1, FAR[1], FAR[2]];
    let wall = |x: f64| vec![wall_at(position(FAR, [x, 0.0, 0.0]))];
    let geometry = |x: f64| AcousticCommand::Geometry {
        shapes: wall(x),
        probes: vec![probes_at(volume)],
    };
    fixture.listen(position(FAR, [510.0, 0.0, 0.0]));
    fixture.simulation.apply(geometry(500.0));
    let bake = fixture.bake(1);
    fixture.simulation.apply(AcousticCommand::BakedData(bake));
    fixture.step();
    let batch = |fixture: &Fixture| fixture.world.lock().unwrap().batch.clone();
    assert_eq!(batch(&fixture), Some(vec![1]));
    assert_eq!(fixture.simulation.model.origin(), volume_origin);

    // A centimeter that f32 world coordinates cannot show at this distance.
    fixture.simulation.apply(geometry(500.01));
    fixture.step();
    assert_eq!(batch(&fixture), None);
    // The door returned to the baked place.
    fixture.simulation.apply(geometry(500.0));
    fixture.step();
    assert_eq!(batch(&fixture), Some(vec![1]));

    // A new file with the same key and origin replaces the loaded batch.
    let bake = fixture.bake(2);
    fixture.simulation.apply(AcousticCommand::BakedData(bake));
    fixture.step();
    assert_eq!(batch(&fixture), Some(vec![2]));

    fixture.listen(position(FAR, [480.0, 0.0, 0.0]));
    fixture.step();
    assert_eq!(batch(&fixture), None, "the listener left the volume");
}

#[test]
fn every_change_of_the_simulated_scene_replaces_its_results() {
    let mut fixture = fixture(1.0);
    fixture.open();
    let lane = fixture.source();
    // The edge of the volume is at 10 m; the wall and the listener never jump.
    let geometry = |x: f64| AcousticCommand::Geometry {
        shapes: vec![wall_at(position([0; 3], [x, 0.0, 0.0]))],
        probes: vec![probes_at(position([0; 3], [0.0; 3]))],
    };
    fixture.listen(position([0; 3], [9.5, 0.0, 0.0]));
    fixture
        .spatial
        .set_emitter_at(lane, position([0; 3], [9.0, 0.0, 0.0]));
    fixture.simulation.apply(geometry(3.0));
    let bake = fixture.bake(1);
    fixture.simulation.apply(AcousticCommand::BakedData(bake));
    fixture.step();

    type Change = Box<dyn Fn(&mut Fixture)>;
    let changes: [(&str, bool, Change); 6] = [
        (
            "the listener walks a metre out of the volume",
            true,
            Box::new(|fixture| {
                fixture.listen(position([0; 3], [10.5, 0.0, 0.0]));
            }),
        ),
        (
            "and returns",
            true,
            Box::new(|fixture| {
                fixture.listen(position([0; 3], [9.5, 0.0, 0.0]));
            }),
        ),
        (
            "another file has the same key and origin",
            true,
            Box::new(|fixture| {
                let bake = fixture.bake(2);
                fixture.simulation.apply(AcousticCommand::BakedData(bake));
            }),
        ),
        (
            "the same file is refused",
            true,
            Box::new(|fixture| {
                fixture.world.lock().unwrap().batch_failures = 1;
                let bake = fixture.bake(2);
                fixture.simulation.apply(AcousticCommand::BakedData(bake));
            }),
        ),
        (
            "the wall moves a centimetre",
            false,
            Box::new(move |fixture| {
                fixture.simulation.apply(geometry(3.01));
            }),
        ),
        (
            "the listener walks into the reach of another origin",
            true,
            Box::new(|fixture| {
                for step in 1..20 {
                    fixture.listen(position([0; 3], [f64::from(step) * 60.0, 0.0, 0.0]));
                }
            }),
        ),
    ];
    for (name, at_once, change) in changes {
        let direct = fixture.current_tag(lane);
        let ir = fixture.spatial.reverb().unwrap();
        assert_eq!(fixture.spatial.direct(lane).unwrap().0, direct, "{name}");
        assert_eq!(ir.epoch, fixture.spatial.reverb_epoch(), "{name}");

        change(&mut fixture);
        // Far inside both periods.
        fixture.now += Duration::from_millis(1);
        fixture.simulation.step(fixture.now);
        let current = fixture.current_tag(lane);
        assert_ne!(current, direct, "{name}: a late result is rejected");
        assert_eq!(fixture.spatial.direct(lane).unwrap().0, current, "{name}");
        if !at_once {
            // The next period replaces the previous IR; until then nobody else may take it.
            assert_eq!(fixture.spatial.reverb().unwrap(), ir, "{name}");
            assert_ne!(fixture.spatial.reverb_epoch(), ir.epoch, "{name}");
            fixture.step();
        }
        let fresh = fixture.spatial.reverb().unwrap();
        assert!(fresh.serial > ir.serial, "{name}");
        assert_eq!(fresh.epoch, fixture.spatial.reverb_epoch(), "{name}");
        assert_ne!(fresh.epoch, ir.epoch, "{name}");
    }

    // Nothing changed: periodic runs keep the state, and so does another refusal.
    let epoch = fixture.spatial.reverb_epoch();
    fixture.step();
    assert_eq!(fixture.spatial.reverb_epoch(), epoch);

    // Without a new IR the one of the previous scene is not used any more.
    fixture.world.lock().unwrap().silent = true;
    fixture
        .simulation
        .apply(AcousticCommand::Shapes(Vec::new()));
    fixture.step();
    let last = fixture.spatial.reverb().unwrap();
    assert_ne!(last.epoch, fixture.spatial.reverb_epoch());
}

#[test]
fn moved_geometry_keeps_the_accepted_reverb_but_not_an_unseen_older_answer() {
    let mut fixture = fixture(1.0);
    fixture.open();
    let shapes = |x: f64| AcousticCommand::Shapes(vec![wall_at(position([0; 3], [x, 0.0, 0.0]))]);
    let move_wall = |fixture: &mut Fixture, x: f64| {
        fixture.simulation.apply(shapes(x));
        fixture.now += Duration::from_millis(1);
        fixture.simulation.step(fixture.now);
    };
    fixture.simulation.apply(shapes(3.0));
    fixture.step();
    let (mut mixer, _) = reverb_mixer_with(Arc::clone(&fixture.spatial), 1.0);
    let serial = |fixture: &Fixture| fixture.spatial.reverb().unwrap().serial;

    // The wall moves between the publication and the first callback after it.
    let unseen = serial(&fixture);
    move_wall(&mut fixture, 3.1);
    assert_eq!(
        serial(&fixture),
        unseen,
        "reflections wait for their period"
    );
    assert_eq!(render_reverb(&mut mixer), (None, false));
    assert_eq!(fixture.spatial.reverb_acknowledged(), 0);
    fixture.step();
    let mut used = serial(&fixture);
    assert_eq!(render_reverb(&mut mixer), (Some(used), true));
    assert_eq!(fixture.spatial.reverb_acknowledged(), used);

    // Seen before the move: it plays on, whatever number of answers is missed after it.
    for step in 0..3 {
        move_wall(&mut fixture, 3.2 + f64::from(step));
        assert_eq!(render_reverb(&mut mixer), (Some(used), true));
        fixture.step();
        assert!(serial(&fixture) > used);
        move_wall(&mut fixture, 3.3 + f64::from(step));
        assert_eq!(render_reverb(&mut mixer), (Some(used), true));
        assert_eq!(fixture.spatial.reverb_acknowledged(), used);
    }
    fixture.step();
    used = serial(&fixture);
    assert_eq!(render_reverb(&mut mixer), (Some(used), true));
    assert_eq!(fixture.spatial.reverb_acknowledged(), used);

    // A planned run without an answer ends it.
    fixture.world.lock().unwrap().silent = true;
    move_wall(&mut fixture, 7.0);
    assert_eq!(render_reverb(&mut mixer), (Some(used), true));
    fixture.step();
    assert_eq!(render_reverb(&mut mixer), (Some(used), false));
}

#[test]
fn a_refused_batch_falls_back_to_real_time_reverb_and_loads_later() {
    let mut fixture = fixture(1.0);
    fixture.open();
    fixture.simulation.apply(AcousticCommand::Geometry {
        shapes: Vec::new(),
        probes: vec![probes_at(position([0; 3], [0.0; 3]))],
    });
    let bake = fixture.bake(1);
    fixture.simulation.apply(AcousticCommand::BakedData(bake));
    fixture.world.lock().unwrap().batch_failures = 2;
    fixture.step();
    assert_eq!(fixture.world.lock().unwrap().batch, None);
    assert!(fixture.spatial.reverb().is_some(), "real-time reverb runs");
    // 0.25 s later the failed batch is not tried again yet.
    fixture.step();
    assert_eq!(fixture.world.lock().unwrap().batch_loads, 1);
    // The second attempt after 1 s fails, the third one 2 s later succeeds.
    for _ in 0..13 {
        fixture.step();
    }
    let world = fixture.world.lock().unwrap();
    assert_eq!((world.batch.clone(), world.batch_loads), (Some(vec![1]), 3));
}

#[test]
fn a_damaged_or_old_bake_leaves_real_time_reverb() {
    let mut fixture = fixture(1.0);
    fixture.open();
    fixture.simulation.apply(AcousticCommand::Geometry {
        shapes: Vec::new(),
        probes: vec![probes_at(position([0; 3], [0.0; 3]))],
    });
    let good = fixture.bake(1);
    let mut old = good.clone();
    old[8] = 1;
    for bytes in [old, good[..good.len() - 1].to_vec()] {
        fixture.simulation.apply(AcousticCommand::BakedData(bytes));
        fixture.step();
        assert_eq!(fixture.world.lock().unwrap().batch, None);
        assert!(fixture.events().contains(&SimEvent::Reflections));
    }
    fixture.simulation.apply(AcousticCommand::BakedData(good));
    fixture.step();
    assert_eq!(fixture.world.lock().unwrap().batch, Some(vec![1]));
}
