use super::*;
use engine_nav::{NavRead, NavReadError, PathError, PathResult, PathStatus, RaycastResult};
use engine_physics::ModelMesh;
use engine_scene::SceneDocument;
use engine_terrain::{CHUNK_CELLS, ChunkCoord, TerrainDesc, TerrainLayer};
use glam::Vec3;
use std::sync::atomic::{AtomicUsize, Ordering};

const FLOOR: &str = "[[objects]]\nid='floor'\n[objects.transform]\nposition=[0,-0.5,0]\n\
     [objects.collider]\nshape='box'\nhalf_extents=[8,0.5,8]\n";

fn world(navigation: &str, objects: &str) -> World {
    let source = format!(
        "[navigation]\n{navigation}\n[[assets]]\npath='/models/wall.fbx'\n\
         [[assets]]\npath='/ground.rveterrain'\n\
         [[objects]]\nid='camera'\n[objects.camera]\n{objects}"
    );
    let document = SceneDocument::parse("nav.rvescene", &source).unwrap();
    World::from_document(&document).unwrap()
}

fn inputs<'a>(world: &'a World, models: &'a [ModelGeometry]) -> NavInputs<'a> {
    NavInputs {
        world,
        models,
        terrain: &|_| None,
    }
}

fn bake_bytes(
    inputs: NavInputs<'_>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<u8>, NavSceneError> {
    let mut output = Cursor::new(Vec::new());
    bake(inputs, &mut output, cancelled)?;
    Ok(output.into_inner())
}

struct Memory(Vec<u8>);

impl NavReader for Memory {
    fn read(&self, range: std::ops::Range<u64>) -> NavRead {
        let bytes = self.0.get(range.start as usize..range.end as usize);
        let error = || NavReadError::Failed("out of range".to_owned());
        Box::pin(std::future::ready(
            bytes.map(<[u8]>::to_vec).ok_or_else(error),
        ))
    }
}

/// Целая сетка и сетка для запросов из одного файла: их ответы сверяются.
struct Baked {
    whole: NavGraph,
    map: NavMap,
}

impl Baked {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            whole: load(&bytes, None).unwrap(),
            map: open(Arc::new(Memory(bytes)), None).unwrap(),
        }
    }

    fn find_path(&self, from: Vec3, to: Vec3) -> Result<PathResult, PathError> {
        let whole = self.whole.find_path(from, to);
        let path = match self.map.find_path(from.as_dvec3(), to.as_dvec3()) {
            Ok(path) => Ok(PathResult {
                status: path.status,
                points: path.points.iter().map(|point| point.as_vec3()).collect(),
            }),
            Err(engine_nav::NavQueryError::Path(error)) => Err(error),
            Err(error) => panic!("a small mesh answers at once: {error:?}"),
        };
        match (&path, &whole) {
            (Ok(path), Ok(whole)) => assert_eq!(path.status, whole.status),
            _ => assert_eq!(path, whole),
        }
        path
    }

    fn raycast(&self, from: Vec3, to: Vec3) -> RaycastResult {
        self.whole.raycast(from, to)
    }
}

fn graph(world: &World, models: &[ModelGeometry]) -> Baked {
    Baked::new(bake_bytes(inputs(world, models), &|| false).unwrap())
}

/// Стена 1 x 4 x 1 с основанием в начале координат.
fn wall_model() -> ModelGeometry {
    let positions = (0..8)
        .map(|index| {
            Vec3::new(
                if index & 1 == 0 { -0.5 } else { 0.5 },
                if index & 2 == 0 { 0.0 } else { 4.0 },
                if index & 4 == 0 { -0.5 } else { 0.5 },
            )
        })
        .collect();
    let indices = vec![
        0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5, 0, 1, 5, 0, 5, 4,
        2, 6, 7, 2, 7, 3,
    ];
    ModelGeometry {
        path: "models/wall.fbx".to_owned(),
        meshes: vec![ModelMesh { positions, indices }],
    }
}

