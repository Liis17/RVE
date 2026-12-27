use super::*;
use engine_scene::{LocalTransform, SceneDocument, TrailCommand};

const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"a\"\n";
const TICK: f32 = 1.0 / 60.0;

fn world(components: &str) -> (World, ObjectHandle) {
    let text = format!("{CAMERA}{components}");
    let document = SceneDocument::parse("ribbon.rvescene", &text).expect("scene");
    let world = World::from_document(&document).expect("world");
    let handle = world.handle("a").unwrap();
    (world, handle)
}

fn build(world: &World) -> RibbonGeometry {
    in_world(RibbonBuilder::default().build(world, |_| RibbonMaterials::default()))
}

/// Вершины в метрах мира: сама геометрия отсчитана от опор лент.
fn in_world(mut geometry: RibbonGeometry) -> RibbonGeometry {
    for draw in &geometry.draws {
        let position = draw.position.to_meters();
        let first = draw.first_vertex as usize;
        for vertex in &mut geometry.vertices[first..first + draw.vertex_count as usize] {
            for (value, meters) in vertex.position.iter_mut().zip(position) {
                *value = (f64::from(*value) + meters) as f32;
            }
        }
    }
    geometry
}

fn contact(world: &mut World, object: ObjectHandle, position: Vec3, normal: Vec3) {
    let command = TrailCommand::add_point(position, normal).unwrap();
    world.apply_trail_command(object, command).unwrap();
}

fn position(vertex: &RibbonVertex) -> Vec3 {
    Vec3::from_array(vertex.position)
}

/// Пары кромок в порядке сечений.
fn sections(geometry: &RibbonGeometry) -> Vec<[Vec3; 2]> {
    let vertices = &geometry.vertices;
    vertices
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| [position(&pair[0]), position(&pair[1])])
        .collect()
}

fn assert_finite(geometry: &RibbonGeometry) {
    for vertex in &geometry.vertices {
        let values = [
            &vertex.position[..],
            &vertex.normal,
            &vertex.uv,
            &vertex.tangent,
            &vertex.color,
        ];
        assert!(values.concat().iter().all(|value| value.is_finite()));
        assert!((Vec3::from_array(vertex.normal).length() - 1.0).abs() < 1e-3);
    }
    let count = geometry.vertices.len() as u32;
    assert!(geometry.indices.iter().all(|index| *index < count));
}

/// Лента на склоне сохраняет ширину и лежит в его плоскости, а базис согласован с нормалью.
#[test]
fn groove_keeps_width_and_orientation_on_a_slope() {
    let (mut world, a) =
        world("[objects.trail_renderer]\nwidth = 0.2\nsurface_offset = 0.01\nmin_distance = 0.1\n");
    let normal = Vec3::new(0.0, 1.0, 1.0).normalize();
    let along = Vec3::new(1.0, 1.0, -1.0).normalize();
    for index in 0..6 {
        contact(&mut world, a, along * (index as f32 * 0.5), normal);
    }
    let geometry = build(&world);
    assert_finite(&geometry);
    assert_eq!(sections(&geometry).len(), 6);
    for [left, right] in sections(&geometry) {
        assert!((left.distance(right) - 0.2).abs() < 1e-4);
        assert!((left.dot(normal) - 0.01).abs() < 1e-4);
        assert!((right - left).dot(along).abs() < 1e-4);
    }
    for pair in geometry.vertices.as_chunks::<2>().0 {
        let (vertex_normal, tangent) = (
            Vec3::from_array(pair[0].normal),
            Vec3::from_slice(&pair[0].tangent),
        );
        assert!(vertex_normal.dot(normal) > 0.999);
        assert!(tangent.dot(along) > 0.999);
        // Bitangent шейдера смотрит к убыванию V.
        let bitangent = vertex_normal.cross(tangent) * pair[0].tangent[3];
        assert!(bitangent.dot(position(&pair[0]) - position(&pair[1])) > 0.0);
        assert_eq!((pair[0].uv[1], pair[1].uv[1]), (0.0, 1.0));
    }
    // Обход треугольников согласован с нормалью.
    let [a, b, c] = [0, 1, 2].map(|i| position(&geometry.vertices[geometry.indices[i] as usize]));
    assert!((b - a).cross(c - a).dot(normal) > 0.0);
    assert_eq!(geometry.draws[0].group, RibbonGroup::Surface);
}

