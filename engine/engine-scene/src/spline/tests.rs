use super::*;
use crate::prefab::{PrefabTemplate, expand};
use crate::{SceneDocument, SpawnOptions, World};
use engine_files::VirtualPath;
use glam::Quat;

fn spline(kind: SplineKind, closed: bool, points: &[[f32; 3]]) -> SplineComponent {
    SplineComponent {
        kind,
        closed,
        points: points.iter().copied().map(SplinePoint::new).collect(),
    }
}

fn at(spline: &SplineComponent, matrix: Mat4, t: f32) -> SplineSample {
    spline.sample(matrix, t).unwrap().unwrap()
}

fn along(spline: &SplineComponent, matrix: Mat4, distance: f32) -> SplineSample {
    spline.sample_distance(matrix, distance).unwrap().unwrap()
}

fn length(spline: &SplineComponent, matrix: Mat4) -> f32 {
    spline.length(matrix).unwrap().unwrap()
}

#[track_caller]
fn near(actual: Vec3, expected: Vec3, tolerance: f32) {
    assert!(
        (actual - expected).length() <= tolerance,
        "{actual} is not {expected}"
    );
}

/// Точки с неравными промежутками и крутым поворотом.
const BENT: [[f32; 3]; 5] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.2, 0.0],
    [1.1, 0.2, 0.3],
    [4.0, 1.0, -2.0],
    [4.0, 3.0, 5.0],
];

fn skewed() -> Mat4 {
    Mat4::from_scale(Vec3::new(3.0, 0.5, 1.0))
        * Mat4::from_rotation_translation(Quat::from_rotation_y(0.7), Vec3::new(1.0, 2.0, 3.0))
}

#[test]
fn a_straight_line_has_exact_length_position_and_direction() {
    for kind in [SplineKind::Linear, SplineKind::CatmullRom] {
        let line = spline(kind, false, &[[0.0; 3], [3.0, 0.0, 4.0]]);
        assert!((length(&line, Mat4::IDENTITY) - 5.0).abs() < 1.0e-6);
        for t in [0.0, 0.25, 0.5, 1.0] {
            let sample = at(&line, Mat4::IDENTITY, t);
            near(sample.position, Vec3::new(3.0, 0.0, 4.0) * t, 1.0e-6);
            near(sample.tangent, Vec3::new(0.6, 0.0, 0.8), 1.0e-6);
            assert_eq!(sample.t, t);
            assert!((sample.distance - 5.0 * t).abs() < 1.0e-6);
        }
    }
}

#[test]
fn four_bezier_segments_approximate_a_circle() {
    const HANDLE: f32 = 0.552_284_8;
    let point = |x: f32, z: f32| SplinePoint {
        position: [x, 0.0, z],
        in_tangent: [z * HANDLE, 0.0, -x * HANDLE],
        out_tangent: [-z * HANDLE, 0.0, x * HANDLE],
    };
    let circle = SplineComponent {
        kind: SplineKind::Bezier,
        closed: true,
        points: vec![
            point(1.0, 0.0),
            point(0.0, 1.0),
            point(-1.0, 0.0),
            point(0.0, -1.0),
        ],
    };
    let matrix = Mat4::from_scale(Vec3::splat(2.0));
    let total = length(&circle, matrix);
    assert!(
        (total - 4.0 * std::f32::consts::PI).abs() < 0.005,
        "{total}"
    );
    for step in 0..32 {
        let sample = along(&circle, matrix, total * step as f32 / 32.0);
        assert!((sample.position.length() - 2.0).abs() < 0.001);
        assert!(sample.tangent.dot(sample.position).abs() < 0.01);
    }
}

#[test]
fn every_kind_passes_through_its_points() {
    for kind in SplineKind::ALL {
        for closed in [false, true] {
            let curve = spline(kind, closed, &BENT);
            let count = curve.segment_count();
            for (index, point) in BENT.iter().enumerate() {
                let sample = at(&curve, skewed(), index as f32 / count as f32);
                let expected = skewed().transform_point3(Vec3::from_array(*point));
                near(sample.position, expected, 1.0e-4);
            }
        }
    }
}

