use super::*;
use crate::terrain_stream::state::{ChunkRead, ChunkReader};
use engine_render::TerrainChunkFormat;
use engine_resources::ResourceError;
use engine_scene_render::{
    TerrainImage, TerrainLayerImages, terrain_layer_maps, terrain_render_desc,
};
use engine_terrain::{TerrainChunk, TerrainLayer};
use std::sync::mpsc;

fn at(x: i32) -> ChunkCoord {
    ChunkCoord::new(x, 0)
}

fn fixture(count: i32) -> (TerrainState, Arc<TerrainChunkFormat>) {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "/ground.png")]);
    desc.chunks = (0..count).map(at).collect();
    let layers = terrain_layer_maps(&[TerrainLayerImages {
        albedo: TerrainImage {
            size: [1, 1],
            rgba: &[255; 4],
        },
        normal: None,
        height: None,
    }])
    .unwrap();
    let mut buffers = Vec::new();
    let render = terrain_render_desc(&desc, &layers, 1, &mut buffers).unwrap();
    let format = Arc::new(TerrainChunkFormat::new(&render));
    let source = TerrainSource {
        path: "world.rveterrain".into(),
        area: StreamArea::new(&desc, 1.0),
        capacity: 1,
        hashes: desc
            .chunks
            .iter()
            .map(|&c| (c, TerrainChunk::new(c, 0).unwrap().content_hash()))
            .collect(),
        files: desc.chunks.iter().map(|&c| (c, c.x.to_string())).collect(),
        desc,
        collides: false,
    };
    (TerrainState::new(Arc::new(source)), format)
}

fn far_for(state: &TerrainState) -> Arc<TerrainFar> {
    let t = engine_terrain::Terrain::new(state.source.desc.clone()).unwrap();
    let sources = t
        .chunks()
        .map(|(&coord, c)| {
            (
                coord,
                engine_terrain::TerrainFarSource {
                    file_len: c.encode().unwrap().len() as u64,
                    content_hash: c.content_hash(),
                },
            )
        })
        .collect();
    Arc::new(TerrainFar::from_terrain(&t, None, &sources).unwrap())
}

#[test]
fn scripts_see_neighbors_until_evicted_and_release_old_arrays() {
    let (mut state, _) = fixture(6);
    let far = far_for(&state);
    let reader = Reader {
        fail: false,
        stale: false,
    };
    move_to(&mut state, 0);
    load(&mut state, &reader);
    while let Some(decoded) = state.decode_next() {
        decoded.unwrap();
    }
    let old = state.snapshot(Some(&far));
    let weak = Arc::downgrade(&state.chunks[&at(1)]);
    assert!(old.is_loaded([0.; 3], 300., 12.));
    assert!(!old.sample([0.; 3], 300., 12., true).unwrap().approximate);
    assert_eq!(
        old.sample([10., 8., 0.], 310., 12., false).unwrap().height,
        8.
    );
    move_to(&mut state, 5);
    let new = state.snapshot(Some(&far));
    assert!(old.is_loaded([0.; 3], 300., 12.));
    assert!(!new.is_loaded([0.; 3], 300., 12.));
    assert_eq!(
        new.sample([0.; 3], 300., 12., false),
        Err(engine_script::TerrainMiss::NotLoaded)
    );
    assert!(new.sample([0.; 3], 300., 12., true).unwrap().approximate);
    drop(old);
    assert!(weak.upgrade().is_none());
    load(&mut state, &reader);
    while let Some(decoded) = state.decode_next() {
        decoded.unwrap();
    }
    let latest = state.snapshot(Some(&far));
    assert!(latest.is_loaded([0.; 3], 1025., 2.));
    assert!(!latest.is_loaded([0.; 3], 1024., 2.));
}