#[test]
fn turns_are_mitred_and_capped() {
    let (mut world, a) =
        world("[objects.trail_renderer]\nwidth = 2.0\nmin_distance = 0.1\nbreak_distance = 20.0\n");
    let corner = [
        Vec3::ZERO,
        Vec3::X * 10.0,
        Vec3::new(10.0, 0.0, 10.0),
        Vec3::new(1.0, 0.0, 9.0),
    ];
    for point in corner {
        contact(&mut world, a, point, Vec3::Y);
    }
    let geometry = build(&world);
    assert_finite(&geometry);
    let all = sections(&geometry);
    assert!((all[1][0].distance(all[1][1]) - 2.0 * 2.0_f32.sqrt()).abs() < 1e-4);
    for [left, right] in all {
        assert!(left.distance(right) <= 4.0 + 1e-3);
    }
}

/// Разворот, повтор точки и подъём вдоль нормали не дают NaN и нулевых нормалей.
#[test]
fn degenerate_paths_stay_finite() {
    let paths: [&[(Vec3, Vec3)]; 5] = [
        &[
            (Vec3::ZERO, Vec3::Y),
            (Vec3::X, Vec3::Y),
            (Vec3::X * 0.2, Vec3::Y),
            (Vec3::X * 0.9, Vec3::Y),
        ],
        &[(Vec3::ZERO, Vec3::Y), (Vec3::ZERO, Vec3::Y)],
        &[
            (Vec3::ZERO, Vec3::Y),
            (Vec3::Y, Vec3::Y),
            (Vec3::Y * 2.0, Vec3::Y),
        ],
        &[
            (Vec3::ZERO, Vec3::Y),
            (Vec3::Y, Vec3::Y),
            (Vec3::new(1.0, 1.0, 0.0), Vec3::Y),
        ],
        &[
            (Vec3::ZERO, Vec3::Y),
            (Vec3::X, Vec3::NEG_Y),
            (Vec3::X * 2.0, Vec3::Y),
        ],
    ];
    for path in paths {
        let (mut world, a) = world("[objects.trail_renderer]\nmin_distance = 0.1\n");
        for (point, normal) in path {
            contact(&mut world, a, *point, *normal);
        }
        assert_finite(&build(&world));
    }
    // Неподвижный источник не рисует ничего.
    let (mut world, a) = world("[objects.trail_renderer]\n");
    contact(&mut world, a, Vec3::ZERO, Vec3::Y);
    contact(&mut world, a, Vec3::ZERO, Vec3::Y);
    assert!(build(&world).draws.is_empty());
}

/// Лента за пределами f32 пропускается целиком, соседняя остаётся.
#[test]
fn unrepresentable_ribbons_are_skipped() {
    let (mut world, a) = world("[objects.trail_renderer]\nwidth = 3e38\nbreak_distance = 3e38\n");
    contact(&mut world, a, Vec3::splat(3.0e38), Vec3::Y);
    contact(&mut world, a, Vec3::new(2.9e38, 3.0e38, 3.0e38), Vec3::Y);
    let geometry = build(&world);
    assert!(geometry.draws.is_empty() && geometry.vertices.is_empty());
}

#[test]
fn texture_coordinates_do_not_move_when_old_points_leave() {
    let (mut world, a) =
        world("[objects.trail_renderer]\nmin_distance = 0.1\ntile_length = 0.5\nmax_points = 8\n");
    let mut previous: HashMap<u32, f32> = HashMap::new();
    for step in 0..40 {
        contact(&mut world, a, Vec3::X * step as f32, Vec3::Y);
        let geometry = build(&world);
        let current = geometry
            .vertices
            .iter()
            .map(|vertex| (vertex.position[0].round() as u32, vertex.uv[0]))
            .collect::<HashMap<_, _>>();
        for (x, u) in &current {
            assert!((u - *x as f32 * 2.0).abs() < 1e-3);
            assert!(previous.get(x).is_none_or(|before| before == u));
        }
        previous = current;
    }
}