/// Перегородка от края z = -8 до z = 4 по плоскости x = 0.
fn wall(collider: &str) -> String {
    format!(
        "[[objects]]\nid='wall'\n[objects.transform]\nposition=[0,0,-2]\nscale=[1,1,12]\n\
         [objects.mesh_renderer]\nmodel='/models/wall.fbx'\n[objects.collider]\n{collider}\n"
    )
}

const BOX_WALL: &str = "shape='box'\nhalf_extents=[0.5,2,0.5]\noffset=[0,2,0]";

/// Прямая видимость физики: от сетки и её растеризации не зависит.
fn physics_clear(world: &World, models: &[ModelGeometry], points: &[Vec3]) -> bool {
    let desc =
        engine_physics::PhysicsSceneDesc::from_world(world, models, Vec3::ZERO, 60, 1).unwrap();
    points.windows(2).all(|pair| {
        let from = pair[0] + Vec3::Y;
        let delta = pair[1] - pair[0];
        let ray = engine_physics::Ray::new(from, delta.normalize(), delta.length()).unwrap();
        desc.bodies.iter().all(|body| {
            let collider = &body.desc.collider;
            let mut pose = body.desc.pose;
            pose.position += pose.rotation * collider.offset;
            engine_physics::raycast(&ray, &collider.shape, pose.to_pose())
                .unwrap()
                .is_none()
        })
    })
}

#[test]
fn path_goes_around_a_wall_of_every_collider_kind() {
    let models = [wall_model()];
    for collider in [BOX_WALL, "shape='convex_mesh'", "shape='triangle_mesh'"] {
        let world = world("agent_radius=0.3", &format!("{FLOOR}{}", wall(collider)));
        let graph = graph(&world, &models);
        let from = Vec3::new(-4.0, 0.0, -4.0);
        let to = Vec3::new(4.0, 0.0, -4.0);
        let path = graph.find_path(from, to).unwrap();
        assert_eq!(path.status, PathStatus::Found, "{collider}");
        assert!(path.points.len() > 2, "{collider}: {:?}", path.points);
        assert!(path.points.iter().any(|point| point.z > 4.0), "{collider}");
        for pair in path.points.windows(2) {
            assert_eq!(graph.raycast(pair[0], pair[1]), RaycastResult::Clear);
        }
        assert!(!physics_clear(&world, &models, &[from, to]));
        assert!(physics_clear(&world, &models, &path.points), "{collider}");
    }
}

#[test]
fn rotated_and_scaled_parent_moves_the_wall() {
    // Поворот родителя на 90 градусов кладёт перегородку вдоль X.
    let objects = format!(
        "{FLOOR}[[objects]]\nid='pivot'\n[objects.transform]\nrotation=[0,90,0]\nscale=[2,2,2]\n\
         [[objects]]\nid='wall'\nparent='pivot'\n[objects.collider]\nshape='box'\n\
         half_extents=[0.25,1,5]\noffset=[0,1,0]\n"
    );
    let world = world("", &objects);
    let graph = graph(&world, &[]);
    let across = graph
        .find_path(Vec3::new(0.0, 0.0, -4.0), Vec3::new(0.0, 0.0, 4.0))
        .unwrap();
    assert_eq!(across.status, PathStatus::Partial);
    let along = graph
        .find_path(Vec3::new(-4.0, 0.0, 4.0), Vec3::new(4.0, 0.0, 4.0))
        .unwrap();
    assert_eq!(along.status, PathStatus::Found);
}