#[test]
fn seed_exposes_startup_chunks_before_sync_and_isolates_scene_owners() {
    let reader = Arc::new(Reader {
        fail: false,
        stale: false,
    });
    let mut table = GpuSceneTable::default();
    let path = String::from("world.rveterrain");
    let mut old = None;
    for owner in [1, 2] {
        let (mut state, format) = fixture(1);
        let far = far_for(&state);
        if owner == 1 {
            move_to(&mut state, 0);
            load(&mut state, reader.as_ref());
            state.decode_next().unwrap().unwrap();
        }
        let seed = Seed::new(state, far, format, reader.clone());
        let key = TerrainResourceKey {
            owner,
            path: path.clone(),
        };
        table.terrain_streams = HashMap::from([(key, seed.clone())]);
        assert_eq!(
            table.script_terrains()[&path].is_loaded([0.; 3], 1., 1.),
            owner == 1
        );
        if owner == 1 {
            old = Some(seed);
        }
    }
    assert!(old.unwrap().snapshot().is_loaded([0.; 3], 1., 1.));
}

struct Gate(mpsc::Sender<()>, mpsc::Sender<()>);
impl ChunkReader for Gate {
    fn read(&self, _: &str) -> Result<ChunkRead, ResourceError> {
        let entered = self.0.clone();
        let cancelled = self.1.clone();
        Ok(Box::pin(async move {
            struct Cancel(mpsc::Sender<()>);
            impl Drop for Cancel {
                fn drop(&mut self) {
                    self.0.send(()).unwrap();
                }
            }
            let _cancel = Cancel(cancelled);
            entered.send(()).unwrap();
            std::future::pending().await
        }))
    }
}

#[test]
fn shutdown_cancels_a_read_without_opening_the_gate() {
    let (state, format) = fixture(1);
    let (entered, waiting) = mpsc::channel();
    let (cancelled, dropped) = mpsc::channel();
    let far = far_for(&state);
    let seed = Seed::new(state, far, format, Arc::new(Gate(entered, cancelled)));
    let active = seed.active.lock().unwrap().take().unwrap();
    let shared = Arc::new(Shared::default());
    let key = TerrainResourceKey {
        owner: 1,
        path: "world.rveterrain".into(),
    };
    *shared.interest.lock().unwrap() = Some(Interest {
        terrains: HashMap::from([(
            key.path.clone(),
            Instances {
                origins: vec![[0.0; 3]],
                cameras: vec![[0.0; 2]],
            },
        )]),
        ..Default::default()
    });
    let input = shared.clone();
    let handle = thread::spawn(move || run(input, HashMap::from([(key, active)])));
    let worker = Worker {
        shared,
        thread: Some(handle),
        owner: 1,
    };
    waiting.recv().unwrap();
    assert!(!seed.snapshot().is_loaded([0.; 3], 1., 1.));
    drop(worker);
    dropped.recv().unwrap();
}

struct Reader {
    stale: bool,
    fail: bool,
}
impl ChunkReader for Reader {
    fn read(&self, path: &str) -> Result<ChunkRead, ResourceError> {
        if self.fail {
            return Err(ResourceError::Cancelled);
        }
        let mut chunk = TerrainChunk::new(at(path.parse().unwrap()), 0).unwrap();
        if self.stale {
            chunk.set_height_q(8, 8, 42).unwrap();
        }
        Ok(Box::pin(std::future::ready(Ok(chunk.encode().unwrap()))))
    }
}

fn move_to(state: &mut TerrainState, x: i32) {
    state.update(
        &[[f64::from(x) * 256.0 + 128.0, 128.0]],
        &[[0.0; 3]],
        Some(&[]),
    );
}

fn load(state: &mut TerrainState, reader: &dyn ChunkReader) {
    assert!(state.start_reads(reader).is_empty());
    assert!(
        state
            .poll_reads(&mut Context::from_waker(Waker::noop()), |_| {})
            .is_empty()
    );
}

#[test]
fn failed_or_stale_chunk_stays_far_without_retry() {
    for fail in [true, false] {
        let (mut state, format) = fixture(1);
        move_to(&mut state, 0);
        let reader = Reader { stale: !fail, fail };
        if fail {
            assert_eq!(state.start_reads(&reader).len(), 1);
        } else {
            load(&mut state, &reader);
            assert!(state.decode_next().unwrap().unwrap_err().stale);
        }
        let view = state.snapshot(Some(&far_for(&state)));
        assert!(!view.is_loaded([0.; 3], 1., 1.));
        let sample = view.sample([0.; 3], 1., 1., true);
        if fail {
            assert!(sample.unwrap().approximate);
        } else {
            assert_eq!(sample, Err(engine_script::TerrainMiss::NotLoaded));
        }
        assert_eq!(state.counts().failed, 1);
        assert!(state.next_full(&format).is_none());
        assert!(state.start_reads(&reader).is_empty());
        assert!(state.is_loaded());
    }
}