#[test]
fn separate_contacts_are_never_bridged() {
    let (mut world, a) = world("[objects.trail_renderer]\nmin_distance = 0.1\n");
    for x in [0.0, 1.0] {
        contact(&mut world, a, Vec3::X * x, Vec3::Y);
    }
    world.apply_trail_command(a, TrailCommand::Break).unwrap();
    for x in [1.5, 2.5, 8.0, 9.0] {
        contact(&mut world, a, Vec3::X * x, Vec3::Y);
    }
    let geometry = build(&world);
    for triangle in geometry.indices.as_chunks::<3>().0 {
        let xs = [0, 1, 2].map(|i| geometry.vertices[triangle[i] as usize].position[0]);
        let gaps = [(1.0, 1.5), (2.5, 8.0)];
        for (from, to) in gaps {
            assert!(xs.iter().all(|x| *x <= from) || xs.iter().all(|x| *x >= to));
        }
    }
    assert_eq!(geometry.draws.len(), 1);
}

/// Взмах на 170° за 0.13 с при 30, 60 и 144 кадрах: кончик идёт по окружности.
#[test]
fn fast_swing_is_a_smooth_arc_at_any_frame_rate() {
    let mut error = Vec::new();
    for rate in [30.0_f32, 60.0, 144.0] {
        let (mut world, a) = world(
            "[objects.trail_renderer]\nsource = \"blade\"\nblade_start = [0.0, 0.0, 0.2]\n\
             blade_end = [0.0, 0.0, 1.2]\nlifetime = 1.0\nfade_time = 0.5\nbreak_distance = 5.0\n",
        );
        let frames = (0.13 * rate).ceil();
        for frame in 0..=frames as u32 {
            let transform = LocalTransform {
                rotation_deg: Vec3::Y * (170.0 * frame as f32 / frames),
                ..LocalTransform::default()
            };
            world.set_local_transform(a, transform).unwrap();
            world.recalculate_world_matrices();
            world.advance_trails(1.0 / rate);
        }
        let geometry = build(&world);
        assert_finite(&geometry);
        assert_eq!(geometry.draws[0].group, RibbonGroup::Blade);
        let worst = sections(&geometry)
            .iter()
            .map(|[hilt, tip]| (tip.length() - 1.2).abs().max((hilt.length() - 0.2).abs()))
            .fold(0.0, f32::max);
        error.push(worst);
        // Старый край прозрачнее нового.
        let alpha = |vertex: Option<&RibbonVertex>| vertex.unwrap().color[3];
        assert!(alpha(geometry.vertices.first()) <= alpha(geometry.vertices.last()));
    }
    assert!(
        error[0] < 0.06 && error[1] < 0.02 && error[2] < 0.005,
        "{error:?}"
    );
}

/// Посох крутится вокруг середины вдали от начала координат: середина стоит, лента есть.
#[test]
fn a_staff_spinning_around_its_middle_keeps_one_normal() {
    let (mut world, a) = world(
        "[objects.trail_renderer]\nsource = \"blade\"\nblade_start = [0.0, 0.0, -1.0]\n\
         blade_end = [0.0, 0.0, 1.0]\nlifetime = 1.0\nfade_time = 0.5\n",
    );
    for frame in 0..40 {
        let transform = LocalTransform {
            position: Vec3::new(700.0, 3.0, -900.0),
            rotation_deg: Vec3::Y * (frame as f32 * 13.0),
            ..LocalTransform::default()
        };
        world.set_local_transform(a, transform).unwrap();
        world.recalculate_world_matrices();
        world.advance_trails(TICK);
    }
    let geometry = build(&world);
    assert_finite(&geometry);
    assert!(geometry.vertices.len() > 80);
    let side = geometry.vertices[0].normal[1];
    assert!(side.abs() > 0.999);
    assert!(
        geometry
            .vertices
            .iter()
            .all(|vertex| vertex.normal[1] * side > 0.99)
    );
}

#[test]
fn the_ribbon_returns_together_with_its_spline() {
    let (mut world, a) = world(&format!("{ROAD}[objects.spline_mesh]\n"));
    let mut builder = RibbonBuilder::default();
    let mut draws = |world: &World| {
        builder
            .build(world, |_| RibbonMaterials::default())
            .draws
            .len()
    };
    let spline = world.object(a).unwrap().spline.clone();
    assert_eq!(draws(&world), 1);
    world.set_spline(a, None).unwrap();
    assert_eq!(draws(&world), 0);
    world.set_spline(a, spline).unwrap();
    assert_eq!(draws(&world), 1);
}

