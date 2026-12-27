use crate::ribbon::{SplineMeshComponent, TrailRendererComponent, TrailSource, trail_problem};
use crate::{
    LocalTransform, ObjectHandle, PrefabTemplate, SceneDocument, TrailCommand, TrailPoint, World,
    WorldPoint, trail_alpha,
};
use engine_files::VirtualPath;
use glam::Vec3;

const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

fn world(objects: &str) -> World {
    let text = format!("{CAMERA}{objects}");
    World::from_document(&SceneDocument::parse("trail.rvescene", &text).expect("scene"))
        .expect("world")
}

fn trail_world(fields: &str) -> (World, ObjectHandle) {
    let world = world(&format!(
        "[[objects]]\nid = \"sword\"\n[objects.trail_renderer]\n{fields}"
    ));
    let sword = world.handle("sword").unwrap();
    (world, sword)
}

fn points(world: &World, object: ObjectHandle) -> Vec<TrailPoint> {
    world
        .object(object)
        .unwrap()
        .trail
        .points()
        .iter()
        .copied()
        .collect()
}

fn add(world: &mut World, object: ObjectHandle, x: f32) {
    let command = TrailCommand::add_point(Vec3::new(x, 0.0, 0.0), Vec3::Y * 3.0).unwrap();
    world.apply_trail_command(object, command).unwrap();
}

fn move_to(world: &mut World, object: ObjectHandle, position: Vec3, dt: f32) {
    world
        .set_local_transform(
            object,
            LocalTransform {
                position,
                ..LocalTransform::default()
            },
        )
        .unwrap();
    world.recalculate_world_matrices();
    world.advance_trails(dt);
}

fn sections(world: &World, object: ObjectHandle) -> Vec<Vec<f32>> {
    let points = points(world, object);
    points
        .chunk_by(|a, b| a.section == b.section)
        .map(|points| {
            points
                .iter()
                .map(|point| point.edges[0].to_meters()[0] as f32)
                .collect()
        })
        .collect()
}

#[test]
fn components_round_trip_and_stay_out_of_old_scenes() {
    let text = format!(
        "[[assets]]\npath = \"/m/a.rvemat\"\n{CAMERA}[[objects]]\nid = \"road\"\n[objects.spline]\n\
         [objects.spline_mesh]\nmaterial = \"/m/a.rvemat\"\nwidth = 2.0\n\
         [objects.trail_renderer]\nsource = \"blade\"\nmaterial = \"/m/a.rvemat\"\n"
    );
    let document = SceneDocument::parse("ribbon.rvescene", &text).unwrap();
    let road = &document.objects[1];
    assert_eq!(road.spline_mesh.as_ref().unwrap().width, 2.0);
    assert_eq!(
        road.trail_renderer.as_ref().unwrap().source,
        TrailSource::Blade
    );
    let saved = document.to_toml().unwrap();
    let again = SceneDocument::parse("ribbon.rvescene", &saved).unwrap();
    assert_eq!(document.objects, again.objects);

    let old = SceneDocument::parse("old.rvescene", CAMERA).unwrap();
    let saved = old.to_toml().unwrap();
    assert!(!saved.contains("spline_mesh") && !saved.contains("trail_renderer"));
}

#[test]
fn invalid_components_are_rejected() {
    let object = "[[objects]]\nid = \"a\"\n[objects.spline]\n";
    let rejected = [
        "[objects.spline_mesh]\nwidth = 0.0",
        "[objects.spline_mesh]\nwidth = nan",
        "[objects.spline_mesh]\nsegment_length = 0.01",
        "[objects.spline_mesh]\ntile_length = -1.0",
        "[objects.spline_mesh]\ncolor = [1.0, 1.0, 1.0, 1.5]",
        "[objects.spline_mesh]\nprofile = \"tube\"",
        "[objects.spline_mesh]\nmaterial = \"/m/missing.rvemat\"",
        "[objects.trail_renderer]\nwidth = -1.0",
        "[objects.trail_renderer]\nsurface_offset = -0.1",
        "[objects.trail_renderer]\nmin_distance = 0.0",
        "[objects.trail_renderer]\nbreak_distance = 0.05",
        "[objects.trail_renderer]\nlifetime = 0.0",
        "[objects.trail_renderer]\nlifetime = 1.0\nfade_time = 1.5",
        "[objects.trail_renderer]\nmax_points = 1",
        "[objects.trail_renderer]\nmax_points = 1025",
        "[objects.trail_renderer]\nblade_end = [0.0, inf, 0.0]",
        "[objects.trail_renderer]\nsource = \"blade\"\nblade_end = [0.0, 0.0, 0.0]",
        "[objects.trail_renderer]\ncolor = [-1.0, 1.0, 1.0, 1.0]",
        "[objects.trail_renderer]\nunknown = 1",
        "[objects.trail_renderer]\nmaterial = \"/m/missing.rvemat\"",
    ];
    for component in rejected {
        let text = format!("{CAMERA}{object}{component}\n");
        assert!(
            SceneDocument::parse("bad.rvescene", &text).is_err(),
            "{component}"
        );
    }
    let without_spline = format!("{CAMERA}[[objects]]\nid = \"a\"\n[objects.spline_mesh]\n");
    let error = SceneDocument::parse("bad.rvescene", &without_spline).unwrap_err();
    assert!(error.to_string().contains("spline_mesh требует spline"));
    assert!(trail_problem(&TrailRendererComponent::default()).is_none());
}