#[test]
fn moving_trigger_inactive_and_masked_objects_do_not_block() {
    let variants = [
        "[objects.rigid_body]\nkind='dynamic'\n",
        "[objects.rigid_body]\nkind='kinematic'\n",
    ];
    let wall = |head: &str, collider: &str, tail: &str| {
        format!(
            "{FLOOR}[[objects]]\nid='wall'\n{head}\n[objects.collider]\nshape='box'\n\
             half_extents=[0.5,2,8]\noffset=[0,2,0]\n{collider}\n{tail}"
        )
    };
    let mut scenes = variants
        .map(|body| wall("", "", body))
        .into_iter()
        .collect::<Vec<_>>();
    scenes.push(wall("", "trigger=true", ""));
    scenes.push(wall("active=false", "", ""));
    scenes.push(wall("layer=3", "", ""));
    scenes.push(format!(
        "{FLOOR}[[objects]]\nid='platform'\n[objects.rigid_body]\nkind='kinematic'\n\
         [objects.collider]\nshape='box'\ntrigger=true\n[[objects]]\nid='wall'\nparent='platform'\n\
         [objects.collider]\nshape='box'\nhalf_extents=[0.5,2,8]\noffset=[0,2,0]\n"
    ));
    let from = Vec3::new(-4.0, 0.0, 0.0);
    let to = Vec3::new(4.0, 0.0, 0.0);
    let blocked = world("layer_mask=1", &wall("", "", ""));
    let partial = graph(&blocked, &[]).find_path(from, to).unwrap();
    assert_eq!(partial.status, PathStatus::Partial);
    for objects in scenes {
        let world = world("layer_mask=1", &objects);
        let path = graph(&world, &[]).find_path(from, to).unwrap();
        assert_eq!(path.status, PathStatus::Found, "{objects}");
        assert_eq!(path.points.len(), 2, "{objects}");
    }
}

#[test]
fn ramps_and_steps_follow_the_agent_limits() {
    for (slope, status) in [(20.0_f32, PathStatus::Found), (60.0, PathStatus::Partial)] {
        // Тонкая плита поднимается вдоль +X от начала координат.
        let half = 4.0;
        let (sin, cos) = slope.to_radians().sin_cos();
        let center = [half * cos + 0.1 * sin, half * sin - 0.1 * cos];
        let objects = format!(
            "{FLOOR}[[objects]]\nid='ramp'\n[objects.transform]\nposition=[{},{},0]\n\
             rotation=[0,0,{slope}]\n[objects.collider]\nshape='box'\nhalf_extents=[{half},0.1,3]\n",
            center[0], center[1]
        );
        let world = world("", &objects);
        let goal = Vec3::new(6.0 * cos, 6.0 * sin, 0.0);
        let path = graph(&world, &[])
            .find_path(Vec3::new(-4.0, 0.0, 0.0), goal)
            .unwrap();
        assert_eq!(path.status, status, "slope {slope}");
    }
    for (height, status) in [(0.2_f32, PathStatus::Found), (0.6, PathStatus::Partial)] {
        let objects = format!(
            "{FLOOR}[[objects]]\nid='step'\n[objects.transform]\nposition=[4,{},0]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[4,{},8]\n",
            height * 0.5,
            height * 0.5
        );
        let world = world("", &objects);
        let path = graph(&world, &[])
            .find_path(Vec3::new(-4.0, 0.0, 0.0), Vec3::new(4.0, height, 0.0))
            .unwrap();
        assert_eq!(path.status, status, "step {height}");
    }
}

fn terrain(ridge: bool) -> Terrain {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
    desc.chunks.push(ChunkCoord::new(0, 0));
    let step = desc.height_step;
    let mut terrain = Terrain::new(desc).unwrap();
    if ridge {
        for z in 0..=CHUNK_CELLS as i64 {
            terrain.set_height_q(40, z, (20.0 / step) as i64).unwrap();
        }
    }
    terrain
}

const GROUND: &str =
    "[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\n";