#[test]
fn teleport_discards_old_reads_and_a_long_route_keeps_one_neighbor_ring() {
    let (mut state, format) = fixture(32);
    let reader = Reader {
        stale: false,
        fail: false,
    };
    move_to(&mut state, 0);
    load(&mut state, &reader);
    for x in (0..32).rev() {
        move_to(&mut state, x);
        let surplus = state.surplus_full(&[[0.0; 2]]);
        if x < 31 {
            assert_eq!(surplus, [at(x + 1)]);
        }
        for coord in surplus {
            state.set_full(coord, None);
        }
        load(&mut state, &reader);
        while let Some(result) = state.decode_next() {
            result.unwrap();
        }
        assert!(state.is_loaded());
        assert!(state.counts().decoded <= 3);
        let prepared = state.next_full(&format).unwrap().unwrap();
        assert_eq!(prepared.coord(), [x, 0]);
        state.set_full(at(x), Some(FullChunk::Published));
        assert_eq!(state.counts().full, 1);
    }
}

#[test]
fn stale_scene_cannot_publish_and_a_busy_pool_retries_once_per_frame() {
    let output = Output::default();
    let key = TerrainResourceKey {
        owner: 4,
        path: "world.rveterrain".into(),
    };
    let old = TerrainResourceKey {
        owner: 3,
        path: key.path.clone(),
    };
    let mut resources = HashMap::from([(old, 17)]);
    let (mut state, format) = fixture(1);
    move_to(&mut state, 0);
    load(
        &mut state,
        &Reader {
            stale: false,
            fail: false,
        },
    );
    state.decode_next().unwrap().unwrap();
    *output.group.lock().unwrap() = Publication::Ready(Group {
        key: key.clone(),
        coords: vec![at(0)],
        add: vec![state.next_full(&format).unwrap().unwrap()],
    });
    output
        .publish_with(&resources, |_, _| panic!("stale id"))
        .unwrap();
    resources.insert(key.clone(), 18);
    output.publish_with(&resources, |_, _| Ok(false)).unwrap();
    let mut published = Vec::new();
    output
        .publish_with(&resources, |id, group| {
            assert_eq!(id, 18);
            published.append(&mut group.add);
            Ok(true)
        })
        .unwrap();
    assert_eq!(published.len(), 1);
    output
        .publish_with(&resources, |_, _| panic!("duplicate"))
        .unwrap();
    assert!(
        matches!(&*output.group.lock().unwrap(),Publication::Done(owner,coords,true) if *owner==key && coords==&[at(0)])
    );
}

#[test]
fn camera_keeps_centimeters_in_terrain_space_far_from_zero() {
    let point = |x: f64| {
        let position = engine_core::position::WorldPosition::from_meters([x, 0.0, 0.0]);
        engine_scene::WorldPoint::Exact(position.unwrap())
    };
    for base in [0.0, 10_000_000.0, -10_000_000.0] {
        let [x, z] = super::super::camera_in_terrain(point(base + 40.01), point(base));
        assert!((x - 40.01).abs() < 1e-4 && z == 0.0, "{base}: {x}");
    }
}