#[test]
fn prefab_overrides_replace_whole_ribbon_components() {
    let prefab = "[[objects]]\nid = \"root\"\n[objects.spline]\n[objects.spline_mesh]\n\
                  segment_length = 1.0\n[objects.trail_renderer]\nwidth = 0.5\n";
    let scene = format!(
        "{CAMERA}[[assets]]\npath = \"/p.rveprefab\"\n[[instances]]\nid = \"a\"\nprefab = \"/p.rveprefab\"\n\
         [[instances.overrides]]\ntarget = \"root\"\n[instances.overrides.spline_mesh]\nwidth = 3.0\n\
         [instances.overrides.trail_renderer]\nlifetime = 4.0\n"
    );
    let expand = |prefab: &'static str| {
        let document = SceneDocument::parse("scene.rvescene", &scene).unwrap();
        crate::prefab::expand(&document, &mut |_: &VirtualPath| {
            SceneDocument::parse_prefab("p.rveprefab", prefab)
        })
    };
    let expanded = expand(prefab).unwrap();
    let object = expanded.document.objects.last().unwrap();
    assert_eq!(
        object.spline_mesh,
        Some(SplineMeshComponent {
            width: 3.0,
            ..SplineMeshComponent::default()
        })
    );
    let trail = object.trail_renderer.as_ref().unwrap();
    assert_eq!((trail.width, trail.lifetime), (0.05, 4.0));
    assert!(expand("[[objects]]\nid = \"root\"\n").is_err());
}

#[test]
fn points_are_fixed_by_distance_and_the_last_one_follows_the_source() {
    let (mut world, sword) = trail_world("min_distance = 1.0\nbreak_distance = 5.0\n");
    for x in [0.0, 0.4, 0.8] {
        add(&mut world, sword, x);
    }
    assert_eq!(sections(&world, sword), [vec![0.0, 0.8]]);
    add(&mut world, sword, 1.2);
    add(&mut world, sword, 1.5);
    assert_eq!(sections(&world, sword), [vec![0.0, 1.2, 1.5]]);
    let distances = points(&world, sword)
        .iter()
        .map(|point| point.distance as f32)
        .collect::<Vec<_>>();
    assert_eq!(distances, [0.0, 1.2, 1.5]);
    assert_eq!(points(&world, sword)[0].normal, Vec3::Y);
}

/// Потеря контакта, скачок и выключение эмиссии начинают участок заново.
#[test]
fn breaks_never_join_sections() {
    let (mut world, sword) = trail_world("min_distance = 0.1\nbreak_distance = 1.5\n");
    add(&mut world, sword, 0.0);
    add(&mut world, sword, 1.0);
    world
        .apply_trail_command(sword, TrailCommand::Break)
        .unwrap();
    add(&mut world, sword, 1.2);
    add(&mut world, sword, 2.0);
    add(&mut world, sword, 9.0);
    add(&mut world, sword, 10.0);
    assert_eq!(
        sections(&world, sword),
        [vec![0.0, 1.0], vec![1.2, 2.0], vec![9.0, 10.0]]
    );
    let mut settings = world.trail_renderer(sword).unwrap().clone();
    settings.emitting = false;
    world.set_trail_renderer(sword, settings.clone()).unwrap();
    world.advance_trails(0.1);
    settings.emitting = true;
    world.set_trail_renderer(sword, settings).unwrap();
    add(&mut world, sword, 10.5);
    // Одиночная точка между разрывами не хранится.
    world
        .apply_trail_command(sword, TrailCommand::Break)
        .unwrap();
    add(&mut world, sword, 11.0);
    add(&mut world, sword, 11.5);
    assert_eq!(sections(&world, sword).last().unwrap(), &[11.0, 11.5]);
    assert_eq!(sections(&world, sword).len(), 4);
    world
        .apply_trail_command(sword, TrailCommand::Clear)
        .unwrap();
    assert!(points(&world, sword).is_empty());
}