#[test]
fn terrain_is_walkable_and_a_steep_ridge_splits_it() {
    let world = world("cell_size=0.5\nagent_radius=0.5", GROUND);
    assert_eq!(
        collider_terrains(&world),
        BTreeSet::from(["ground.rveterrain".to_owned()])
    );
    for (ridge, status) in [(false, PathStatus::Found), (true, PathStatus::Partial)] {
        let terrain = terrain(ridge);
        let cell = terrain.desc().cell_size as f32;
        let lookup = |path: &str| (path == "ground.rveterrain").then_some(&terrain);
        let inputs = NavInputs {
            world: &world,
            models: &[],
            terrain: &lookup,
        };
        let graph = Baked::new(bake_bytes(inputs, &|| false).unwrap());
        let path = graph
            .find_path(
                Vec3::new(20.0 * cell, 0.0, 20.0 * cell),
                Vec3::new(80.0 * cell, 0.0, 20.0 * cell),
            )
            .unwrap();
        assert_eq!(path.status, status, "ridge {ridge}");
    }
    let missing = bake_bytes(inputs(&world, &[]), &|| false).unwrap_err();
    assert!(missing.to_string().contains("ground"), "{missing}");
}

#[test]
fn hash_covers_every_input_and_ignores_the_rest() {
    let models = [wall_model()];
    let base_objects = format!("{FLOOR}{}", wall("shape='triangle_mesh'"));
    let hash = |navigation: &str, objects: &str, models: &[ModelGeometry]| {
        input_hash(inputs(&world(navigation, objects), models)).unwrap()
    };
    let base = hash("", &base_objects, &models);
    assert_eq!(base, hash("", &base_objects, &models));

    // Видимый объект без коллайдера и другие имена не меняют сетку.
    let decorated = format!("{base_objects}[[objects]]\nid='lamp'\n[objects.point_light]\n");
    assert_eq!(base, hash("", &decorated, &models));

    let mut changed = vec![
        hash("agent_radius=0.5", &base_objects, &models),
        hash("", &base_objects.replace("[0,0,-2]", "[0,0,-3]"), &models),
        hash("", &base_objects.replace("[8,0.5,8]", "[9,0.5,8]"), &models),
        hash("", &base_objects.replace("triangle", "convex"), &models),
        hash("", FLOOR, &models),
    ];
    let mut edited = wall_model();
    edited.meshes[0].positions[0].x -= 0.25;
    changed.push(hash("", &base_objects, &[edited]));
    for other in changed {
        assert_ne!(base, other);
    }
}

#[test]
fn terrain_hash_follows_heights() {
    let world = world("", GROUND);
    let hash = |terrain: &Terrain| {
        input_hash(NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| Some(terrain),
        })
        .unwrap()
    };
    assert_eq!(hash(&terrain(false)), hash(&terrain(false)));
    assert_ne!(hash(&terrain(false)), hash(&terrain(true)));
}

#[test]
fn load_checks_the_hash_and_the_format() {
    let world = world("", FLOOR);
    let hash = input_hash(inputs(&world, &[])).unwrap();
    let bytes = bake_bytes(inputs(&world, &[]), &|| false).unwrap();
    assert_eq!(bytes, bake_bytes(inputs(&world, &[]), &|| false).unwrap());
    let verified = |hash| verify(&mut Cursor::new(&bytes), hash, &|| false);
    assert_eq!(verified(hash), Ok(true));
    assert_eq!(verified([1; 32]), Ok(false));
    let opened = |hash| open(Arc::new(Memory(bytes.clone())), Some(hash));
    assert!(opened(hash).is_ok());
    assert_eq!(opened([1; 32]).err(), Some(NavSceneError::Stale));

    assert!(load(&bytes, Some(hash)).is_ok());
    assert!(load(&bytes, None).is_ok());
    let error = |bytes: &[u8], hash| load(bytes, hash).err().unwrap();
    assert_eq!(error(&bytes, Some([1; 32])), NavSceneError::Stale);
    assert_eq!(
        error(&bytes[..bytes.len() - 1], Some(hash)),
        NavSceneError::Format(NavFormatError::Truncated)
    );
    assert_eq!(
        error(b"not a mesh", None),
        NavSceneError::Format(NavFormatError::InvalidMagic)
    );
    let mut foreign = bytes.clone();
    foreign[0] ^= 0xff;
    assert_eq!(
        error(&foreign, None),
        NavSceneError::Format(NavFormatError::InvalidMagic)
    );
}