#[test]
fn regional_publication_retries_busy_resumes_after_frame_flush_and_accepts_partial_residency() {
    let output = Output::default();
    let key = TerrainResourceKey {
        owner: 31,
        path: "world.rveterrain".into(),
    };
    let root = |x| {
        (
            engine_render::TerrainPageKey {
                level: 4,
                coord: [x, 0],
            },
            false,
        )
    };
    let wanted = vec![root(-1), root(1)];
    *output.group.lock().unwrap() = Publication::Pages(Pages {
        key: key.clone(),
        desired: wanted,
        pages: Vec::with_capacity(3),
        pending: false,
    });
    let stale = HashMap::from([(
        TerrainResourceKey {
            owner: 30,
            path: key.path.clone(),
        },
        9,
    )]);
    output
        .publish_pages(&stale, |_, _| panic!("old owner"))
        .unwrap();
    let resources = HashMap::from([(key.clone(), 1)]);
    output
        .publish_pages(&resources, |_, p| {
            Ok(TerrainPublication::Busy(std::mem::take(&mut p.pages)))
        })
        .unwrap();
    output
        .publish_pages(&resources, |_, p| {
            assert!(!p.pending);
            assert_eq!(p.pages.capacity(), 3);
            let _ = std::mem::take(&mut p.pages);
            Ok(TerrainPublication::Pending)
        })
        .unwrap();
    output
        .publish_pages(&resources, |_, p| {
            assert!(p.pending && p.pages.capacity() == 0);
            Ok(TerrainPublication::Installed(vec![root(1)]))
        })
        .unwrap();
    assert!(
        !output
            .publish_pages(&resources, |_, _| panic!("double submit"))
            .unwrap()
    );
    assert!(
        matches!(&*output.group.lock().unwrap(),Publication::Installed(owner,actual) if *owner==key && *actual==[root(1)])
    );
}

#[test]
fn regional_minimal_seam_capacity_preserves_support_and_prefetch_yields() {
    let (mut state, _) = fixture(6);
    Arc::get_mut(&mut state.source).unwrap().collides = true;
    state.body_limit = 1;
    let reader = Reader {
        stale: false,
        fail: false,
    };
    state.urgent.insert(at(2));
    move_to(&mut state, 5);
    load(&mut state, &reader);
    state.decode_next().unwrap().unwrap();
    assert_eq!(state.next_body().unwrap().unwrap().coord(), at(2));
    state.urgent.insert(at(1));
    move_to(&mut state, 0);
    assert_eq!(state.plan.bodies, [at(2)]);
    assert!(state.surplus_bodies().is_empty());
    state.body_limit = 2;
    move_to(&mut state, 0);
    assert_eq!(state.plan.bodies, [at(1), at(2)]);
    state.urgent.clear();
    move_to(&mut state, 5);
    assert_eq!(state.surplus_bodies(), [at(2)]);
}

#[test]
fn terrain_seams_outlive_evicted_physics_data_until_removal_is_confirmed() {
    struct Mismatch(Vec<u8>);
    impl ChunkReader for Mismatch {
        fn read(&self, path: &str) -> Result<ChunkRead, ResourceError> {
            assert_eq!(path, "1");
            Ok(Box::pin(std::future::ready(Ok(self.0.clone()))))
        }
    }
    let mut other = TerrainChunk::new(at(1), 0).unwrap();
    other.set_height_q(0, 3, 1).unwrap();
    let reader = Mismatch(other.encode().unwrap());
    for acknowledged in [false, true] {
        let (mut state, _) = fixture(2);
        let source = Arc::get_mut(&mut state.source).unwrap();
        source.hashes.insert(at(1), other.content_hash());
        source.collides = true;
        state.urgent.insert(at(0));
        state.update(&[], &[], Some(&[]));
        load(
            &mut state,
            &Reader {
                stale: false,
                fail: false,
            },
        );
        state.decode_next().unwrap().unwrap();
        let shape = state.next_body().unwrap().unwrap();
        assert!(state.chunks.is_empty());
        state.bodies_removed(&[shape.coord()]);
        if acknowledged {
            state.reconcile(&Default::default(), &Default::default());
        }
        state.urgent = BTreeSet::from([at(1)]);
        state.update(&[], &[], Some(&[]));
        load(&mut state, &reader);
        assert_eq!(state.decode_next().unwrap().is_ok(), acknowledged);
    }
}

