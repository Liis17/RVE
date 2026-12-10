use super::*;
use crate::acoustic_scene::tests::{shape, translation};
use engine_scene::{AcousticShapeRole, VoiceId};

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
}

impl AcousticSimulator for TestSimulator {
    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn add_mesh(&mut self, _mesh: &MeshData) -> Result<u64, String> {
        self.next_mesh += 1;
        let mut journal = self.journal.lock().unwrap();
        journal.meshes.0 += 1;
        journal.events.push(SimEvent::AddMesh(self.next_mesh));
        Ok(self.next_mesh)
    }

    fn remove_mesh(&mut self, mesh: u64) {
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

    fn commit(&mut self) {
        self.journal.lock().unwrap().events.push(SimEvent::Commit);
    }

    fn run_direct(
        &mut self,
        _listener: Listener,
        sources: &[(usize, [f32; 3])],
        results: &mut Vec<(usize, DirectParams)>,
    ) {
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
        Some((0x1000 + self.generation as usize, 4, 48_000))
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
    let factory: SimulatorFactory = Box::new(move |_rate, generation| {
        factory_journal.lock().unwrap().simulators.0 += 1;
        Ok(Box::new(TestSimulator {
            generation,
            journal: Arc::clone(&factory_journal),
            next_mesh: generation * 1000,
            sources: Vec::new(),
            occlusion,
            during_run: factory_hooks.lock().unwrap().pop(),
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

    house[1].transform = translation([0.0, 1.0, 0.0]);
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
    other.transform = translation([91.0, 0.0, 0.0]);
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
    let lane = fixture.lanes.lock().unwrap().allocate(voice).unwrap();
    fixture.spatial.renew_lane(lane);
    fixture.spatial.set_emitter(lane, [0.0, 0.0, -5.0]);
    fixture.step();
    let events = fixture.events();
    assert!(events.contains(&SimEvent::Sources(vec![lane])));

    let (tag, params) = fixture.spatial.direct(lane).unwrap();
    assert_eq!(
        tag,
        DirectTag {
            voice: voice.get(),
            lane_generation: fixture.spatial.lane_generation(lane),
            device_generation: 3,
        }
    );
    assert_eq!(params.occlusion, 0.25);
    let reverb = fixture.spatial.reverb().unwrap();
    assert_eq!(reverb.device_generation, 3);
    assert_eq!((reverb.num_channels, reverb.ir_size), (4, 48_000));
}

#[test]
fn scene_replacement_device_change_and_shutdown_release_every_object() {
    let mut fixture = fixture(1.0);
    fixture.simulation.apply(AcousticCommand::Device {
        sample_rate: 48_000,
        generation: 1,
    });
    let voice = VoiceId::allocate();
    let lane = fixture.lanes.lock().unwrap().allocate(voice).unwrap();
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