#[test]
fn catmull_rom_is_centripetal_and_smooth() {
    let curve = spline(SplineKind::CatmullRom, false, &BENT);
    // Определение centripetal Catmull-Rom через пирамиду Барри — Голдмана.
    let points = BENT.map(|point| Vec3::from_array(point).as_dvec3());
    let mut knots = [0.0; 4];
    for index in 0..3 {
        knots[index + 1] = knots[index] + (points[index + 1] - points[index]).length().sqrt();
    }
    let segment = curve.segment(1, Mat4::IDENTITY);
    for step in 0..=10 {
        let u = f64::from(step) / 10.0;
        let time = knots[1] + (knots[2] - knots[1]) * u;
        let mix = |a: DVec3, b: DVec3, from: usize, to: usize| {
            a.lerp(b, (time - knots[from]) / (knots[to] - knots[from]))
        };
        let a1 = mix(points[0], points[1], 0, 1);
        let a2 = mix(points[1], points[2], 1, 2);
        let a3 = mix(points[2], points[3], 2, 3);
        let expected = mix(mix(a1, a2, 0, 2), mix(a2, a3, 1, 3), 1, 2);
        assert!((segment_point(&segment, u) - expected).length() < 1.0e-9);
    }
    for index in 1..4 {
        let end = segment_tangent(&curve.segment(index - 1, Mat4::IDENTITY), 1.0).unwrap();
        let start = segment_tangent(&curve.segment(index, Mat4::IDENTITY), 0.0).unwrap();
        assert!((end - start).length() < 1.0e-9);
    }
}

#[test]
fn equal_distances_give_equal_steps_under_a_skewed_parent() {
    for kind in SplineKind::ALL {
        let mut curve = spline(SplineKind::CatmullRom, false, &BENT);
        curve.convert_kind(kind);
        let total = length(&curve, skewed());
        // Эталон — ломаная с мелким шагом по параметру.
        let count = curve.segment_count();
        let polyline = |to: f64| {
            let steps = 40_000;
            let point = |step: usize| {
                let scaled = to * step as f64 / steps as f64 * count as f64;
                let index = (scaled as usize).min(count - 1);
                segment_point(&curve.segment(index, skewed()), scaled - index as f64)
            };
            (0..steps)
                .map(|step| (point(step + 1) - point(step)).length())
                .sum::<f64>()
        };
        assert!((polyline(1.0) - f64::from(total)).abs() < 1.0e-3);
        for part in [0.1, 0.37, 0.5, 0.93] {
            let sample = along(&curve, skewed(), total * part);
            assert!((polyline(f64::from(sample.t)) - f64::from(total * part)).abs() < 1.0e-3);
            // Запрос по `t` возвращает то же расстояние.
            let back = at(&curve, skewed(), sample.t);
            assert!((back.distance - sample.distance).abs() < 1.0e-3);
            near(back.position, sample.position, 1.0e-3);
        }
    }
}

#[test]
fn open_curves_clamp_and_closed_curves_wrap() {
    let square = [[0.0; 3], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]];
    let open = spline(SplineKind::Linear, false, &square);
    assert_eq!(at(&open, Mat4::IDENTITY, -3.0).position, Vec3::ZERO);
    assert_eq!(at(&open, Mat4::IDENTITY, 7.0).position, Vec3::Z);
    assert_eq!(along(&open, Mat4::IDENTITY, -1.0).distance, 0.0);
    assert_eq!(along(&open, Mat4::IDENTITY, 99.0).t, 1.0);
    assert_eq!(along(&open, Mat4::IDENTITY, 99.0).distance, 3.0);

    let closed = spline(SplineKind::Linear, true, &square);
    assert_eq!(length(&closed, Mat4::IDENTITY), 4.0);
    near(
        along(&closed, Mat4::IDENTITY, 4.5).position,
        Vec3::X * 0.5,
        1.0e-6,
    );
    near(
        along(&closed, Mat4::IDENTITY, -0.25).position,
        Vec3::Z * 0.25,
        1.0e-6,
    );
    near(
        at(&closed, Mat4::IDENTITY, 1.125).position,
        Vec3::X * 0.5,
        1.0e-6,
    );
    assert_eq!(at(&closed, Mat4::IDENTITY, 1.0).t, 0.0);
}