#[test]
fn start_outside_the_mesh_is_an_error() {
    let world = world("", FLOOR);
    let result = graph(&world, &[]).find_path(Vec3::new(50.0, 0.0, 0.0), Vec3::ZERO);
    assert_eq!(result, Err(PathError::StartOffMesh));
}

#[test]
fn missing_section_model_and_cancellation_are_reported() {
    let document =
        SceneDocument::parse("plain", "[[objects]]\nid='camera'\n[objects.camera]\n").unwrap();
    let plain = World::from_document(&document).unwrap();
    assert_eq!(
        bake_bytes(inputs(&plain, &[]), &|| false).unwrap_err(),
        NavSceneError::Disabled
    );

    let world = world("", &format!("{FLOOR}{}", wall("shape='triangle_mesh'")));
    assert_eq!(
        collider_models(&world),
        BTreeSet::from(["models/wall.fbx".to_owned()])
    );
    let error = bake_bytes(inputs(&world, &[]), &|| false).unwrap_err();
    assert!(error.to_string().contains("wall"), "{error}");
    assert_eq!(
        bake_bytes(inputs(&world, &[wall_model()]), &|| true).unwrap_err(),
        NavSceneError::Bake(BakeError::Cancelled)
    );
}

#[test]
fn sidecar_path_replaces_the_scene_extension() {
    assert_eq!(
        sidecar_path(Path::new("Levels/room.rvescene")),
        Some(PathBuf::from("Levels/room.rvenav"))
    );
    assert_eq!(sidecar_path(Path::new("room.rveprefab")), None);
}

fn far_text(sector: i32, offset: f32) -> String {
    let up = -sector;
    format!("position_parts={{sector=[{sector},{up},{sector}],offset=[{offset},0.25,-3.5]}}")
}

#[test]
fn a_distant_centimetre_changes_the_hash_and_the_path_stays_exact() {
    let scene = |sector: i32, offset: f32| {
        let objects = format!(
            "[[objects]]\nid='area'\n[objects.transform]\n{}\n\
             [[objects]]\nid='floor'\nparent='area'\n[objects.transform]\nposition=[0,-0.5,0]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[40,0.5,40]\n\
             [[objects]]\nid='wall'\nparent='area'\n[objects.transform]\nposition=[0,0,-10]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[0.52,3,31]\n",
            far_text(sector, offset)
        );
        world("agent_radius=0.3", &objects)
    };
    let hash = |world: &World| input_hash(inputs(world, &[])).unwrap();
    for sector in [9766, -9766] {
        let base = scene(sector, 100.0);
        let moved = scene(sector, 100.01);
        assert_eq!(hash(&base), hash(&scene(sector, 100.0)));
        assert_ne!(hash(&base), hash(&moved));

        let [x, y, z] = [sector, -sector, sector].map(|sector| f64::from(sector) * 1024.0);
        let area = DVec3::new(x + 100.0, y + 0.25, z - 3.5);
        let (from, to) = (DVec3::new(-20.0, 0.0, -5.0), DVec3::new(20.0, 0.0, -5.0));
        let bytes = bake_bytes(inputs(&base, &[]), &|| false).unwrap();
        let map = open(Arc::new(Memory(bytes)), None).unwrap();
        let path = map.find_path(area + from, area + to).unwrap();
        assert_eq!(path.status, PathStatus::Found);
        assert!(path.points[0].distance(area + from) < 1.0e-6);
        assert!(path.points[path.points.len() - 1].distance(area + to) < 1.0e-6);
        for point in &path.points {
            assert!((point.y - area.y).abs() < 1.0e-6, "{point}");
        }
        // Стена, радиус и клетка: обход проходит не ближе радиуса и не дальше двух клеток от него.
        let far = path.points.iter().map(|point| point.z - area.z);
        let turn = far.fold(f64::NEG_INFINITY, f64::max);
        assert!((21.3..21.3 + 0.6).contains(&turn), "{turn}");
    }
}