#[test]
fn resting_blade_draws_nothing_and_repeated_builds_match() {
    let (mut world, _) =
        world("[objects.trail_renderer]\nsource = \"blade\"\nlifetime = 0.5\nfade_time = 0.1\n");
    for _ in 0..90 {
        world.advance_trails(TICK);
    }
    assert!(build(&world).draws.is_empty());
    let (first, second) = (build(&world), build(&world));
    assert_eq!(first.vertices, second.vertices);
}

const ROAD: &str = "[objects.spline]\n[[objects.spline.points]]\nposition = [0.0, 0.0, 0.0]\n\
     [[objects.spline.points]]\nposition = [10.0, 0.0, 0.0]\n\
     [[objects.spline.points]]\nposition = [10.0, 0.0, 10.0]\n";

#[test]
fn spline_ribbon_follows_the_object_and_is_cached() {
    let (mut world, a) = world(&format!("{ROAD}[objects.spline_mesh]\nwidth = 2.0\n"));
    let mut builder = RibbonBuilder::default();
    let none = |_: ObjectHandle| RibbonMaterials::default();
    let geometry = builder.build(&world, none);
    assert_finite(&geometry);
    assert!(
        geometry
            .vertices
            .iter()
            .all(|vertex| vertex.normal[1] > 0.999)
    );
    let cached = builder.splines[&a].strip.vertices.as_ptr();
    builder.build(&world, none);
    assert_eq!(builder.splines[&a].strip.vertices.as_ptr(), cached);

    let lifted = LocalTransform {
        position: Vec3::Y * 3.0,
        scale: Vec3::splat(2.0),
        ..LocalTransform::default()
    };
    world.set_local_transform(a, lifted).unwrap();
    world.recalculate_world_matrices();
    let moved = in_world(builder.build(&world, none));
    assert!(
        moved
            .vertices
            .iter()
            .all(|v| (v.position[1] - 3.0).abs() < 1e-4)
    );
    // Масштаб объекта растягивает кривую, но не ширину.
    let [left, right] = sections(&moved)[0];
    assert!((left.distance(right) - 2.0).abs() < 1e-4);

    let mut hidden = world.spline_mesh(a).unwrap().clone();
    hidden.visible = false;
    world.set_spline_mesh(a, hidden).unwrap();
    assert!(builder.build(&world, none).draws.is_empty());
    world.set_active(a, false).unwrap();
    assert!(builder.build(&world, none).draws.is_empty());
    world.despawn_many(&[a]).unwrap();
    builder.build(&world, none);
    assert!(builder.splines.is_empty());
}

#[test]
fn closed_spline_has_a_seamless_joint_with_whole_repeats() {
    let road = ROAD.replacen("[objects.spline]\n", "[objects.spline]\nclosed = true\n", 1);
    let (world, _) = world(&format!("{road}[objects.spline_mesh]\ntile_length = 0.7\n"));
    let geometry = build(&world);
    assert_finite(&geometry);
    let all = sections(&geometry);
    let (first, last) = (all[0], all[all.len() - 1]);
    for edge in 0..2 {
        assert!(first[edge].distance(last[edge]) < 1e-3);
    }
    let repeats = geometry.vertices.last().unwrap().uv[0];
    assert!(repeats > 10.0 && (repeats - repeats.round()).abs() < 1e-3);
}

#[test]
fn stretched_texture_stops_before_its_edges() {
    let (road, _) = world(&format!("{ROAD}[objects.spline_mesh]\ntile_length = 0.0\n"));
    let (mut trail, a) = world("[objects.trail_renderer]\ntile_length = 0.0\n");
    for step in 0..4 {
        contact(&mut trail, a, Vec3::X * step as f32, Vec3::Y);
    }
    for world in [road, trail] {
        let vertices = build(&world).vertices;
        let (first, last) = (vertices[0].uv[0], vertices.last().unwrap().uv[0]);
        assert!(first > 0.0 && first < 0.02, "{first}");
        assert!(last > 0.98 && last < 1.0, "{last}");
    }
}