#[test]
fn the_seam_of_a_closed_curve_is_continuous() {
    let ring = spline(SplineKind::CatmullRom, true, &BENT);
    let total = length(&ring, skewed());
    let before = along(&ring, skewed(), total - 1.0e-4);
    let after = along(&ring, skewed(), 0.0);
    near(before.position, after.position, 2.0e-3);
    near(before.tangent, after.tangent, 0.01);
}

#[test]
fn empty_single_and_unclosable_splines_follow_the_contract() {
    let empty = SplineComponent::default();
    assert_eq!(empty.length(Mat4::IDENTITY), Ok(None));
    assert_eq!(empty.sample(Mat4::IDENTITY, 0.5), Ok(None));
    assert_eq!(empty.sample_distance(Mat4::IDENTITY, 0.5), Ok(None));
    for value in [f32::NAN, f32::INFINITY] {
        let error = Err(SplineError::NonFiniteInput);
        assert_eq!(empty.sample(Mat4::IDENTITY, value), error);
        assert_eq!(empty.sample_distance(Mat4::IDENTITY, value), error);
    }
    let matrix = Mat4::from_translation(Vec3::Y);
    for closed in [false, true] {
        for kind in SplineKind::ALL {
            let single = spline(kind, closed, &[[1.0, 0.0, 0.0]]);
            assert_eq!(single.segment_count(), 0);
            assert_eq!(length(&single, matrix), 0.0);
            let expected = SplineSample {
                position: Vec3::new(1.0, 1.0, 0.0),
                tangent: Vec3::ZERO,
                t: 0.0,
                distance: 0.0,
            };
            assert_eq!(at(&single, matrix, 0.7), expected);
            assert_eq!(along(&single, matrix, 3.0), expected);
        }
    }
}

