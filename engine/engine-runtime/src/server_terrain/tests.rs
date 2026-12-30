use super::*;
use crate::pipeline::GpuSceneTable;
use engine_physics::{BodyChange, PhysicsSceneSync, ShapeCache, StepDriver};
use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
use engine_scene::{SceneDocument, WorldPosition};
use engine_script::TerrainMiss;
use engine_terrain::TerrainLayer;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PATH: &str = "ground.rveterrain";
struct Files(std::path::PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Files {
    fn new(side: i32, stride: i32, packed: bool) -> (Self, TerrainDesc) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let files = Self(std::env::temp_dir().join(format!(
            "rve-server-terrain-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        fs::create_dir_all(files.0.join("ground.chunks")).unwrap();
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Soil", "/soil.png")]);
        let mut flat = TerrainChunk::new(ChunkCoord::new(0, 0), 0)
            .unwrap()
            .encode()
            .unwrap();
        let mut entries = BTreeMap::new();
        let manifest = VirtualPath::parse(PATH).unwrap();
        for i in 0..side * side {
            let c = ChunkCoord::new(i % side * stride, i / side * stride);
            desc.chunks.push(c);
            flat[6..10].copy_from_slice(&c.x.to_le_bytes());
            flat[10..14].copy_from_slice(&c.z.to_le_bytes());
            let name = TerrainDesc::chunk_path(&manifest, c).unwrap();
            if packed {
                entries.insert(name, flat.clone());
            } else {
                fs::write(files.0.join(name.as_str()), &flat).unwrap();
            }
        }
        if packed {
            use engine_pak::{ArchiveSetRegistry, ArchiveWriter, WriterOptions};
            entries.insert(manifest, desc.to_toml().unwrap().into_bytes());
            let registry = VirtualPath::parse("rve/assets.toml").unwrap();
            entries.insert(registry.clone(), Vec::new());
            let assignments = entries.keys().map(|p| (p.clone(), "base".into())).collect();
            let index = ArchiveSetRegistry::new(vec!["base".into()], assignments)
                .unwrap()
                .to_toml()
                .unwrap();
            entries.insert(registry, index.into_bytes());
            let mut archive =
                ArchiveWriter::new(std::io::Cursor::new(Vec::new()), WriterOptions::default())
                    .unwrap();
            for (path, bytes) in entries {
                archive.add_local(path, bytes.as_slice(), None).unwrap();
            }
            fs::write(
                files.0.join("base.rvepak"),
                archive.finish().unwrap().into_inner().into_inner(),
            )
            .unwrap();
        }
        (files, desc)
    }
    fn open(&self, packed: bool) -> ResourceSystem {
        ResourceSystem::start(ResourceConfig {
            root: self.0.clone(),
            source_mode: if packed {
                SourceMode::Registry
            } else {
                SourceMode::Loose
            },
            worker_count: 1,
            queue_capacity: 1,
            ..Default::default()
        })
        .unwrap()
    }
}

fn world(collides: bool, copies: usize) -> World {
    let mut text = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='camera'\n[objects.camera]\nactive=true\n"
    );
    for i in 0..copies {
        text += &format!(
            "[[objects]]\nid='ground{i}'\nstatic=true\n[objects.terrain]\nterrain='/{PATH}'\ncollides={collides}\n"
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("level.rvescene", &text).unwrap()).unwrap();
    world.recalculate_world_matrices();
    world
}
fn physics(world: &World) -> PhysicsSceneDesc {
    PhysicsSceneDesc::from_world(world, &[], glam::Vec3::ZERO, 60, 1).unwrap()
}
fn prepare(world: &World, handle: &ResourceHandle, desc: TerrainDesc) -> Box<Initial> {
    Startup::new(physics(world))
        .prepare(
            handle,
            VirtualPath::parse(PATH).unwrap(),
            desc,
            world,
            &|| false,
        )
        .unwrap()
}
struct Rig {
    stream: Stream,
    world: World,
    driver: StepDriver,
    sync: PhysicsSceneSync,
    table: GpuSceneTable,
}
impl Rig {
    fn new(world: World, initial: Initial) -> Self {
        let mut cache = ShapeCache::default();
        cache.insert_terrain_index(PATH, initial.source.index.clone());
        cache.set_streamed_chunks(PATH, initial.shapes);
        let (driver, sync) = physics(&world)
            .build_with_terrains(&world, &mut cache)
            .unwrap();
        let mut table = GpuSceneTable::default();
        table.server_terrains.push(initial.source);
        table.full_terrains.insert(PATH.to_owned(), initial.samples);
        Self {
            stream: Stream::new().unwrap(),
            world,
            driver,
            sync,
            table,
        }
    }
    fn tick(&mut self, peers: &[(u32, WorldPosition)]) -> Duration {
        self.tick_with(peers, Default::default(), &[])
    }
    fn tick_with(
        &mut self,
        peers: &[(u32, WorldPosition)],
        requests: worker::Requests,
        commands: &[engine_physics::PhysicsCommand],
    ) -> Duration {
        let snapshot = self.driver.world().query_snapshot().unwrap();
        let mut changes = Vec::new();
        let mut commands = commands.to_vec();
        let start = Instant::now();
        self.stream
            .tick(
                &mut self.table,
                &self.world,
                &mut self.sync,
                &snapshot,
                &mut changes,
                &mut commands,
                requests,
                peers,
            )
            .unwrap();
        let elapsed = start.elapsed();
        if !changes.is_empty() {
            assert!(matches!(
                changes.last(),
                Some(BodyChange::PendingRegions(_))
            ));
            assert_eq!(
                changes
                    .iter()
                    .filter(|x| matches!(x, BodyChange::PendingRegions(_)))
                    .count(),
                1
            );
        }
        if !changes.is_empty() || !commands.is_empty() {
            self.driver
                .advance_step_with_changes(0., changes, commands.iter().copied())
                .unwrap();
        }
        elapsed
    }
    fn settle(&mut self, peers: &[(u32, WorldPosition)], ready: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        loop {
            self.tick(peers);
            if ready(self) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "no terrain progress"
            );
            std::thread::yield_now();
        }
    }
    fn loaded(&self, c: ChunkCoord) -> bool {
        self.sync.streamed_shape(PATH, c).is_some()
    }
    fn sample_count(&self) -> usize {
        let TerrainSnapshot::Regional { chunks, .. } = &self.table.full_terrains[PATH] else {
            panic!()
        };
        chunks.len()
    }
}
fn point(x: f64, z: f64) -> WorldPosition {
    WorldPosition::from_meters([x, 0., z]).unwrap()
}

#[test]
fn server_terrain_live_switch_stale_response_and_disconnect() {
    for packed in [false, true] {
        let (files, desc) = Files::new(4, 17, packed);
        let system = files.open(packed);
        let h = system.handle();
        let world = world(true, 2);
        let initial = prepare(&world, &h, desc);
        let mut rig = Rig::new(world, *initial);
        let a = ChunkCoord::new(0, 0);
        let b = ChunkCoord::new(17, 0);
        let far = (2, point(17. * 256. + 0.01, 1.));
        let near = (1, point(0.01, 1.));
        rig.tick(&[near]);
        rig.settle(&[far], |r| r.loaded(b));
        assert!(!rig.loaded(a));
        rig.settle(&[near, far], |r| r.loaded(a) && r.loaded(b));
        assert!(
            rig.sync
                .terrain_bindings()
                .values()
                .all(|bindings| bindings.len() == 2)
        );
        let view = &rig.table.full_terrains[PATH];
        let before = h.stats().completed;
        assert!(
            !view
                .sample_exact([0.; 3], 0.01, 1., true)
                .unwrap()
                .approximate
        );
        assert_eq!(
            view.sample_exact([0.; 3], 1000., 1., false),
            Err(TerrainMiss::Outside)
        );
        assert_eq!(
            view.sample_exact([0.; 3], 1., 17. * 256. + 1., true),
            Err(TerrainMiss::NotLoaded)
        );
        assert_eq!(before, h.stats().completed);
        rig.tick(&[]);
        assert_eq!(rig.sample_count(), 0);
        assert!(!rig.loaded(a) && !rig.loaded(b));
        assert!(
            !rig.driver
                .world()
                .query_snapshot()
                .unwrap()
                .pending_regions()
                .is_empty()
        );
    }
}

#[test]
fn server_terrain_validates_distant_revisions_navigation_and_cancellation() {
    let (files, desc) = Files::new(2, 17, false);
    let system = files.open(false);
    let h = system.handle();
    let path = VirtualPath::parse(PATH).unwrap();
    let stop = std::cell::Cell::new(0);
    assert!(matches!(
        Source::validate(&h, path.clone(), desc.clone(), &|| {
            stop.set(stop.get() + 1);
            stop.get() > 2
        }),
        Err(LoadError::Interrupted)
    ));
    let world = world(true, 1);
    let a = prepare(&world, &h, desc.clone());
    let c = ChunkCoord::new(17, 17);
    let mut chunk = TerrainChunk::new(c, 0).unwrap();
    chunk.set_height_q(3, 3, 42).unwrap();
    fs::write(
        files
            .0
            .join(TerrainDesc::chunk_path(&path, c).unwrap().as_str()),
        chunk.encode().unwrap(),
    )
    .unwrap();
    let b = prepare(&world, &h, desc);
    assert_ne!(a.source.nav, b.source.nav);
    let digest = |initial: &Initial| {
        let mut cache = ShapeCache::default();
        cache.insert_terrain_index(PATH, initial.source.index.clone());
        engine_physics::streamed_terrain_digest(
            &world,
            &cache,
            |_, c| initial.source.field(c),
            &|| false,
        )
        .unwrap()
    };
    assert_ne!(digest(&a), digest(&b));
    let mut rig = Rig::new(world, *a);
    let peers = [
        (1, point(17. * 256. + 1., 17. * 256. + 1.)),
        (2, point(0.01, 0.01)),
    ];
    rig.settle(&peers, |r| {
        r.loaded(ChunkCoord::new(0, 0)) && r.stream.failed.contains(&(0, c))
    });
    assert!(!rig.loaded(c));
    assert_eq!(rig.sample_count(), 1);
}

#[test]
fn server_terrain_queue_full_retries_and_noncolliding_maps_only_publish_samples() {
    let (files, desc) = Files::new(2, 1, false);
    let system = files.open(false);
    let h = system.handle();
    let world = world(false, 1);
    let initial = prepare(&world, &h, desc);
    let c = ChunkCoord::new(0, 0);
    let file = "/ground.chunks/c_0_0.rvetchunk";
    let a = h.stat(file).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let b = loop {
        match h.stat(file) {
            Ok(req) => break req,
            Err(e) if e.kind() == ResourceErrorKind::QueueFull && Instant::now() < deadline => {
                std::thread::yield_now()
            }
            _ => panic!("failed to fill queue"),
        }
    };
    assert!(matches!(
        read(&h, &initial.source.manifest, c, None),
        Err(ReadError::Retry)
    ));
    let mut rig = Rig::new(world, *initial);
    let peers = [(1, point(256., 256.))];
    rig.tick(&peers);
    drop((a, b));
    rig.settle(&peers, |r| r.sample_count() == 4);
    assert!(!rig.loaded(c));
    assert!(rig.table.full_terrains[PATH].is_loaded_exact([0.; 3], 256., 256.));
    assert!(rig.stream.failed.is_empty());
}

#[test]
fn server_terrain_support_budget_includes_disabled_regular_bodies_and_all_placements() {
    use engine_physics::{BodyDesc, BodyKind, ColliderDesc, ExactPose, PhysicsSceneBody, Shape};
    assert_eq!(capacity(12_288), 4096);
    assert_eq!(capacity(12_289), 4095);
    let (files, desc) = Files::new(1, 1, false);
    let system = files.open(false);
    let world = world(true, 4096);
    let mut scene = physics(&world);
    let mut body = PhysicsSceneBody {
        object: world.handle("camera").unwrap(),
        desc: BodyDesc::new(
            BodyKind::Dynamic,
            ExactPose::IDENTITY,
            ColliderDesc::new(Shape::sphere(1.).unwrap()),
        ),
        character_controller: None,
    };
    body.desc.layer = 1;
    scene.bodies.push(body.clone());
    let prepare = |scene| {
        Startup::new(scene).prepare(
            &system.handle(),
            VirtualPath::parse(PATH).unwrap(),
            desc.clone(),
            &world,
            &|| false,
        )
    };
    let initial = prepare(scene.clone()).unwrap();
    assert_eq!(initial.shapes.len(), 1);
    assert!(initial.samples.is_loaded_exact([0.; 3], 0., 0.));
    scene.collision_matrix[0] &= !(1 << 1);
    assert!(prepare(scene.clone()).unwrap().shapes.is_empty());
    scene.collision_matrix[0] = u32::MAX;
    body.desc.collider.enabled = false;
    scene.bodies.resize(12_289, body);
    assert!(matches!(prepare(scene),Err(LoadError::Failed(e)) if e.contains("4095 remaining")));
}

#[test]
fn server_terrain_corner_revisions_and_file_size_are_checked_before_ready() {
    let (files, mut desc) = Files::new(2, 17, false);
    let system = files.open(false);
    let h = system.handle();
    let path = VirtualPath::parse(PATH).unwrap();
    desc.chunks = vec![ChunkCoord::new(15, 15), ChunkCoord::new(16, 16)];
    for &c in &desc.chunks {
        let mut chunk = TerrainChunk::new(c, 0).unwrap();
        if c.x == 16 {
            chunk.set_height_q(0, 0, 1).unwrap();
        }
        fs::write(
            files
                .0
                .join(TerrainDesc::chunk_path(&path, c).unwrap().as_str()),
            chunk.encode().unwrap(),
        )
        .unwrap();
    }
    let error = Source::validate(&h, path.clone(), desc.clone(), &|| false).unwrap_err();
    assert!(
        matches!(error,LoadError::Failed(ref e) if e.contains("c_15_15")&&e.contains("c_16_16")),
        "{error:?}"
    );
    let file = files.0.join("ground.chunks/c_15_15.rvetchunk");
    fs::File::create(file)
        .unwrap()
        .set_len(MAX_STREAMED_CHUNK_BYTES + 1)
        .unwrap();
    let before = h.stats().bytes;
    assert!(
        matches!(Source::validate(&h,path,desc,&||false),Err(LoadError::Failed(e)) if e.contains("2097152"))
    );
    assert_eq!(before, h.stats().bytes);
}

fn body_demand(
    motion: engine_physics::query::TerrainMotion,
) -> engine_physics::query::TerrainBodyDemand {
    engine_physics::query::TerrainBodyDemand {
        body: engine_physics::BodyHandle(1),
        current: motion.bounds,
        motion,
    }
}

#[test]
fn server_terrain_overload_protects_a_live_support_then_recovers() {
    use engine_physics::{WorldBounds, query::TerrainMotion};
    let (files, desc) = Files::new(2, 17, false);
    let system = files.open(false);
    let world = world(true, 4096);
    let mut initial = prepare(&world, &system.handle(), desc);
    let old = ChunkCoord::new(17, 0);
    let next = ChunkCoord::new(0, 0);
    initial.shapes.push(
        TerrainChunkShape::from_chunk(&TerrainChunk::new(old, 0).unwrap(), initial.source.desc())
            .unwrap(),
    );
    let rig = Rig::new(world, *initial);
    let motion = |x: f64| TerrainMotion {
        bounds: WorldBounds {
            min: glam::DVec3::new(x, -1., 0.),
            max: glam::DVec3::new(x + 1., 1., 1.),
        },
        mask: 1,
        velocity: glam::Vec3::ZERO,
        dynamic: true,
        held: true,
    };
    let plan = |moving: &[TerrainMotion]| {
        let moving = moving.iter().copied().map(body_demand).collect::<Vec<_>>();
        demand::plan(
            &rig.table.server_terrains,
            &rig.sync,
            &rig.world,
            &[],
            &moving,
            &[],
            &Default::default(),
            &Default::default(),
        )
    };
    let blocked = plan(&[motion(0.), motion(17. * 256.)]);
    assert!(blocked.overflow);
    assert_eq!(blocked.shapes, [(0, old)].into());
    let free = plan(&[motion(0.)]);
    assert!(!free.overflow);
    assert_eq!(free.shapes, [(0, next)].into());
    let mut above = motion(0.);
    above.bounds.min.y = 5.;
    above.bounds.max.y = 6.;
    above.bounds.max.x = 1e7;
    let mut excluded = motion(17. * 256.);
    excluded.mask = 2;
    assert!(!plan(&[above, excluded, motion(0.)]).overflow);
}

#[test]
fn server_terrain_last_slots_are_exchanged_atomically_across_paths() {
    const B: &str = "other.rveterrain";
    let (files, desc) = Files::new(2, 1, false);
    let system = files.open(false);
    let mut scene = format!(
        "[[assets]]\npath='/{PATH}'\n[[assets]]\npath='/{B}'\n[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n"
    );
    for i in 0..4096 {
        let path = if i < 2048 { PATH } else { B };
        scene += &format!(
            "[[objects]]\nid='copy{i}'\nstatic=true\n[objects.terrain]\nterrain='/{path}'\n"
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("two.rvescene", &scene).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let old = ChunkCoord::new(0, 0);
    let next = ChunkCoord::new(1, 0);
    let overflow = ChunkCoord::new(0, 1);
    let loaded = |c| {
        let chunk = Arc::new(TerrainChunk::new(c, 0).unwrap());
        worker::Loaded {
            shape: TerrainChunkShape::from_chunk(&chunk, &desc).unwrap(),
            chunk,
        }
    };
    let mut cache = ShapeCache::default();
    let sources = [PATH, B].map(|path| {
        let mut source = Source::validate(
            &system.handle(),
            VirtualPath::parse(PATH).unwrap(),
            desc.clone(),
            &|| false,
        )
        .unwrap();
        source.manifest = VirtualPath::parse(path).unwrap();
        cache.insert_terrain_index(path, source.index.clone());
        cache.set_streamed_chunks(path, vec![loaded(old).shape]);
        Arc::new(source)
    });
    let (_, mut sync) = physics(&world)
        .build_with_terrains(&world, &mut cache)
        .unwrap();
    let original = sync.terrain_bindings().clone();
    let mut changes = Vec::new();
    let ready = [
        ((0, next), loaded(next)),
        ((1, next), loaded(next)),
        ((1, overflow), loaded(overflow)),
    ]
    .into();
    let mut plan = demand::Plan::default();
    plan.shapes.extend([(0, next), (1, next), (1, overflow)]);
    let failed = BTreeSet::new();
    let result = worker::publish(&sources, &mut sync, &mut changes, &plan, &ready, &failed);
    assert!(result.is_err());
    assert!(changes.is_empty());
    assert_eq!(sync.terrain_bindings(), &original);
    plan.shapes.remove(&(1, overflow));
    worker::publish(&sources, &mut sync, &mut changes, &plan, &ready, &failed).unwrap();
    assert_eq!(changes.len(), 8193);
    assert!(
        changes[..4096]
            .iter()
            .all(|c| matches!(c, BodyChange::Remove { .. }))
    );
    assert!(
        changes[4096..8192]
            .iter()
            .all(|c| matches!(c, BodyChange::Insert { .. }))
    );
    assert!(matches!(
        changes.last(),
        Some(BodyChange::PendingRegions(_))
    ));
    assert!(
        sync.terrain_bindings()
            .values()
            .all(|v| v.len() == 1 && v[0].0 == next)
    );
}

#[test]
fn server_terrain_controller_sweep_survives_later_ticks_until_install_or_disable() {
    use engine_physics::{PhysicsCommand, WorldBounds};
    let (files, desc) = Files::new(2, 17, false);
    let system = files.open(false);
    let doc = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/{PATH}'\n[[objects]]\nid='player'\n[objects.transform]\nposition=[1,0.5,1]\n[objects.character_controller]\nradius=0.3\nheight=1.0\n"
    );
    let mut world =
        World::from_document(&SceneDocument::parse("character.rvescene", &doc).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let initial = prepare(&world, &system.handle(), desc);
    let mut rig = Rig::new(world, *initial);
    let body = rig.sync.bindings()[0].body;
    let old = rig.driver.world().body_pose(body).unwrap();
    let far = ChunkCoord::new(17, 0);
    let bounds = WorldBounds {
        min: glam::DVec3::ZERO,
        max: glam::DVec3::new(17. * 256. + 1., 1., 1.),
    };
    let request = || [(body, Some((bounds, u32::MAX)))].into();
    rig.tick_with(&[], request(), &[]);
    let start = Instant::now();
    while !rig.loaded(far) {
        rig.tick_with(&[], [(body, None)].into(), &[]);
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::yield_now();
    }
    assert_eq!(rig.driver.world().body_pose(body).unwrap(), old);
    rig.tick_with(&[], [(body, None)].into(), &[]);
    assert!(!rig.loaded(far));
    rig.tick_with(&[], request(), &[]);
    rig.tick_with(
        &[],
        Default::default(),
        &[PhysicsCommand::SetColliderEnabled {
            body,
            enabled: false,
        }],
    );
    assert_eq!(rig.sync.streamed_shape_coords(PATH).count(), 0);
    assert_eq!(rig.sample_count(), 0);
}

#[test]
fn server_terrain_sample_window_limits_all_observers_and_uses_the_seam_owner() {
    let (files, desc) = Files::new(12, 1, false);
    let system = files.open(false);
    let world = world(false, 1);
    let peers = desc
        .chunks
        .iter()
        .enumerate()
        .map(|(i, c)| {
            (
                i as u32 + 1,
                point(c.x as f64 * 256. + 1., c.z as f64 * 256. + 1.),
            )
        })
        .collect::<Vec<_>>();
    let initial = prepare(&world, &system.handle(), desc);
    let rig = Rig::new(world, *initial);
    let plan = demand::plan(
        &rig.table.server_terrains,
        &rig.sync,
        &rig.world,
        &[],
        &[],
        &peers,
        &Default::default(),
        &Default::default(),
    );
    assert_eq!(plan.samples.len(), SAMPLES);
    assert_eq!(plan.order.len(), SAMPLES);
    assert!(plan.shapes.is_empty());
    let seam = demand::plan(
        &rig.table.server_terrains,
        &rig.sync,
        &rig.world,
        &[],
        &[],
        &[(1, point(256., 256.))],
        &Default::default(),
        &Default::default(),
    );
    assert_eq!(seam.order[0], (0, ChunkCoord::new(0, 0)));
}

#[test]
fn server_terrain_budget_contention_keeps_a_working_support_and_retries_samples() {
    let (files, desc) = Files::new(1, 1, false);
    fs::write(files.0.join("hold.bin"), [0; 1024]).unwrap();
    let system = ResourceSystem::start(ResourceConfig {
        root: files.0.clone(),
        source_mode: SourceMode::Loose,
        worker_count: 1,
        queue_capacity: 16,
        max_memory_bytes: 1024,
        ..Default::default()
    })
    .unwrap();
    let h = system.handle();
    let world = world(true, 1);
    let mut initial = prepare(&world, &h, desc);
    let c = ChunkCoord::new(0, 0);
    let src = &initial.source;
    let (chunk, _, _) = read(&h, &src.manifest, c, None).unwrap();
    initial
        .shapes
        .push(TerrainChunkShape::from_chunk(&chunk, src.desc()).unwrap());
    let lease = h.read_all("/hold.bin").unwrap();
    // One worker and a completed stat guarantee an unreceived read result.
    h.stat("/hold.bin").unwrap().wait().unwrap();
    let calls = std::cell::Cell::new(0);
    let result = startup_read(&h, &src.manifest, c, src.revisions.get(&c), &|| {
        calls.set(calls.get() + 1);
        calls.get() > 4
    });
    assert!(matches!(result, Err(LoadError::Failed(_))));
    let mut rig = Rig::new(world, *initial);
    let before = h.stats().failed;
    let peers = [(1, point(10., 10.))];
    rig.settle(&peers, |_| h.stats().failed > before);
    assert!(rig.loaded(c));
    assert_eq!(rig.sample_count(), 0);
    drop(lease);
    rig.settle(&peers, |r| r.sample_count() == 1);
    assert!(rig.stream.failed.is_empty());
    assert!(rig.loaded(c));
}

#[test]
fn server_terrain_centers_precede_neighbors_for_every_body_and_owned_replica() {
    use engine_physics::{WorldBounds, query::TerrainMotion};
    let (files, desc) = Files::new(16, 1, false);
    let system = files.open(false);
    let world = world(false, 1);
    let mut initial = prepare(&world, &system.handle(), desc);
    let (tx, rx) = std::sync::mpsc::channel();
    Arc::get_mut(&mut initial.source).unwrap().resources =
        system.handle().with_job_hook(Arc::new(move |path, stat| {
            if !stat {
                let _ = tx.send(path.to_owned());
            }
        }));
    let mut rig = Rig::new(world, *initial);
    let centers = (0..16)
        .map(|i| ChunkCoord::new(i % 4 * 4 + 1, i / 4 * 4 + 1))
        .collect::<Vec<_>>();
    let peers = centers
        .iter()
        .map(|c| (7, point(c.x as f64 * 256. + 13., c.z as f64 * 256. + 23.)))
        .collect::<Vec<_>>();
    let moving = peers
        .iter()
        .map(|(_, p)| {
            let v = glam::DVec3::from_array(p.to_meters());
            TerrainMotion {
                bounds: WorldBounds { min: v, max: v },
                velocity: glam::Vec3::ZERO,
                mask: u32::MAX,
                dynamic: true,
                held: false,
            }
        })
        .map(body_demand)
        .collect::<Vec<_>>();
    for (bodies, observers) in [(&moving[..], &[][..]), (&[][..], &peers[..])] {
        let plan = demand::plan(
            &rig.table.server_terrains,
            &rig.sync,
            &rig.world,
            &[],
            bodies,
            observers,
            &Default::default(),
            &Default::default(),
        );
        assert_eq!(plan.samples.len(), SAMPLES);
        assert_eq!(plan.centers_end, 16);
        assert!(centers.iter().all(|&c| plan.order[..16].contains(&(0, c))));
    }
    rig.settle(&peers, |r| r.sample_count() >= 16);
    let reads = rx.try_iter().take(16).collect::<BTreeSet<_>>();
    for c in centers {
        assert!(
            reads.contains(&format!("ground.chunks/c_{}_{}.rvetchunk", c.x, c.z)),
            "{reads:?}"
        );
    }
}

#[test]
fn server_terrain_balances_peers_before_paths_without_window_churn() {
    let selection = || {
        let mut plan = demand::Plan::default();
        let mut centers = demand::Groups::default();
        for peer in 1..=64 {
            for path in 0..3 {
                centers.add(peer, (path, ChunkCoord::new(peer as i32, 0)));
            }
        }
        centers.admit(&mut plan, &[0; 3]);
        plan.samples
    };
    let keys = selection();
    assert_eq!(keys, selection());
    assert_eq!(keys.len(), 128);
    for x in 1..=64 {
        assert_eq!(keys.iter().filter(|(_, c)| c.x == x).count(), 2);
    }
    for i in 0..3 {
        assert!(keys.iter().filter(|(p, _)| *p == i).count() >= 42);
    }
}

fn scripted_world(count: usize, script: bool) -> World {
    let extra = if script {
        "[[assets]]\npath='/move.lua'\n"
    } else {
        ""
    };
    let mut doc = format!(
        "[[assets]]\npath='/{PATH}'\n{extra}[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/{PATH}'\n"
    );
    for i in 0..count {
        doc += &format!(
            "[[objects]]\nid='player{i}'\n[objects.transform]\nposition=[{},0.5,10]\n[objects.character_controller]\nradius=0.3\nheight=1.0\n",
            i * 256 + 10
        );
        if script {
            doc += "[[objects.lite_scripts]]\npath='/move.lua'\n";
        }
    }
    let mut world =
        World::from_document(&SceneDocument::parse("player.rvescene", &doc).unwrap()).unwrap();
    world.recalculate_world_matrices();
    world
}

#[test]
fn server_terrain_reads_missing_support_before_seven_resident_samples() {
    let (files, desc) = Files::new(8, 1, false);
    let system = files.open(false);
    let world = scripted_world(8, false);
    let mut initial = prepare(&world, &system.handle(), desc);
    let (tx, rx) = std::sync::mpsc::channel();
    Arc::get_mut(&mut initial.source).unwrap().resources =
        system.handle().with_job_hook(Arc::new(move |path, stat| {
            if !stat {
                let _ = tx.send(path.to_owned());
            }
        }));
    let missing = ChunkCoord::new(7, 0);
    initial.shapes.retain(|s| s.coord() != missing);
    assert_eq!(initial.shapes.len(), 7);
    let TerrainSnapshot::Regional { chunks, .. } = &mut initial.samples else {
        panic!()
    };
    *chunks = Default::default();
    let mut rig = Rig::new(world, *initial);
    rig.tick(&[]);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        "ground.chunks/c_7_0.rvetchunk"
    );
    rig.settle(&[], |r| r.loaded(missing));
}

#[test]
fn server_terrain_scene_reset_drops_old_replies_while_io_is_blocked() {
    let (files, desc) = Files::new(2, 17, false);
    let system = files.open(false);
    let world = world(true, 1);
    let mut initial = prepare(&world, &system.handle(), desc);
    let (started, arrived) = std::sync::mpsc::channel();
    let (release, gate) = flume::bounded(1);
    Arc::get_mut(&mut initial.source).unwrap().resources =
        system.handle().with_job_hook(Arc::new(move |path, stat| {
            if !stat && path.ends_with("c_0_0.rvetchunk") {
                let _ = started.send(());
                let _ = gate.recv_timeout(Duration::from_secs(5));
            }
        }));
    let mut rig = Rig::new(world, *initial);
    rig.tick(&[(1, point(10., 10.))]);
    arrived.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.stream.reset();
    release.send(()).unwrap();
    rig.settle(&[(2, point(17. * 256. + 10., 10.))], |r| {
        r.loaded(ChunkCoord::new(17, 0))
    });
    assert!(!rig.loaded(ChunkCoord::new(0, 0)));
    assert_eq!(rig.sample_count(), 1);
}

#[test]
fn server_terrain_activation_leaves_old_copies_until_an_ordinary_slot_is_released() {
    use engine_physics::{BodyDesc, BodyKind, ColliderDesc, ExactPose, PhysicsSceneBody, Shape};
    let (files, desc) = Files::new(1, 1, false);
    let system = files.open(false);
    let mut doc = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n[[objects]]\nid='spare'\n[objects.collider]\n"
    );
    for i in 0..4096 {
        doc += &format!(
            "[[objects]]\nid='t{i}'\nstatic=true\n[objects.transform]\nposition=[{},0,0]\n[objects.terrain]\nterrain='/{PATH}'\n",
            i * 512
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("budget.rvescene", &doc).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let last = world.handle("t4095").unwrap();
    let spare = world.handle("spare").unwrap();
    world.set_active(last, false).unwrap();
    let mut scene = physics(&world);
    let mut body = PhysicsSceneBody {
        object: world.handle("cam").unwrap(),
        desc: BodyDesc::new(
            BodyKind::Dynamic,
            ExactPose::IDENTITY,
            ColliderDesc::new(Shape::sphere(0.5).unwrap()),
        ),
        character_controller: None,
    };
    scene.bodies.clear();
    scene.bodies.push(body.clone());
    body.desc.collider.enabled = false;
    scene.bodies.resize(12289, body);
    scene.bodies.last_mut().unwrap().object = spare;
    let source = Arc::new(
        Source::validate(
            &system.handle(),
            VirtualPath::parse(PATH).unwrap(),
            desc,
            &|| false,
        )
        .unwrap(),
    );
    let mut cache = ShapeCache::default();
    cache.insert_terrain_index(PATH, source.index.clone());
    let c = ChunkCoord::new(0, 0);
    cache.set_streamed_chunks(
        PATH,
        vec![
            TerrainChunkShape::from_chunk(&TerrainChunk::new(c, 0).unwrap(), source.desc())
                .unwrap(),
        ],
    );
    let (mut driver, mut sync) = scene.build_with_terrains(&world, &mut cache).unwrap();
    let original = sync.terrain_bindings().clone();
    assert_eq!(original.len(), 4095);
    let mut table = GpuSceneTable::default();
    table.full_terrains.insert(
        PATH.into(),
        TerrainSnapshot::Regional {
            coverage: source.coverage.clone(),
            chunks: Default::default(),
            leaves: Default::default(),
            stale: Default::default(),
        },
    );
    table.server_terrains.push(source);
    let mut stream = Stream::new().unwrap();
    world.set_active(last, true).unwrap();
    let mut changes = sync
        .insert_objects(&world, &[last], &[], &mut cache)
        .unwrap();
    let mut commands = Vec::new();
    let snapshot = driver.world().query_snapshot().unwrap();
    stream
        .tick(
            &mut table,
            &world,
            &mut sync,
            &snapshot,
            &mut changes,
            &mut commands,
            Default::default(),
            &[],
        )
        .unwrap();
    assert!(matches!(
        changes.as_slice(),
        [BodyChange::PendingRegions(_)]
    ));
    assert!(
        original
            .iter()
            .all(|(o, b)| sync.terrain_bindings()[o] == *b)
    );
    assert!(sync.terrain_bindings()[&last].is_empty());
    driver
        .advance_step_with_changes(0., changes, commands)
        .unwrap();
    let mut changes = sync.remove_objects(&[spare]);
    let mut commands = Vec::new();
    let snapshot = driver.world().query_snapshot().unwrap();
    stream
        .tick(
            &mut table,
            &world,
            &mut sync,
            &snapshot,
            &mut changes,
            &mut commands,
            Default::default(),
            &[],
        )
        .unwrap();
    assert!(matches!(
        changes.as_slice(),
        [
            BodyChange::Remove { .. },
            BodyChange::Insert { .. },
            BodyChange::PendingRegions(_)
        ]
    ));
    driver
        .advance_step_with_changes(0., changes, commands)
        .unwrap();
    assert_eq!(sync.terrain_bindings()[&last].len(), 1);
    assert!(
        driver
            .world()
            .query_snapshot()
            .unwrap()
            .pending_regions()
            .is_empty()
    );
    let mut changes = sync.remove_objects(&[last]);
    changes.extend(
        sync.insert_objects(&world, &[last, spare], &[], &mut cache)
            .unwrap(),
    );
    driver.advance_step_with_changes(0., changes, []).unwrap();
    assert_eq!(sync.bindings().len(), 12289);
    assert!(sync.terrain_bindings()[&last].is_empty());
    assert!(driver.world().query_snapshot().is_ok());

    // Two apply_world_changes calls can enqueue independent batches for one step.
    let mut step = |driver: &mut StepDriver,
                    sync: &mut PhysicsSceneSync,
                    mut changes: Vec<BodyChange>,
                    mut commands: Vec<engine_physics::PhysicsCommand>| {
        let snapshot = driver.world().query_snapshot().unwrap();
        stream
            .tick(
                &mut table,
                &world,
                sync,
                &snapshot,
                &mut changes,
                &mut commands,
                Default::default(),
                &[],
            )
            .unwrap();
        assert!(matches!(
            changes.last(),
            Some(BodyChange::PendingRegions(_))
        ));
        assert_eq!(
            changes
                .iter()
                .filter(|c| matches!(c, BodyChange::PendingRegions(_)))
                .count(),
            1
        );
        for change in &changes {
            if let BodyChange::Remove { handle } = change {
                assert!(
                    snapshot.body_state(*handle).is_some(),
                    "removal of an unpublished binding"
                );
            }
        }
        driver
            .advance_step_with_changes(0., changes, commands)
            .unwrap();
        driver.world().query_snapshot().unwrap()
    };
    let changes = sync.remove_objects(&[last, spare]);
    step(&mut driver, &mut sync, changes, vec![]);
    assert_eq!(sync.bindings().len(), 12288);
    let mut changes = sync
        .insert_objects(&world, &[last], &[], &mut cache)
        .unwrap();
    assert_eq!(sync.terrain_bindings()[&last].len(), 1);
    changes.extend(
        sync.insert_objects(&world, &[spare], &[], &mut cache)
            .unwrap(),
    );
    let snap = step(&mut driver, &mut sync, changes, vec![]);
    assert!(
        original
            .iter()
            .all(|(o, b)| sync.terrain_bindings()[o] == *b)
    );
    assert!(sync.terrain_bindings()[&last].is_empty());
    assert_eq!(snap.pending_regions().regions().len(), 1);

    let changes = sync.remove_objects(&[spare]);
    let snap = step(&mut driver, &mut sync, changes, vec![]);
    assert!(snap.pending_regions().is_empty());
    let newest = sync.terrain_bindings()[&last].clone();
    assert_eq!(newest.len(), 1);
    // Shrink an already full set. The newest copy now supports the body,
    // so an unused installed copy must yield its slot instead.
    let changes = sync
        .insert_objects(&world, &[spare], &[], &mut cache)
        .unwrap();
    let teleport = engine_physics::PhysicsCommand::Teleport {
        body: sync.bindings()[0].body,
        pose: ExactPose::new(
            glam::Vec3::new(4095. * 512. + 10., 0., 10.),
            glam::Quat::IDENTITY,
        )
        .unwrap(),
    };
    let snap = step(&mut driver, &mut sync, changes, vec![teleport]);
    assert_eq!(sync.terrain_bindings()[&last], newest);
    assert_eq!(
        sync.terrain_bindings()
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        4095
    );
    assert_eq!(snap.pending_regions().regions().len(), 1);
    assert!(
        !snap.pending_regions().regions()[0].overlaps(engine_physics::WorldBounds {
            min: glam::DVec3::new(4095. * 512., -1., 0.),
            max: glam::DVec3::new(4095. * 512. + 256., 1., 256.)
        })
    );
    let changes = sync.remove_objects(&[spare]);
    let snap = step(&mut driver, &mut sync, changes, vec![]);
    assert!(snap.pending_regions().is_empty());
}

#[test]
fn server_terrain_script_commit_and_rollback_control_sweeps_and_layers() {
    use engine_physics::{QueryFilter, Ray, WorldBounds};
    use engine_script::{ScriptHost, ScriptTime};
    use glam::{DVec3, Vec3};
    let (files, desc) = Files::new(2, 17, false);
    let system = files.open(false);
    for rollback in [true, false] {
        let world = scripted_world(1, true);
        let initial = prepare(&world, &system.handle(), desc.clone());
        let mut rig = Rig::new(world, *initial);
        let fail = if rollback { "error('rollback')" } else { "" };
        let lua = format!(
            "local s={{}}; function s:on_update() assert(rve.find('ground'):set_layer(3)); rve.find('player0'):move({{x=4352,y=0,z=0}}); {fail} end; return s"
        );
        let mut host = ScriptHost::load(
            &rig.world,
            "player.rvescene",
            &[("move.lua".to_owned(), lua)].into(),
            None,
        )
        .unwrap();
        let body = rig.sync.bindings()[0].body;
        let old = rig.driver.world().body_pose(body).unwrap();
        let snapshot = rig.driver.world().query_snapshot().unwrap();
        host.set_physics_snapshot_with_sync(snapshot, &rig.sync);
        host.start(&mut rig.world, ScriptTime::default());
        host.update(&mut rig.world, 1. / 60., ScriptTime::default());
        let mut commands = host.drain_physics_commands();
        commands.extend(rig.sync.sync_world_commands(&mut rig.world).unwrap());
        let requests = host.drain_terrain_controllers(rig.sync.bindings());
        assert_eq!(requests[&body].is_some(), !rollback);
        rig.tick_with(&[], requests, &commands);
        let distant = ChunkCoord::new(17, 0);
        let query = WorldBounds {
            min: DVec3::new(4360., -1., 1.),
            max: DVec3::new(4361., 1., 2.),
        };
        let snap = rig.driver.world().query_snapshot().unwrap();
        assert_eq!(
            snap.pending_regions().overlaps_layers(query, 1 << 3),
            !rollback
        );
        assert_eq!(snap.pending_regions().overlaps_layers(query, 1), rollback);
        let check_layer = |rig: &Rig, x: f32| {
            let snap = rig.driver.world().query_snapshot().unwrap();
            let ray = Ray::new(Vec3::new(x, 10., 30.), -Vec3::Y, 20.).unwrap();
            let hit = |layer_mask| {
                snap.raycast(
                    &ray,
                    QueryFilter {
                        layer_mask,
                        ..Default::default()
                    },
                )
                .unwrap()
                .is_some()
            };
            assert_eq!(hit(1 << 3), !rollback);
            assert_eq!(hit(1), rollback);
        };
        check_layer(&rig, 30.);
        if rollback {
            assert!(!rig.loaded(distant));
            continue;
        }
        let start = Instant::now();
        while !rig.loaded(distant) {
            host.set_physics_snapshot_with_sync(
                rig.driver.world().query_snapshot().unwrap(),
                &rig.sync,
            );
            let requests = host.drain_terrain_controllers(rig.sync.bindings());
            rig.tick_with(&[], requests, &[]);
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        check_layer(&rig, 4382.);
        assert_eq!(rig.driver.world().body_pose(body).unwrap(), old);
    }
}

#[test]
fn server_terrain_repeated_velocity_keeps_the_same_128_samples() {
    let (files, mut desc) = Files::new(12, 3, false);
    desc.chunks.truncate(SAMPLES + 1);
    let system = files.open(false);
    let h = system.handle();
    let mut doc = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/{PATH}'\ncollides=false\n"
    );
    for (i, c) in desc.chunks.iter().enumerate() {
        doc += &format!(
            "[[objects]]\nid='b{i}'\n[objects.transform]\nposition=[{},0,{}]\n[objects.collider]\n[objects.rigid_body]\nkind='dynamic'\n",
            c.x * 256 + 10,
            c.z * 256 + 10
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("stationary.rvescene", &doc).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let initial = prepare(&world, &h, desc);
    let mut rig = Rig::new(world, *initial);
    rig.settle(&[], |r| r.sample_count() == SAMPLES);
    let reads = h.stats().completed;
    let command = engine_physics::PhysicsCommand::SetVelocity {
        body: rig.sync.bindings()[0].body,
        velocity: glam::Vec3::ZERO,
    };
    for _ in 0..4 {
        rig.tick_with(&[], Default::default(), &[command]);
        assert_eq!(rig.sample_count(), SAMPLES);
        rig.tick(&[]);
        assert_eq!(rig.sample_count(), SAMPLES);
    }
    assert_eq!(h.stats().completed, reads);
}

// The two coordinates are 384 m apart. Only one fits with 2049 copies.
fn sparse_supports(system: &ResourceSystem, mut desc: TerrainDesc, extra: &str) -> Rig {
    desc.cell_size = 0.25;
    desc.chunks.retain(|c| c.z == 0);
    let mut doc = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='cam'\n[objects.camera]\nactive=true\n{extra}"
    );
    for i in 0..2049 {
        doc += &format!(
            "[[objects]]\nid='ground{i}'\nstatic=true\n[objects.transform]\nposition=[{},0,0]\n[objects.terrain]\nterrain='/{PATH}'\n",
            i * 1024
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("sparse.rvescene", &doc).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let initial = prepare(&world, &system.handle(), desc);
    assert_eq!(initial.shapes.len(), 1);
    Rig::new(world, *initial)
}

#[test]
fn server_terrain_held_body_samples_its_position_instead_of_the_gap() {
    let (files, desc) = Files::new(2, 6, false);
    let system = files.open(false);
    let mut rig = sparse_supports(
        &system,
        desc,
        "[[objects]]\nid='body'\n[objects.transform]\nposition=[10,0.5,10]\n[objects.collider]\nshape='sphere'\nradius=0.5\n[objects.rigid_body]\nkind='dynamic'\n",
    );
    let body = rig.sync.bindings()[0].body;
    rig.driver
        .advance_step(
            1. / 60.,
            [engine_physics::PhysicsCommand::SetVelocity {
                body,
                velocity: glam::Vec3::X * 384. * 60.,
            }],
        )
        .unwrap();
    assert_eq!(rig.driver.world().body_is_held(body), Some(true));
    let snap = rig.driver.world().query_snapshot().unwrap();
    let repeat = engine_physics::PhysicsCommand::SetVelocity {
        body,
        velocity: rig.driver.world().body_velocity(body).unwrap(),
    };
    for commands in [&[][..], &[repeat][..]] {
        let demand = snap
            .terrain_demand_by_body([], commands, rig.sync.bindings())
            .unwrap()[0];
        assert!((demand.motion.bounds.center().x - 202.).abs() < 0.001);
        assert!((demand.current.center().x - 10.).abs() < 0.001);
        rig.tick_with(&[], Default::default(), commands);
        assert!(rig.loaded(ChunkCoord::new(0, 0)));
        assert!(rig.table.full_terrains[PATH].is_loaded_exact([0.; 3], 10., 10.));
    }
}

#[test]
fn server_terrain_controller_layer_filters_saved_and_new_sweeps() {
    use engine_physics::{ExactPose, PhysicsCommand, WorldBounds};
    let (files, desc) = Files::new(2, 6, false);
    let system = files.open(false);
    for saved in [true, false] {
        let mut rig = sparse_supports(
            &system,
            desc.clone(),
            "[[objects]]\nid='actor'\n[objects.transform]\nposition=[10,0.5,10]\n[objects.character_controller]\nradius=0.3\nheight=1.0\n[[objects]]\nid='crate'\n[objects.transform]\nposition=[394,100,10]\n[objects.collider]\n[objects.rigid_body]\nkind='dynamic'\n",
        );
        let mut masks = [u32::MAX; 32];
        masks[0] &= !(1 << 3);
        rig.driver.world_mut().set_collision_matrix(masks);
        let actor = rig.sync.bindings()[0].body;
        let other = rig.sync.bindings()[1].body;
        let pose = rig.driver.world().body_pose(actor).unwrap();
        let sweep = Some((
            WorldBounds {
                min: glam::DVec3::ZERO,
                max: glam::DVec3::new(395., 1., 11.),
            },
            u32::MAX,
        ));
        if saved {
            rig.tick_with(&[], [(actor, sweep)].into(), &[]);
        }
        let commands = [
            PhysicsCommand::SetLayer {
                body: actor,
                layer: 3,
            },
            PhysicsCommand::Teleport {
                body: other,
                pose: ExactPose::new(glam::Vec3::new(394., 0.5, 10.), glam::Quat::IDENTITY)
                    .unwrap(),
            },
        ];
        rig.tick_with(
            &[],
            [(actor, if saved { None } else { sweep })].into(),
            &commands,
        );
        assert!(!rig.loaded(ChunkCoord::new(0, 0)), "saved={saved}");
        let start = Instant::now();
        while !rig.loaded(ChunkCoord::new(6, 0)) {
            rig.tick_with(&[], [(actor, None)].into(), &[]);
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        assert_eq!(rig.driver.world().body_pose(actor).unwrap(), pose);
    }
}

fn report_rss(stage: &str) {
    #[cfg(target_os = "macos")]
    {
        let ps = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        assert!(ps.status.success());
        let kib = std::str::from_utf8(&ps.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap();
        eprintln!("{stage} rss_kib={kib}");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = stage;
}

fn measure(side: i32, stride: i32, packed: bool) {
    let (files, desc) = Files::new(side, stride, packed);
    let system = files.open(packed);
    let h = system.handle();
    let origins = [
        point(1e7 + 0.01, -1e7 - 0.01),
        point(-1e7 - 0.01, 1e7 + 0.01),
    ];
    let mut scene = format!(
        "[[assets]]\npath='/{PATH}'\n[[objects]]\nid='camera'\n[objects.camera]\nactive=true\n"
    );
    for (i, p) in origins.iter().enumerate() {
        let (sector, offset) = p.parts();
        scene += &format!(
            "[[objects]]\nid='ground{i}'\nstatic=true\n[objects.transform]\nposition_parts={{sector={sector:?},offset={offset:?}}}\n[objects.terrain]\nterrain='/{PATH}'\n"
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("large.rvescene", &scene).unwrap()).unwrap();
    world.recalculate_world_matrices();
    let start = Instant::now();
    let initial = prepare(&world, &h, desc);
    let mut cache = ShapeCache::default();
    cache.insert_terrain_index(PATH, initial.source.index.clone());
    let hash = engine_physics::streamed_terrain_digest(
        &world,
        &cache,
        |_, c| initial.source.field(c),
        &|| false,
    )
    .unwrap();
    assert!(hash.is_some());
    let mut rig = Rig::new(world, *initial);
    let startup = start.elapsed();
    report_rss("startup");
    let stats = h.stats();
    let far = (side - 1) * stride;
    let mut peers = [
        (1, origins[0].translated([0.01, 0., 0.01]).unwrap()),
        (
            2,
            origins[1]
                .translated([f64::from(far) * 256. + 0.01, 0., 0.01])
                .unwrap(),
        ),
    ];
    let a = ChunkCoord::new(0, 0);
    let b = ChunkCoord::new(far, 0);
    let window = if stride == 1 { 8 } else { 2 };
    rig.settle(&peers, |r| {
        r.loaded(a) && r.loaded(b) && r.sample_count() == window
    });
    let origin = origins[0].to_meters();
    let view = &rig.table.full_terrains[PATH];
    assert!(view.is_loaded_exact(origin, origin[0] + 0.01, origin[2] + 0.01));
    assert!(!view.is_loaded_exact(origin, origin[0] - 0.01, origin[2] + 0.01));
    report_rss("stable");
    let mut times = Vec::new();
    for _ in 0..256 {
        times.push(rig.tick(&peers));
    }
    times.sort();
    let max_samples = rig.sample_count();
    let max_shapes = rig.sync.streamed_shape_coords(PATH).count();
    assert!(max_samples <= SAMPLES);
    assert!(max_shapes <= 16);
    peers[0].1 = origins[0]
        .translated([1., 0., f64::from(far) * 256. + 1.])
        .unwrap();
    rig.settle(&peers, |r| {
        r.loaded(ChunkCoord::new(0, far)) && !r.loaded(a) && r.sample_count() == window
    });
    let unload = rig.tick(&[]);
    assert_eq!(rig.sample_count(), 0);
    assert_eq!(rig.sync.streamed_shape_coords(PATH).count(), 0);
    report_rss("unloaded");
    let end = h.stats();
    eprintln!(
        "server chunks={} stride={stride} packed={packed} startup={startup:?} startup_ops={} startup_bytes={} window_ops={} window_bytes={} p50={:?} p99={:?} max={:?} unload={unload:?} samples={max_samples} shapes={max_shapes}",
        side * side,
        stats.completed,
        stats.bytes,
        end.completed - stats.completed,
        end.bytes - stats.bytes,
        times[128],
        times[253],
        times[255]
    );
}

#[test]
#[ignore = "real CPU validation and streaming at both distant origins"]
fn server_terrain_world_4096() {
    measure(64, 1, false);
    measure(64, 17, true);
}
#[test]
#[ignore = "real CPU validation of 16384 source chunks"]
fn server_terrain_world_16384() {
    measure(128, 1, false);
}

#[test]
#[ignore = "holds 4096 distinct height fields plus staging, about 1 GiB"]
fn server_terrain_fields_4096() {
    let (files, mut desc) = Files::new(1, 1, false);
    let system = files.open(false);
    let world = world(true, 1);
    desc.chunks = (0..4096 + STAGING as i32)
        .map(|x| ChunkCoord::new(x, 0))
        .collect();
    let mut cache = ShapeCache::default();
    cache.insert_regional_terrain(PATH, &desc);
    let (_, mut sync) = physics(&world)
        .build_with_terrains(&world, &mut cache)
        .unwrap();
    let started = Instant::now();
    let generate = |c: ChunkCoord| {
        let mut chunk = TerrainChunk::new(c, 0).unwrap();
        chunk.set_height_q(1, 1, i64::from(c.x)).unwrap();
        let shape = TerrainChunkShape::from_chunk(&chunk, &desc).unwrap();
        (chunk, shape)
    };
    let shapes = desc.chunks[..4096].iter().map(|&c| generate(c).1).collect();
    let delta = sync.insert_terrain_chunks(PATH, shapes).unwrap();
    assert_eq!(delta.len(), 4097);
    let loaded = started.elapsed();
    let staged = desc.chunks[4096..]
        .iter()
        .map(|&c| generate(c))
        .collect::<Vec<_>>();
    let start = Instant::now();
    let changes = sync
        .replace_terrain_chunks(
            PATH,
            &desc.chunks[..STAGING],
            staged.iter().map(|v| v.1.clone()).collect(),
            None,
        )
        .unwrap();
    eprintln!(
        "4096 unique fields load={loaded:?} staged={} exchange={:?}",
        staged.len(),
        start.elapsed()
    );
    assert_eq!(changes.len(), STAGING * 2 + 1);
    assert_eq!(sync.streamed_shape_coords(PATH).count(), 4096);
    std::hint::black_box((delta, staged, system));
}