#[test]
fn regional_background_worker_serves_one_shot_requests_without_a_gpu() {
    let shared = Arc::new(Shared::default());
    let mut active = HashMap::new();
    let mut paths = HashMap::new();
    for name in ["a.rveterrain", "b.rveterrain"] {
        let (mut state, format) = fixture(3);
        let source = Arc::get_mut(&mut state.source).unwrap();
        source.collides = true;
        source.path = name.into();
        let far = far_for(&state);
        let seed = Seed::new(
            state,
            far,
            format,
            Arc::new(Reader {
                fail: false,
                stale: false,
            }),
        );
        let key = TerrainResourceKey {
            owner: 1,
            path: name.into(),
        };
        active.insert(key, seed.active.lock().unwrap().take().unwrap());
        paths.insert(
            name.to_owned(),
            PhysicsState {
                capacity: 1,
                collisions: vec![([0.; 3], 0)],
                ..Default::default()
            },
        );
    }
    let point = |x| WorldBounds {
        min: glam::DVec3::new(x, 0., 1.),
        max: glam::DVec3::new(x + 1., 1., 2.),
    };
    let motion = Motion {
        moving: Some(vec![]),
        requests: HashMap::from([
            (engine_physics::BodyHandle(1), Some((point(1.), 2))),
            (engine_physics::BodyHandle(2), Some((point(300.), 1))),
        ]),
        paths,
        ..Default::default()
    };
    *shared.motion.lock().unwrap() = Some(motion);
    *shared.interest.lock().unwrap() = Some(Interest::default());
    let input = shared.clone();
    let handle = thread::spawn(move || run(input, active));
    let worker = Worker {
        shared: shared.clone(),
        thread: Some(handle),
        owner: 1,
    };
    let mut served = BTreeSet::new();
    let mut resident = BTreeSet::new();
    // A one-shot request can retire after its acknowledgement, even before
    // another path publishes. Accept either interleaving and check both lifecycles.
    for _ in 0..4 {
        let (mut batch, _) = shared
            .ready
            .wait_timeout_while(
                shared.bodies.lock().unwrap(),
                Duration::from_secs(10),
                |b| b.is_none(),
            )
            .unwrap();
        let result = batch.take().expect("controller sweep was lost");
        drop(batch);
        if result.add.is_empty() {
            assert_eq!(result.remove, [at(1)]);
            assert!(resident.remove(&result.key.path));
        } else {
            assert!(result.remove.is_empty());
            assert_eq!(result.add.len(), 1);
            assert_eq!(result.add[0].coord(), at(1));
            assert!(resident.insert(result.key.path.clone()));
            assert!(served.insert(result.key.path));
        }
        let mut paths = HashMap::new();
        for name in ["a.rveterrain", "b.rveterrain"] {
            let installed: BTreeSet<_> = resident
                .contains(name)
                .then_some(at(1))
                .into_iter()
                .collect();
            paths.insert(
                name.to_owned(),
                PhysicsState {
                    capacity: 1,
                    collisions: vec![([0.; 3], 0)],
                    cached: installed.clone(),
                    installed,
                },
            );
        }
        *shared.motion.lock().unwrap() = Some(Motion {
            paths,
            requests: HashMap::from([
                (engine_physics::BodyHandle(1), None),
                (engine_physics::BodyHandle(2), None),
            ]),
            ..Default::default()
        });
        worker.thread.as_ref().unwrap().thread().unpark();
    }
    assert_eq!(served.len(), 2);
    assert!(resident.is_empty());
    assert!(matches!(
        *shared.output.group.lock().unwrap(),
        Publication::Empty
    ));
    drop(worker);
    assert!(shared.output.stopped.load(Ordering::Acquire));
}

fn demand_at(x: i32, y: f64) -> TerrainMotion {
    let point = glam::DVec3::new(f64::from(x) * 256. + 128., y, 128.);
    TerrainMotion {
        bounds: WorldBounds {
            min: point,
            max: point + glam::DVec3::ONE,
        },
        velocity: Vec3::ZERO,
        mask: 1,
        dynamic: true,
        held: false,
    }
}