#[test]
fn point_count_is_bounded_and_old_points_leave_first() {
    let (mut world, sword) = trail_world("max_points = 4\n");
    for x in 0..200 {
        add(&mut world, sword, x as f32);
        assert!(points(&world, sword).len() <= 4);
    }
    assert_eq!(sections(&world, sword), [vec![196.0, 197.0, 198.0, 199.0]]);
}

#[test]
fn points_expire_without_a_jump_and_pause_stops_time() {
    let (mut world, sword) =
        trail_world("lifetime = 2.0\nfade_time = 1.0\nmin_distance = 0.1\nbreak_distance = 5.0\n");
    add(&mut world, sword, 0.0);
    world.advance_trails(1.0);
    add(&mut world, sword, 1.0);
    for dt in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        world.advance_trails(dt);
    }
    assert_eq!(world.trail_time(), 1.0);
    // Первая точка истекла, но держит конец ленты до истечения второй.
    world.advance_trails(1.5);
    assert_eq!(sections(&world, sword), [vec![0.0, 1.0]]);
    let settings = world.trail_renderer(sword).unwrap();
    let alphas = points(&world, sword)
        .iter()
        .map(|point| trail_alpha(settings, world.trail_time() - point.born))
        .collect::<Vec<_>>();
    assert_eq!(alphas, [0.0, 0.5]);
    world.advance_trails(0.5);
    assert!(points(&world, sword).is_empty());
    let hard = TrailRendererComponent {
        fade_time: 0.0,
        ..TrailRendererComponent::default()
    };
    assert_eq!(trail_alpha(&hard, 100.0), 1.0);
}

#[test]
fn blade_follows_the_object_and_rests_without_growing() {
    let (mut world, sword) = trail_world(
        "source = \"blade\"\nblade_end = [0.0, 0.0, 2.0]\nlifetime = 1.0\nfade_time = 0.5\n",
    );
    let step = 1.0 / 60.0;
    for frame in 0..4 {
        move_to(&mut world, sword, Vec3::X * frame as f32, step);
    }
    let trail = points(&world, sword);
    assert_eq!(trail.len(), 4);
    assert_eq!(
        trail[3].edges,
        [[3.0, 0.0, 0.0], [3.0, 0.0, 2.0]].map(WorldPoint::from_meters)
    );
    // Точку клинка добавляет только положительный шаг.
    world.advance_trails(0.0);
    assert_eq!(points(&world, sword).len(), 4);
    for _ in 0..600 {
        world.advance_trails(step);
    }
    // Неподвижный клинок держит нулевой отрезок и не теряет место.
    assert_eq!(sections(&world, sword), [vec![3.0, 3.0]]);
    let command = TrailCommand::add_point(Vec3::ZERO, Vec3::Y).unwrap();
    assert!(world.apply_trail_command(sword, command).is_err());
}

#[test]
fn a_swing_after_a_rest_starts_from_a_fresh_point() {
    let (mut world, sword) = trail_world("source = \"blade\"\nlifetime = 0.3\nfade_time = 0.1\n");
    let step = 1.0 / 30.0;
    for _ in 0..150 {
        move_to(&mut world, sword, Vec3::ZERO, step);
    }
    move_to(&mut world, sword, Vec3::X, step);
    let trail = points(&world, sword);
    let [.., rest, last] = trail.as_slice() else {
        panic!("{trail:?}");
    };
    assert_eq!(
        (rest.edges[0], last.edges[0]),
        (
            WorldPoint::default(),
            WorldPoint::from_meters([1.0, 0.0, 0.0])
        )
    );
    assert!((last.born - rest.born - f64::from(step)).abs() < 1e-6);
}