#[test]
fn ribbons_wait_for_their_material_and_the_view_limit_drops_whole_ribbons() {
    let text = format!(
        "[[assets]]\npath = \"/m.rvemat\"\n{CAMERA}{ROAD}[objects.spline_mesh]\nmaterial = \"/m.rvemat\"\n"
    );
    let world =
        World::from_document(&SceneDocument::parse("ribbon.rvescene", &text).unwrap()).unwrap();
    assert!(build(&world).draws.is_empty());

    let (mut world, a) = self::world(&format!("{ROAD}[objects.spline_mesh]\n"));
    let mut builder = RibbonBuilder::default();
    let one = builder.build(&world, |_| RibbonMaterials::default());
    let mut full = RibbonGeometry {
        vertices: vec![one.vertices[0]; MAX_RIBBON_VERTICES - one.vertices.len() + 1],
        ..RibbonGeometry::default()
    };
    let before = full.vertices.len();
    let strip = &builder.splines[&a].strip;
    assert!(!strip.append(&mut full, None, RibbonGroup::Surface));
    assert_eq!((full.vertices.len(), full.draws.len()), (before, 0));
    full.vertices.pop();
    assert!(strip.append(&mut full, None, RibbonGroup::Surface));
    assert_eq!(full.vertices.len(), MAX_RIBBON_VERTICES);

    let mut long = world.spline_mesh(a).unwrap().clone();
    long.segment_length = 0.02;
    world.set_spline_mesh(a, long).unwrap();
    let huge = LocalTransform {
        scale: Vec3::splat(1000.0),
        ..LocalTransform::default()
    };
    world.set_local_transform(a, huge).unwrap();
    world.recalculate_world_matrices();
    assert!(sections(&build(&world)).len() <= MAX_SPLINE_SECTIONS + 2);
}

/// Замер из плана: 16 следов по 256 точек. Запускать в release с `--ignored --nocapture`.
#[test]
#[ignore = "замер, запускать в release"]
fn sixteen_full_trails_build_time() {
    let mut text = CAMERA.to_owned();
    for index in 0..16 {
        text += &format!(
            "[[objects]]\nid = \"t{index}\"\n[objects.trail_renderer]\nmin_distance = 0.01\n"
        );
    }
    let mut world =
        World::from_document(&SceneDocument::parse("ribbon.rvescene", &text).unwrap()).unwrap();
    for index in 0..16 {
        let handle = world.handle(&format!("t{index}")).unwrap();
        for step in 0..256 {
            let angle = step as f32 * 0.05;
            let point = Vec3::new(angle.cos() * 3.0, index as f32, angle.sin() * 3.0);
            contact(&mut world, handle, point, Vec3::Y);
        }
    }
    let mut builder = RibbonBuilder::default();
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(builder.build(&world, |_| RibbonMaterials::default()));
    }
    println!("16×256: {:?} на кадр", started.elapsed() / 1000);
}

/// Сдвиг на 1 см за 10 000 км пересобирает кэш по точной позиции, а сама геометрия остаётся у
/// опоры и не теряет точности.
#[test]
fn distant_ribbons_keep_exact_anchors() {
    let (mut world, a) = world(&format!(
        "{ROAD}[objects.spline_mesh]\n[objects.trail_renderer]\nmin_distance = 0.005\n"
    ));
    let none = |_: ObjectHandle| RibbonMaterials::default();
    let mut builder = RibbonBuilder::default();
    let near = builder.build(&world, none).vertices;
    let far = engine_scene::WorldPosition::from_meters([1e7, 0.0, -1e7]).unwrap();
    for shift in [0.0, 0.01] {
        let place = far.translated([shift, 0.0, 0.0]).unwrap();
        world.set_exact_world_position(a, place).unwrap();
        world.recalculate_world_matrices();
        let geometry = builder.build(&world, none);
        assert_eq!(geometry.vertices, near);
        assert_eq!(geometry.draws[0].position, WorldPoint::Exact(place));
        assert_eq!(builder.splines[&a].position, WorldPoint::Exact(place));
    }
    let step = WorldPoint::Exact(far.translated([0.01, 0.0, 0.0]).unwrap());
    assert!((between(WorldPoint::Exact(far), step).x - 0.01).abs() < 1e-4);
}
