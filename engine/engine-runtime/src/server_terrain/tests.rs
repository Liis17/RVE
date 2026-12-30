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
        let start = Instant::now();
        self.stream
            .tick(
                &mut self.table,
                &self.world,
                &mut self.sync,
                &snapshot,
                &mut changes,
                commands,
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
        demand::plan(
            &rig.table.server_terrains,
            &rig.sync,
            &rig.world,
            moving,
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
        &[(1, point(256., 256.))],
        &Default::default(),
        &Default::default(),
    );
    assert_eq!(seam.order[0], (0, ChunkCoord::new(0, 0)));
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