#[test]
fn degenerate_curves_have_a_direction_only_when_points_differ() {
    // Bézier без ручек: производная на концах нулевая, направление дают контрольные точки.
    let bare = spline(SplineKind::Bezier, false, &[[0.0; 3], [2.0, 0.0, 0.0]]);
    for t in [0.0, 1.0e-6, 0.5, 1.0] {
        near(at(&bare, Mat4::IDENTITY, t).tangent, Vec3::X, 1.0e-5);
    }
    near(along(&bare, Mat4::IDENTITY, 2.0).tangent, Vec3::X, 1.0e-5);
    // Нулевая ручка на одном конце: направление к ближайшей отличной контрольной точке.
    let mut half = bare.clone();
    half.points[1].in_tangent = [-2.0, 1.0, 0.0];
    near(at(&half, Mat4::IDENTITY, 0.0).tangent, Vec3::Y, 1.0e-6);
    let mut half = bare.clone();
    half.points[0].out_tangent = [2.0, 1.0, 0.0];
    near(at(&half, Mat4::IDENTITY, 1.0).tangent, Vec3::NEG_Y, 1.0e-6);
    near(
        along(&half, Mat4::IDENTITY, 99.0).tangent,
        Vec3::NEG_Y,
        1.0e-4,
    );

    for kind in SplineKind::ALL {
        for closed in [false, true] {
            let points = [[0.0; 3], [0.0; 3], [2.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
            let doubled = spline(kind, closed, &points);
            for t in [0.0, 0.1, 0.2] {
                let sample = at(&doubled, Mat4::IDENTITY, t);
                assert!(sample.position.is_finite());
                near(sample.tangent, Vec3::X, 1.0e-5);
            }
            let total = length(&doubled, Mat4::IDENTITY);
            assert!((total - if closed { 4.0 } else { 2.0 }).abs() < 1.0e-4);
            for step in 0..=20 {
                let sample = along(&doubled, Mat4::IDENTITY, total * step as f32 / 20.0);
                assert!((sample.tangent.length() - 1.0).abs() < 1.0e-5);
            }

            let collapsed = spline(kind, closed, &[[1.0; 3]; 3]);
            assert_eq!(length(&collapsed, Mat4::IDENTITY), 0.0);
            for sample in [
                at(&collapsed, Mat4::IDENTITY, 0.5),
                along(&collapsed, Mat4::IDENTITY, 5.0),
            ] {
                assert_eq!(sample.position, Vec3::ONE);
                assert_eq!(sample.tangent, Vec3::ZERO);
                assert_eq!(sample.distance, 0.0);
            }
            // Нулевой масштаб стягивает в точку и нормальную кривую.
            let flat = at(
                &spline(kind, closed, &BENT),
                Mat4::from_scale(Vec3::ZERO),
                0.3,
            );
            assert_eq!(flat.tangent, Vec3::ZERO);
        }
    }
}

#[test]
fn an_unrepresentable_world_curve_is_an_error() {
    let huge = spline(
        SplineKind::CatmullRom,
        false,
        &[[-3.0e38, 0.0, 0.0], [3.0e38, 0.0, 0.0]],
    );
    let error = SplineError::NonFiniteResult;
    assert_eq!(huge.length(Mat4::IDENTITY), Err(error));
    let matrix = Mat4::from_scale(Vec3::splat(10.0));
    assert_eq!(huge.sample(matrix, 0.0), Err(error));
    let broken = Mat4::from_translation(Vec3::splat(f32::INFINITY));
    let line = spline(SplineKind::Linear, false, &BENT);
    assert_eq!(line.sample(broken, 0.5), Err(error));
    assert_eq!(line.sample_distance(broken, 0.5), Err(error));
    assert_eq!(line.length(broken), Err(error));
}

#[test]
fn conversion_to_bezier_and_insertion_keep_the_shape() {
    for closed in [false, true] {
        for kind in [SplineKind::Linear, SplineKind::CatmullRom] {
            let original = spline(kind, closed, &BENT);
            let mut curve = original.clone();
            curve.convert_kind(SplineKind::Bezier);
            for step in 0..=20 {
                let t = step as f32 / 20.0;
                near(
                    at(&curve, Mat4::IDENTITY, t).position,
                    at(&original, Mat4::IDENTITY, t).position,
                    1.0e-5,
                );
            }
            let total = length(&curve, Mat4::IDENTITY);
            let before = (0..=20)
                .map(|step| along(&curve, Mat4::IDENTITY, total * step as f32 / 20.0))
                .collect::<Vec<_>>();
            let last = curve.segment_count() - 1;
            assert_eq!(curve.split_segment(last, 0.3), last + 1);
            assert_eq!(curve.split_segment(1, 0.6), 2);
            assert!((length(&curve, Mat4::IDENTITY) - total).abs() < 1.0e-4);
            for (step, sample) in before.iter().enumerate() {
                let after = along(&curve, Mat4::IDENTITY, total * step as f32 / 20.0);
                near(after.position, sample.position, 1.0e-3);
            }
        }
    }
}

#[test]
fn changing_the_kind_keeps_existing_handles() {
    let mut curve = spline(SplineKind::Linear, false, &BENT);
    curve.points[1].out_tangent = [0.0, 9.0, 0.0];
    let points = curve.points.clone();
    for kind in [SplineKind::Bezier, SplineKind::Linear, SplineKind::Bezier] {
        curve.convert_kind(kind);
        assert_eq!(curve.points, points);
    }
    let mut single = spline(SplineKind::Linear, true, &[[1.0; 3]]);
    single.convert_kind(SplineKind::Bezier);
    assert_eq!(single.points, [SplinePoint::new([1.0; 3])]);
}

#[test]
#[ignore = "замер худшего случая, запускать в release"]
fn worst_case_distance_query_cost() {
    let points = (0..MAX_SPLINE_POINTS)
        .map(|index| {
            let angle = index as f32 * 0.7;
            [angle.cos() * 5.0, angle.sin() * 3.0, index as f32 * 0.1]
        })
        .collect::<Vec<_>>();
    let curve = spline(SplineKind::CatmullRom, true, &points);
    let total = length(&curve, skewed());
    let start = std::time::Instant::now();
    for step in 0..1000 {
        std::hint::black_box(along(&curve, skewed(), total * step as f32 / 1000.0));
    }
    println!("sample_distance: {:?}", start.elapsed() / 1000);
    let start = std::time::Instant::now();
    for step in 0..1000 {
        std::hint::black_box(at(&curve, skewed(), step as f32 / 1000.0));
    }
    println!("sample: {:?}", start.elapsed() / 1000);
}

const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
const PATH: &str = "[[objects]]\nid = \"path\"\n[objects.spline]\n\
[[objects.spline.points]]\nposition = [0.0, 0.0, 0.0]\n\
[[objects.spline.points]]\nposition = [1.0, 0.0, 0.0]\n";

fn parse(text: &str) -> Result<SceneDocument, crate::SceneError> {
    SceneDocument::parse("spline.rvescene", text)
}

#[test]
fn the_component_survives_a_round_trip_and_old_scenes_do_not_change() {
    let document = parse(&format!(
        "{CAMERA}[[objects]]\nid = \"path\"\n[objects.spline]\nkind = \"bezier\"\nclosed = true\n\
         [[objects.spline.points]]\nposition = [1.0, 2.0, 3.0]\nin_tangent = [-1.0, 0.0, 0.0]\n\
         [[objects.spline.points]]\nposition = [4.0, 5.0, 6.0]\n"
    ))
    .unwrap();
    let curve = document.objects[1].spline.clone().unwrap();
    assert_eq!((curve.kind, curve.closed), (SplineKind::Bezier, true));
    assert_eq!(curve.points[0].in_tangent, [-1.0, 0.0, 0.0]);
    let text = document.to_toml().unwrap();
    assert_eq!(text.matches("in_tangent").count(), 1);
    assert_eq!(text.matches("out_tangent").count(), 0);
    assert_eq!(parse(&text).unwrap().objects[1].spline, Some(curve));

    let empty = parse(&format!(
        "{CAMERA}[[objects]]\nid = \"path\"\n[objects.spline]\n"
    ))
    .unwrap();
    assert_eq!(empty.objects[1].spline, Some(SplineComponent::default()));
    let round_trip = parse(&empty.to_toml().unwrap()).unwrap();
    assert_eq!(round_trip.objects[1].spline, empty.objects[1].spline);
    assert!(!parse(CAMERA).unwrap().to_toml().unwrap().contains("spline"));
    for kind in SplineKind::ALL {
        assert_eq!(SplineKind::parse(kind.name()), Some(kind));
    }
}

#[test]
fn errors_name_the_object_and_the_field() {
    let bad = PATH.replace(
        "[1.0, 0.0, 0.0]",
        "[1.0, 0.0, 0.0]\nout_tangent = [nan, 0.0, 0.0]",
    );
    let error = parse(&format!("{CAMERA}{bad}")).unwrap_err();
    assert_eq!(error.object_id.as_deref(), Some("path"));
    assert!(
        error.message.contains("spline.points[1].out_tangent"),
        "{error}"
    );
    let mut long = spline(SplineKind::Linear, false, &[[0.0; 3]; MAX_SPLINE_POINTS]);
    assert_eq!(spline_problem(&long), None);
    long.points.push(SplinePoint::default());
    assert!(spline_problem(&long).unwrap().contains("spline.points"));
    for field in ["kind = \"nurbs\"", "width = 1.0"] {
        let text = PATH.replace(
            "[objects.spline]\n",
            &format!("[objects.spline]\n{field}\n"),
        );
        assert!(parse(&format!("{CAMERA}{text}")).is_err());
    }
}

#[test]
fn prefabs_override_the_whole_component_through_nesting() {
    let outer = "[[assets]]\npath = \"/prefabs/path.rveprefab\"\n[[objects]]\nid = \"road\"\n\
                 [[instances]]\nid = \"inner\"\nparent = \"road\"\nprefab = \"/prefabs/path.rveprefab\"\n";
    let scene = format!(
        "[[assets]]\npath = \"/prefabs/outer.rveprefab\"\n{CAMERA}\
         [[instances]]\nid = \"left\"\nprefab = \"/prefabs/outer.rveprefab\"\n\
         [[instances]]\nid = \"right\"\nprefab = \"/prefabs/outer.rveprefab\"\n\
         [[instances.overrides]]\ntarget = \"inner\"\n[instances.overrides.spline]\nclosed = true\n\
         [[instances.overrides.spline.points]]\nposition = [7.0, 0.0, 0.0]\n"
    );
    let read_text = |path: &VirtualPath| {
        if path.as_str().contains("outer") {
            outer
        } else {
            PATH
        }
    };
    let mut load = |path: &VirtualPath| SceneDocument::parse_prefab(path.as_str(), read_text(path));
    let document = parse(&scene).unwrap();
    let saved = parse(&document.to_toml().unwrap()).unwrap();
    assert_eq!(saved.instances, document.instances);
    let expanded = expand(&document, &mut load).unwrap().document;
    let mut world = World::from_document(&expanded).unwrap();
    let curve = |world: &World, id: &str| world.object_by_id(id).unwrap().spline.clone().unwrap();
    assert_eq!(curve(&world, "left.inner").points.len(), 2);
    let replaced = curve(&world, "right.inner");
    assert!(replaced.closed);
    assert_eq!(replaced.points, [SplinePoint::new([7.0, 0.0, 0.0])]);

    let mut read = |path: &VirtualPath| Ok(read_text(path).to_owned());
    let path = VirtualPath::parse("prefabs/outer.rveprefab").unwrap();
    let template = PrefabTemplate::load(&path, &mut read).unwrap();
    let reserved = vec![world.reserve_object(), world.reserve_object()];
    let options = SpawnOptions {
        id: Some("third".to_owned()),
        ..SpawnOptions::default()
    };
    world.spawn(reserved, &template, options).unwrap();
    assert_eq!(curve(&world, "third.inner").points.len(), 2);

    let error = expand(
        &parse(&scene.replace("target = \"inner\"", "target = \"road\"")).unwrap(),
        &mut load,
    )
    .unwrap_err();
    assert!(error.message.contains("нет spline"), "{error}");
    let invalid = parse(&scene.replace("[7.0, 0.0, 0.0]", "[inf, 0.0, 0.0]")).unwrap_err();
    assert!(
        invalid.message.contains("spline.points[0].position"),
        "{invalid}"
    );
}

#[test]
fn the_world_replaces_the_spline_and_reads_a_fresh_matrix() {
    let text = format!(
        "{CAMERA}[[objects]]\nid = \"parent\"\n{}",
        PATH.replace("id = \"path\"\n", "id = \"path\"\nparent = \"parent\"\n")
    );
    let mut world = World::from_document(&parse(&text).unwrap()).unwrap();
    let (path, parent) = (
        world.handle("path").unwrap(),
        world.handle("parent").unwrap(),
    );
    let mut transform = *world.local_transform(parent).unwrap();
    transform.position = Vec3::Y;
    world.set_local_transform(parent, transform).unwrap();
    // Кеш мира ещё не пересчитан.
    assert_eq!(world.world_matrix(path), Some(Mat4::IDENTITY));
    let matrix = world.current_world_matrix(path).unwrap();
    assert_eq!(matrix, Mat4::from_translation(Vec3::Y));

    let mut invalid = world.spline(path).unwrap().clone();
    invalid.points[0].position[0] = f32::NAN;
    assert!(world.set_spline(path, Some(invalid)).is_err());
    assert_eq!(world.spline(path).unwrap().points.len(), 2);
    world.set_spline(path, None).unwrap();
    assert_eq!(world.spline(path), None);
    world
        .set_spline(parent, Some(SplineComponent::default()))
        .unwrap();
    assert!(world.spline(parent).is_some());
    world.despawn_many(&[parent]).unwrap();
    assert!(world.set_spline(parent, None).is_err());
}

#[test]
fn scene_replacement_keeps_only_persistent_splines() {
    let old = CAMERA.replace("id = \"camera\"", "id = \"old_camera\"");
    let kept = PATH.replace("id = \"path\"\n", "id = \"kept\"\nkeep_on_load = true\n");
    let mut world = World::from_document(&parse(&format!("{old}{PATH}{kept}")).unwrap()).unwrap();
    let next = World::from_document(&parse(CAMERA).unwrap()).unwrap();
    world.replace_nonpersistent(next).unwrap();
    assert!(world.object_by_id("path").is_none());
    let handle = world.handle("kept").unwrap();
    assert_eq!(world.spline(handle).unwrap().points.len(), 2);
}
/// Тесселяция за один проход даёт те же точки и расстояния, что и точный запрос по расстоянию.
#[test]
fn tessellation_matches_distance_samples() {
    let points = [
        [0.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [3.0, 0.0, 4.0],
        [3.0, 0.0, 4.0],
        [-1.0, 2.0, 5.0],
    ];
    let matrix = Mat4::from_scale_rotation_translation(
        Vec3::new(2.0, 0.5, 1.0),
        glam::Quat::from_rotation_y(0.7),
        Vec3::new(5.0, -3.0, 1.0),
    );
    for kind in SplineKind::ALL {
        for closed in [false, true] {
            let spline = SplineComponent {
                kind,
                closed,
                points: points.map(SplinePoint::new).to_vec(),
            };
            let length = spline.length(matrix).unwrap().unwrap();
            let sections = spline.tessellate(matrix, 0.2, 4096).unwrap();
            assert!((sections.last().unwrap().distance - f64::from(length)).abs() < 1.0e-3);
            for pair in sections.windows(2) {
                assert!(pair[1].distance >= pair[0].distance);
                assert!(
                    pair[1].position.distance(pair[0].position) <= 0.35,
                    "{kind:?}"
                );
            }
            for section in &sections[..sections.len() - 1] {
                let sample = spline
                    .sample_distance(matrix, section.distance as f32)
                    .unwrap()
                    .unwrap();
                assert!(
                    sample.position.distance(section.position) < 1.0e-2,
                    "{kind:?}"
                );
            }
        }
    }
}

#[test]
fn tessellation_is_bounded_and_handles_degenerate_curves() {
    let long = SplineComponent {
        kind: SplineKind::Linear,
        closed: true,
        points: (0..MAX_SPLINE_POINTS)
            .map(|index| SplinePoint::new([index as f32 * 1.0e4, (index % 2) as f32, 0.0]))
            .collect(),
    };
    let sections = long.tessellate(Mat4::IDENTITY, 0.02, 4096).unwrap();
    assert!(sections.len() <= 4096 && sections.len() > MAX_SPLINE_POINTS);
    assert_eq!(sections[0].position, sections.last().unwrap().position);

    let mut spline = SplineComponent::default();
    assert!(
        spline
            .tessellate(Mat4::IDENTITY, 0.1, 64)
            .unwrap()
            .is_empty()
    );
    spline.points = vec![SplinePoint::new([1.0; 3]); 3];
    let sections = spline.tessellate(Mat4::IDENTITY, 0.1, 64).unwrap();
    assert!(sections.iter().all(|section| section.distance == 0.0));
    let huge = Mat4::from_scale(Vec3::splat(f32::MAX));
    spline.points[1].position = [1.0e10, 0.0, 0.0];
    assert_eq!(
        spline.tessellate(huge, 0.1, 64),
        Err(SplineError::NonFiniteResult)
    );
}