#[test]
fn legacy_height_filter_and_held_substeps_beat_kinematic_forecast_and_camera() {
    let (mut state, _) = fixture(257);
    Arc::get_mut(&mut state.source).unwrap().collides = true;
    let mut builder = engine_terrain::TerrainFarBuilder::new(&state.source.desc);
    for c in &state.source.desc.chunks {
        builder
            .add(&TerrainChunk::new(*c, 0).unwrap(), 5000)
            .unwrap();
    }
    let far = builder.finish().unwrap();
    let mut moving: Vec<_> = (0..256)
        .map(|x| TerrainMotion {
            dynamic: false,
            ..demand_at(x, 1000.)
        })
        .collect();
    moving.push(demand_at(256, 0.));
    let placements = [([0.; 3], 0)];
    let controllers = HashMap::from([
        (
            engine_physics::BodyHandle(4),
            Some((demand_at(3, 200.).bounds, 1)),
        ),
        (
            engine_physics::BodyHandle(5),
            Some((demand_at(4, 0.).bounds, 2)),
        ),
    ]);
    state.initial = true;
    state.body_limit = 256;
    state.set_demand(
        Some(&far),
        &placements,
        Some(&moving),
        &controllers,
        &Default::default(),
    );
    state.update(&[], &[], Some(&[]));
    assert_eq!(state.plan.bodies, [at(256)]);
    state.initial = false;
    state.body_limit = 1;
    moving[0] = TerrainMotion {
        dynamic: false,
        ..demand_at(0, 0.)
    };
    moving[1] = demand_at(1, 0.);
    moving[256].held = true;
    state.set_demand(
        Some(&far),
        &placements,
        Some(&moving),
        &controllers,
        &Default::default(),
    );
    move_to(&mut state, 0);
    assert_eq!(state.plan.bodies, [at(256)]);
    assert!(!state.urgent.contains(&at(0)));
    assert!(state.forecast.contains(&at(0)));
}

#[test]
fn terrain_initial_support_survives_missing_motion_but_explicit_empty_releases_it() {
    let (mut state, _) = fixture(5);
    Arc::get_mut(&mut state.source).unwrap().collides = true;
    let far = far_for(&state);
    state.body_limit = 1;
    let installed = BTreeSet::from([at(4)]);
    state.reconcile(&installed, &installed);
    state.startup = installed.clone();
    for moving in [None, None, Some(&[][..])] {
        state.set_demand(
            Some(&far),
            &[([0.; 3], 0)],
            moving,
            &Default::default(),
            &installed,
        );
        state.update(&[[128.; 2]], &[], moving.map(|_| &[][..]));
        if moving.is_none() {
            assert_eq!(state.plan.bodies, [at(4)]);
            assert!(state.surplus_bodies().is_empty());
        } else {
            assert_eq!(state.surplus_bodies(), [at(4)]);
            assert_eq!(state.plan.bodies, [at(0)]);
        }
    }
}

#[test]
fn terrain_controller_disappearing_cancels_queued_reads_and_prepared_shapes() {
    let (mut state, _) = fixture(3);
    Arc::get_mut(&mut state.source).unwrap().collides = true;
    let far = far_for(&state);
    let controller = engine_physics::BodyHandle(7);
    let request = HashMap::from([(controller, Some((demand_at(2, 0.).bounds, 1)))]);
    let mut live = HashMap::from([(controller, None)]);
    inherit_requests(&mut live, request.clone());
    let update = |state: &mut TerrainState, requests: &Controllers| {
        state.set_demand(
            Some(&far),
            &[([0.; 3], 0)],
            Some(&[]),
            requests,
            &Default::default(),
        );
        state.update(&[], &[], Some(&[]));
    };
    update(&mut state, &live);
    let (entered, waiting) = mpsc::channel();
    let (cancelled, dropped) = mpsc::channel();
    assert!(state.start_reads(&Gate(entered, cancelled)).is_empty());
    assert!(
        state
            .poll_reads(&mut Context::from_waker(Waker::noop()), |_| {})
            .is_empty()
    );
    waiting.recv().unwrap();
    let mut gone = Controllers::new();
    inherit_requests(&mut gone, live);
    update(&mut state, &gone);
    dropped.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(state.plan.bodies.is_empty());
    update(&mut state, &request);
    load(
        &mut state,
        &Reader {
            fail: false,
            stale: false,
        },
    );
    state.decode_next().unwrap().unwrap();
    let mut batch = Bodies {
        key: TerrainResourceKey {
            owner: 1,
            path: state.source.path.clone(),
        },
        add: vec![state.next_body().unwrap().unwrap()],
        remove: vec![],
        controlled: state.controlled.clone(),
        ranges: None,
    };
    let mut reenabled = Motion {
        requests: HashMap::from([(controller, None)]),
        ..Default::default()
    };
    reenabled.merge_pending(Motion {
        requests: gone,
        ..Default::default()
    });
    assert!(reenabled.restarted.contains(&controller));
    batch.cancel_inactive(&reenabled);
    assert!(batch.add.is_empty());
}