fn sparse_ground() -> (World, Terrain) {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
    desc.chunks = vec![
        ChunkCoord::new(0, 0),
        ChunkCoord::new(-1, 0),
        ChunkCoord::new(0, -1),
    ];
    let mut ground = Terrain::new(desc).unwrap();
    for z in 0..=CHUNK_CELLS as i64 {
        ground.set_height_q(-5, z, 1280).unwrap();
    }
    let mut objects = String::from(FLOOR);
    for sector in [-9766, 9766] {
        objects += &format!(
            "[[objects]]\nid='ground{sector}'\nstatic=true\n[objects.transform]\n{}\n\
             [objects.terrain]\nterrain='/ground.rveterrain'\n",
            far_text(sector, 100.0)
        );
    }
    (world("cell_size=1.0", &objects), ground)
}

#[test]
fn streamed_bake_matches_editor_at_distant_shared_seams_with_a_hole_and_a_ridge() {
    let (scene, ground) = sparse_ground();
    let inputs = NavInputs {
        world: &scene,
        models: &[],
        terrain: &|_| Some(&ground),
    };
    let expected = bake_bytes(inputs, &|| false).unwrap();
    // Previous algorithm 4, including the complete header and index.
    assert_eq!(
        blake3::hash(&expected).to_hex().as_str(),
        "a48a6fb2cad1511742e261833a62006f1924ffd4fb048eec5d1a9d8497c92f47"
    );
    let source = Fixture {
        ground: &ground,
        reads: AtomicUsize::new(0),
        error: None,
    };
    let mut output = Cursor::new(Vec::new());
    let hash = input_hash(inputs).unwrap();
    bake_streamed(&scene, &[], &source, hash, &mut output, &|| false).unwrap();
    assert_eq!(source.reads.load(Ordering::Relaxed), 3);
    assert!(output.into_inner() == expected);
}

struct Fixture<'a> {
    ground: &'a Terrain,
    reads: AtomicUsize,
    error: Option<TerrainReadError>,
}

impl TerrainSource for Fixture<'_> {
    fn description(&self, path: &str) -> Option<&TerrainDesc> {
        (path == "ground.rveterrain").then(|| self.ground.desc())
    }

    fn read(&self, path: &str, coord: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
        assert_eq!(path, "ground.rveterrain");
        self.reads.fetch_add(1, Ordering::Relaxed);
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(self.ground.chunk(coord).unwrap().clone())
    }
}

#[test]
fn streamed_error_retains_coord_and_io_kind_and_cancellation_stops_other_reads() {
    let (scene, ground) = sparse_ground();
    let mut source = Fixture {
        ground: &ground,
        reads: AtomicUsize::new(0),
        error: None,
    };
    let mut output = Cursor::new(Vec::new());
    for error in [
        TerrainReadError::Input("changed".into()),
        TerrainReadError::Io("read".into()),
    ] {
        source.error = Some(error.clone());
        let result = bake_streamed(&scene, &[], &source, [0; 32], &mut output, &|| false);
        assert!(
            matches!(result,Err(NavSceneError::Terrain {path,coord,error:e})
            if path=="ground.rveterrain" && ground.chunk(coord).is_some() && e==error)
        );
    }
    source.error = None;
    source.reads.store(0, Ordering::Relaxed);
    let result = bake_streamed(&scene, &[], &source, [0; 32], &mut output, &|| {
        source.reads.load(Ordering::Relaxed) != 0
    });
    assert_eq!(result, Err(NavSceneError::Bake(BakeError::Cancelled)));
    assert_eq!(source.reads.load(Ordering::Relaxed), 1);
}

