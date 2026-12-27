use super::*;
use engine_nav::{PathError, PathStatus, RaycastResult};
use engine_physics::ModelMesh;
use engine_scene::SceneDocument;
use engine_terrain::{ChunkCoord, TerrainDesc, TerrainLayer};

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

fn graph(world: &World, models: &[ModelGeometry]) -> NavGraph {
    NavGraph::new(bake(inputs(world, models), &|| false).unwrap())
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
        let graph = NavGraph::new(bake(inputs, &|| false).unwrap());
        let path = graph
            .find_path(
                Vec3::new(20.0 * cell, 0.0, 20.0 * cell),
                Vec3::new(80.0 * cell, 0.0, 20.0 * cell),
            )
            .unwrap();
        assert_eq!(path.status, status, "ridge {ridge}");
    }
    let missing = bake(inputs(&world, &[]), &|| false).unwrap_err();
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
    let mesh = bake(inputs(&world, &[]), &|| false).unwrap();
    assert_eq!(mesh.input_hash, hash);
    let bytes = mesh.to_bytes().unwrap();
    assert_eq!(
        bytes,
        bake(inputs(&world, &[]), &|| false)
            .unwrap()
            .to_bytes()
            .unwrap()
    );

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
        NavSceneError::Format(NavFormatError::Truncated)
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
        bake(inputs(&plain, &[]), &|| false).unwrap_err(),
        NavSceneError::Disabled
    );

    let world = world("", &format!("{FLOOR}{}", wall("shape='triangle_mesh'")));
    assert_eq!(
        collider_models(&world),
        BTreeSet::from(["models/wall.fbx".to_owned()])
    );
    let error = bake(inputs(&world, &[]), &|| false).unwrap_err();
    assert!(error.to_string().contains("wall"), "{error}");
    assert_eq!(
        bake(inputs(&world, &[wall_model()]), &|| true).unwrap_err(),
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