#[test]
fn hiding_between_steps_breaks_the_section() {
    let mut world = world(
        "[[objects]]\nid = \"hand\"\n[[objects]]\nid = \"sword\"\nparent = \"hand\"\n[objects.trail_renderer]\nsource = \"blade\"\nbreak_distance = 5.0\n",
    );
    let hand = world.handle("hand").unwrap();
    let sword = world.handle("sword").unwrap();
    let step = 1.0 / 60.0;
    move_to(&mut world, sword, Vec3::ZERO, step);
    move_to(&mut world, sword, Vec3::X, step);
    world.set_active(hand, false).unwrap();
    world.set_active(hand, true).unwrap();
    move_to(&mut world, sword, Vec3::X * 2.0, step);
    move_to(&mut world, sword, Vec3::X * 3.0, step);
    assert_eq!(sections(&world, sword), [vec![0.0, 1.0], vec![2.0, 3.0]]);
}

#[test]
fn an_inactive_or_broken_blade_starts_a_new_section() {
    let (mut world, sword) = trail_world("source = \"blade\"\nbreak_distance = 5.0\n");
    let step = 1.0 / 60.0;
    move_to(&mut world, sword, Vec3::ZERO, step);
    move_to(&mut world, sword, Vec3::X, step);
    world.set_active(sword, false).unwrap();
    move_to(&mut world, sword, Vec3::X * 2.0, step);
    world.set_active(sword, true).unwrap();
    move_to(&mut world, sword, Vec3::X * 3.0, step);
    move_to(&mut world, sword, Vec3::X * 4.0, step);
    move_to(&mut world, sword, Vec3::splat(f32::MAX), step);
    world.object(sword).unwrap();
    let broken = LocalTransform {
        position: Vec3::splat(f32::MAX),
        scale: Vec3::splat(f32::MAX),
        ..LocalTransform::default()
    };
    world.set_local_transform(sword, broken).unwrap();
    world.recalculate_world_matrices();
    world.advance_trails(step);
    move_to(&mut world, sword, Vec3::X * 5.0, step);
    move_to(&mut world, sword, Vec3::X * 6.0, step);
    assert_eq!(
        sections(&world, sword),
        [vec![0.0, 1.0], vec![3.0, 4.0], vec![5.0, 6.0]]
    );
    assert!(
        points(&world, sword)
            .iter()
            .all(|point| point.edges.iter().all(|edge| edge.exact().is_some()))
    );
}

#[test]
fn invalid_commands_and_missing_components_are_refused() {
    let bad = [
        (Vec3::NAN, Vec3::Y),
        (Vec3::ZERO, Vec3::ZERO),
        (Vec3::ZERO, Vec3::new(0.0, f32::INFINITY, 0.0)),
    ];
    for (position, normal) in bad {
        assert!(TrailCommand::add_point(position, normal).is_err());
    }
    let mut world = world("");
    let camera = world.handle("camera").unwrap();
    assert!(
        world
            .apply_trail_command(camera, TrailCommand::Clear)
            .is_err()
    );
    assert!(
        world
            .set_trail_renderer(camera, TrailRendererComponent::default())
            .is_err()
    );
    assert!(
        world
            .set_spline_mesh(camera, SplineMeshComponent::default())
            .is_err()
    );
}

/// Сохраняемый объект уносит настройки следа, но не точки прежней сцены.
#[test]
fn a_scene_change_drops_trail_points() {
    let text = "[[objects]]\nid = \"sword\"\nkeep_on_load = true\n[objects.trail_renderer]\n";
    let mut kept = world(text);
    let sword = kept.handle("sword").unwrap();
    add(&mut kept, sword, 0.0);
    add(&mut kept, sword, 1.0);
    let mut next = World::from_document(
        &SceneDocument::parse(
            "next.rvescene",
            "[[objects]]\nid = \"other\"\n[objects.camera]\n",
        )
        .unwrap(),
    )
    .unwrap();
    let mut replaced = kept.clone();
    replaced.replace_nonpersistent(next.clone()).unwrap();
    assert!(points(&replaced, sword).is_empty());
    assert!(replaced.trail_renderer(sword).is_some());
    add(&mut replaced, sword, 5.0);
    add(&mut replaced, sword, 6.0);
    assert_eq!(sections(&replaced, sword), [vec![5.0, 6.0]]);

    let spare = next.reserve_object();
    next.release_reservation(spare);
    if next.append_persistent_from(&kept).is_ok() {
        assert!(points(&next, sword).is_empty());
    }
}

#[test]
fn a_spawned_prefab_starts_with_an_empty_trail() {
    let path = VirtualPath::parse("/fx.rveprefab").unwrap();
    let text = "[[objects]]\nid = \"fx\"\n[objects.trail_renderer]\nsource = \"blade\"\n";
    let template = PrefabTemplate::load(&path, &mut |_| Ok(text.to_owned())).unwrap();
    assert!(template.objects()[0].trail_renderer.is_some());
}