#[test]
fn projected_window_loads_only_intersecting_full_heights_and_limits_each_block() {
    use engine_nav::{TileBlock, TryTileSource};
    use glam::DVec2;
    let (_, ground) = sparse_ground();
    let scene = world("cell_size=1.0", GROUND);
    let source = Fixture {
        ground: &ground,
        reads: AtomicUsize::new(0),
        error: None,
    };
    let geometry = SceneGeometry::collect(
        inputs(&scene, &[]),
        Some(&source),
        scene.navigation().unwrap(),
        NavConfig {
            cell_size: 1.,
            ..Default::default()
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(source.reads.load(Ordering::Relaxed), 0);
    let mut blocks = 0;
    let mut triangles = 0;
    geometry
        .visit(
            DVec2::splat(1.),
            DVec2::splat(90.),
            &|| false,
            &mut |block| {
                let TileBlock::Surfaces(values) = block else {
                    panic!()
                };
                assert!(values.len() <= 2048);
                blocks += 1;
                triangles += values.len();
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(source.reads.load(Ordering::Relaxed), 1);
    assert!(blocks > 1 && triangles > 2048);
}

#[test]
fn quarter_metre_ground_in_a_ten_metre_nav_grid_stops_before_collecting_one_tile() {
    struct Large {
        desc: TerrainDesc,
        reads: AtomicUsize,
    }
    impl TerrainSource for Large {
        fn description(&self, _: &str) -> Option<&TerrainDesc> {
            Some(&self.desc)
        }
        fn read(&self, _: &str, coord: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(TerrainChunk::new(coord, 0).unwrap())
        }
    }
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
    desc.cell_size = 0.25;
    // One 2560 m tile, 1024 unique chunks, over 134 million triangles.
    desc.chunks = (1..=32)
        .flat_map(|x| (1..=32).map(move |z| ChunkCoord::new(x, z)))
        .collect();
    let source = Large {
        desc,
        reads: AtomicUsize::new(0),
    };
    let scene = world("cell_size=10.0", GROUND);
    let mut output = Cursor::new(Vec::new());
    let result = bake_streamed(&scene, &[], &source, [0; 32], &mut output, &|| false);
    assert_eq!(
        result,
        Err(NavSceneError::Bake(BakeError::SpanBudgetExceeded))
    );
    assert_eq!(
        source.reads.load(Ordering::Relaxed),
        engine_nav::MAX_SPANS / (2 * CHUNK_CELLS * CHUNK_CELLS) + 1
    );
    assert!(output.into_inner().len() < 1024);
}

#[test]
fn flat_index_rejection_requires_a_single_dense_unbroken_plane() {
    struct Flat {
        desc: TerrainDesc,
        hill: bool,
    }
    impl TerrainSource for Flat {
        fn description(&self, _: &str) -> Option<&TerrainDesc> {
            Some(&self.desc)
        }
        fn read(&self, _: &str, c: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
            let mut t = TerrainChunk::new(c, 0).unwrap();
            if self.hill && c == self.desc.chunks[0] {
                t.set_height_q(5, 5, 1).unwrap();
            }
            Ok(t)
        }
    }
    let mut source = Flat {
        desc: TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]),
        hill: false,
    };
    source.desc.cell_size = 4.;
    source.desc.chunks = (-8..8)
        .flat_map(|x| (-8..8).map(move |z| ChunkCoord::new(x, z)))
        .collect();
    let ground =
        "[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\n";
    let scene = world("cell_size=0.2", ground);
    let collect = |source: &Flat, scene: &World| {
        crate::geometry::SceneGeometry::collect(
            NavInputs {
                world: scene,
                models: &[],
                terrain: &|_| None,
            },
            Some(source),
            scene.navigation().unwrap(),
            engine_nav::NavConfig::default(),
            &|| false,
        )
        .map(|_| ())
    };
    assert_eq!(
        collect(&source, &scene),
        Err(NavSceneError::Bake(BakeError::IndexTooLarge))
    );
    assert!(
        collect(
            &source,
            &world("cell_size=0.2", &format!("{ground}{FLOOR}"))
        )
        .is_ok()
    );
    source.hill = true;
    assert!(collect(&source, &scene).is_ok());
    source.hill = false;
    source.desc.chunks.pop();
    assert!(collect(&source, &scene).is_ok());
}
