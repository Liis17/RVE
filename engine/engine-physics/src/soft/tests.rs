use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;

use glam::{DVec3, Quat, Vec3};

use super::*;
use crate::{ExactPose, ExactPosition};

#[allow(dead_code)]
#[path = "../../examples/soft_body_bench/torso.rs"]
mod torso;

const TICK: f32 = 1.0 / 60.0;
const GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

fn threads(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).unwrap()
}

/// Замкнутая коробка с центром в нуле.
fn box_mesh(half: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let positions = (0..8)
        .map(|corner| {
            let sign = |bit: u32| if corner >> bit & 1 == 1 { 1.0 } else { -1.0 };
            half * Vec3::new(sign(0), sign(1), sign(2))
        })
        .collect();
    let quads = [
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    let triangles = quads
        .iter()
        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
        .collect();
    (positions, triangles)
}

fn box_cage(half: Vec3, resolution: u32) -> SoftCage {
    let (positions, triangles) = box_mesh(half);
    build_soft_volume(&positions, &triangles, resolution).unwrap()
}

fn body(cage: SoftCage, settings: SoftBodySettings) -> SoftBody {
    SoftBody::new(Arc::new(cage), settings, ExactPose::IDENTITY).unwrap()
}

fn run(body: &mut SoftBody, ticks: usize, gravity: Vec3) {
    for _ in 0..ticks {
        step_soft_bodies(std::slice::from_mut(body), TICK, gravity, threads(1)).unwrap();
    }
}

/// Удлинение столба, подвешенного за верхнюю грань, в долях аналитического ρgL²/2E. Ширина —
/// четверть длины.
fn hanging_stretch(length: f32, poisson_ratio: f32, resolution: u32, microsteps: u32) -> f32 {
    let (width, young_modulus) = (length * 0.25, 20_000.0);
    let mut cage = box_cage(Vec3::new(width, length, width) * 0.5, resolution);
    for (node, softness) in cage.nodes.iter().zip(&mut cage.softness) {
        if node.y > length * 0.5 - 1.0e-4 {
            *softness = 0.0;
        }
    }
    let settings = SoftBodySettings {
        young_modulus,
        poisson_ratio,
        damping: 8.0,
        microsteps,
        ..Default::default()
    };
    let mut body = body(cage, settings);
    run(&mut body, 300, GRAVITY);
    let tip: Vec<_> = body
        .positions()
        .zip(body.cage().nodes())
        .filter(|(_, rest)| rest.y < -length * 0.5 + 1.0e-4)
        .map(|(position, rest)| rest.y - position.y)
        .collect();
    let stretch = tip.iter().sum::<f32>() / tip.len() as f32;
    stretch / (settings.density * -GRAVITY.y * length * length / (2.0 * young_modulus))
}

/// Наибольшее изменение расстояния между узлами в долях размера тела: сдвиг и поворот не влияют.
fn shape_error(body: &SoftBody) -> f32 {
    let rest = body.cage().nodes();
    let moved: Vec<_> = body.positions().collect();
    let mut size = 0.0_f32;
    let mut error = 0.0_f32;
    for first in 0..rest.len() {
        for second in 0..first {
            let length = rest[first].distance(rest[second]);
            size = size.max(length);
            error = error.max((moved[first].distance(moved[second]) - length).abs());
        }
    }
    error / size
}

fn volume(body: &SoftBody) -> f32 {
    let moved: Vec<_> = body.positions().collect();
    tetrahedra_volumes(body.cage(), &moved).sum()
}

fn tetrahedra_volumes<'a>(cage: &'a SoftCage, nodes: &'a [Vec3]) -> impl Iterator<Item = f32> + 'a {
    cage.tetrahedra().iter().map(|tetrahedron| {
        let [a, b, c, d] = tetrahedron.map(|node| nodes[node as usize]);
        (b - a).dot((c - a).cross(d - a)) / 6.0
    })
}

/// Импульс и момент импульса относительно начала координат.
fn momentum(body: &SoftBody) -> (DVec3, DVec3) {
    let masses = body.nodes.iter().map(|node| f64::from(node.w).recip());
    body.positions().zip(body.velocities()).zip(masses).fold(
        (DVec3::ZERO, DVec3::ZERO),
        |(linear, angular), ((position, velocity), mass)| {
            let impulse = velocity.as_dvec3() * mass;
            (
                linear + impulse,
                angular + position.as_dvec3().cross(impulse),
            )
        },
    )
}

fn place(body: &mut SoftBody, position: impl Fn(Vec3) -> Vec3) {
    let cage = Arc::clone(body.cage());
    for (node, &rest) in body.nodes.iter_mut().zip(cage.nodes()) {
        *node = (position(rest) - rest).extend(node.w);
    }
}

fn free_settings() -> SoftBodySettings {
    SoftBodySettings {
        gravity_scale: 0.0,
        damping: 0.0,
        ..Default::default()
    }
}

fn sphere_region(center: Vec3, radius: f32) -> SoftRegion {
    SoftRegion {
        center,
        rotation: Quat::IDENTITY,
        radii: Vec3::splat(radius),
        falloff: 0.5,
        interior: RegionInterior::Mesh,
    }
}

fn torso_cages(resolution: u32) -> (Vec<Vec3>, Vec<SoftCage>) {
    let (positions, triangles) = torso::mesh(0.01);
    let cages = build_soft_regions(&positions, &triangles, &torso::regions(), resolution).unwrap();
    (positions, cages)
}

#[test]
fn rest_with_rest_targets_stays_exactly_zero() {
    let (_, cages) = torso_cages(8);
    for cage in cages.into_iter().chain([box_cage(Vec3::splat(0.2), 4)]) {
        let rest = cage.nodes().to_vec();
        let mut body = body(cage, free_settings());
        for _ in 0..300 {
            body.set_targets(ExactPosition::ZERO, &rest).unwrap();
            run(&mut body, 1, GRAVITY);
        }
        assert!(body.nodes.iter().all(|node| node.truncate() == Vec3::ZERO));
        assert!(body.velocities().all(|velocity| velocity == Vec3::ZERO));
    }
}

#[test]
fn rotated_rest_pose_does_not_drift() {
    let pose = ExactPose::new(
        Vec3::new(3.0, -1.0, 2.0),
        Quat::from_euler(glam::EulerRot::XYZ, 0.7, -1.1, 2.0),
    )
    .unwrap();
    let cage = Arc::new(box_cage(Vec3::splat(0.2), 6));
    let mut body = SoftBody::new(cage, free_settings(), pose).unwrap();
    let start: Vec<_> = body.positions().collect();
    run(&mut body, 600, GRAVITY);
    let drift = body
        .positions()
        .zip(start)
        .map(|(now, before)| now.distance(before))
        .fold(0.0, f32::max);
    println!("drift {drift:e}");
    assert!(drift < 1.0e-5, "{drift}");
}

#[test]
fn free_body_keeps_momentum_and_volume() {
    let mut body = body(box_cage(Vec3::new(0.2, 0.1, 0.15), 6), free_settings());
    let spin = Vec3::new(1.0, 2.0, -0.5);
    let drift = Vec3::new(0.3, -0.2, 0.1);
    let rest = body.cage().nodes().to_vec();
    for (velocity, rest) in body.velocities.iter_mut().zip(&rest) {
        *velocity = (drift + spin.cross(*rest)).into();
    }
    let (linear, angular) = momentum(&body);
    let initial_volume = volume(&body);
    let mut worst = 0.0_f32;
    for _ in 0..120 {
        run(&mut body, 1, GRAVITY);
        worst = worst.max((volume(&body) / initial_volume - 1.0).abs());
    }
    let (linear_after, angular_after) = momentum(&body);
    let linear_error = linear_after.distance(linear) / linear.length();
    // Вклад общего движения в момент вычитается: центр масс начал из нуля.
    let angular_error = angular_after.distance(angular) / angular.length();
    println!("volume {worst:e}, linear {linear_error:e}, angular {angular_error:e}");
    assert!(worst < 0.01, "{worst}");
    assert!(linear_error < 1.0e-3, "{linear_error}");
    assert!(angular_error < 0.05, "{angular_error}");
}

#[test]
fn squashed_body_returns_to_its_shape() {
    let settings = SoftBodySettings {
        damping: 2.0,
        ..free_settings()
    };
    for resolution in [4, 8] {
        let mut body = body(box_cage(Vec3::splat(0.2), resolution), settings);
        let rest_volume = volume(&body);
        place(&mut body, |rest| rest * Vec3::new(1.0, 0.5, 1.0));
        assert!(shape_error(&body) > 0.2);
        run(&mut body, 300, GRAVITY);
        let error = shape_error(&body);
        println!("resolution {resolution}: shape error {error:e}");
        assert!(error <= 0.02, "{error}");
        assert!((volume(&body) / rest_volume - 1.0).abs() < 0.02);
    }
}

fn single_tetrahedron() -> SoftCage {
    let mut cage = box_cage(Vec3::splat(0.05), 2);
    cage.nodes = vec![Vec3::ZERO, Vec3::X * 0.1, Vec3::Y * 0.1, Vec3::Z * 0.1];
    cage.softness = vec![1.0; 4];
    cage.tetrahedra = vec![[0, 1, 2, 3]];
    cage.fill = vec![1.0];
    cage
}

#[test]
fn inverted_and_collapsed_bodies_recover() {
    let settings = SoftBodySettings {
        damping: 4.0,
        ..free_settings()
    };
    type Deform = fn(Vec3) -> Vec3;
    let cases: [(&str, Deform); 7] = [
        ("mirrored", |rest| rest * Vec3::new(1.0, -1.0, 1.0)),
        ("inside out", |rest| -rest),
        ("flat", |rest| rest * Vec3::new(1.0, 0.0, 1.0)),
        ("line", |rest| rest * Vec3::X),
        ("diagonal line", |rest| {
            Vec3::ONE * rest.dot(Vec3::new(0.3, 0.4, 0.2))
        }),
        ("point", |_| Vec3::splat(0.3)),
        ("scrambled", |rest| {
            let hash = |value: f32| (value * 12_345.67).sin() * 0.2;
            Vec3::new(
                hash(rest.x + rest.y),
                hash(rest.y - rest.z),
                hash(rest.z * 2.0 + rest.x),
            )
        }),
    ];
    for (name, position) in cases {
        for (kind, cage) in [
            ("single", single_tetrahedron()),
            ("box", box_cage(Vec3::splat(0.2), 4)),
        ] {
            let mut body = body(cage, settings);
            place(&mut body, position);
            for _ in 0..300 {
                run(&mut body, 1, GRAVITY);
                assert!(body.positions().all(Vec3::is_finite), "{name} {kind}");
                assert!(body.velocities().all(Vec3::is_finite), "{name} {kind}");
            }
            let moved: Vec<_> = body.positions().collect();
            let lowest = tetrahedra_volumes(body.cage(), &moved)
                .zip(tetrahedra_volumes(body.cage(), body.cage().nodes()))
                .map(|(now, rest)| now / rest)
                .fold(f32::INFINITY, f32::min);
            let error = shape_error(&body);
            println!("{name} {kind}: lowest volume {lowest}, shape error {error:e}");
            assert!(lowest > 0.9, "{name} {kind}: {lowest}");
            assert!(error < 0.02, "{name} {kind}: {error}");
        }
    }
}

/// Допуски измерены. Грубая сетка жёстче теории из-за линейных тетраэдров. Мелкая мягче из-за
/// одного прохода на микрошаг: ошибка растёт как E·(микрошаг / ячейка)²/ρ. Настройки по умолчанию
/// держат прогиб в пределах 1,2; половина микрошагов записана для сравнения.
#[test]
fn stiffness_matches_theory_across_resolutions_and_microsteps() {
    let usual = SoftBodySettings::default().microsteps;
    for (length, poisson_ratio, resolution, microsteps, softest) in [
        (0.4, 0.45, 4, 4, 1.35),
        (0.4, 0.45, 8, 4, 1.35),
        (0.4, 0.45, 16, 4, 1.35),
        (0.4, 0.45, 4, usual, 1.2),
        (0.4, 0.45, 8, usual, 1.2),
        (0.4, 0.45, 16, usual, 1.2),
        (0.4, 0.2, 8, 4, 1.35),
        (0.4, 0.2, 8, usual, 1.2),
        // Масштаб мягкой зоны персонажа: ячейки 24 и 16 мм.
        (0.192, 0.45, 8, 4, 1.35),
        (0.192, 0.45, 8, usual, 1.2),
        (0.192, 0.45, 12, 4, 1.8),
        (0.192, 0.45, 12, usual, 1.2),
    ] {
        let ratio = hanging_stretch(length, poisson_ratio, resolution, microsteps);
        println!(
            "L={length}, v={poisson_ratio}, resolution {resolution}, {microsteps} microsteps: {ratio:.3}"
        );
        assert!(
            (0.8..=softest).contains(&ratio),
            "{length} {poisson_ratio} {resolution} {microsteps}: {ratio}"
        );
    }
}

#[test]
fn stiff_and_incompressible_bodies_return_to_their_shape() {
    for young_modulus in [1.0e5, 1.0e6, 1.0e9] {
        for poisson_ratio in [0.0, MAX_SOFT_POISSON_RATIO] {
            let settings = SoftBodySettings {
                young_modulus,
                poisson_ratio,
                damping: 2.0,
                ..free_settings()
            };
            let mut body = body(box_cage(Vec3::splat(0.2), 8), settings);
            place(&mut body, |rest| rest * Vec3::new(1.2, 0.7, 1.0));
            run(&mut body, 240, GRAVITY);
            let error = shape_error(&body);
            println!("E={young_modulus}, v={poisson_ratio}: {error:e}");
            assert!(error < 0.02, "{young_modulus} {poisson_ratio}: {error}");
        }
    }
}

#[test]
fn follow_spring_and_displacement_limit_hold_nodes_near_targets() {
    let cage = box_cage(Vec3::splat(0.2), 4);
    let rest = cage.nodes().to_vec();
    for (limit, expected) in [
        (1.0, 9.81 / (std::f32::consts::TAU * 2.0).powi(2)),
        (0.02, 0.02),
    ] {
        let settings = SoftBodySettings {
            max_displacement: limit,
            damping: 6.0,
            ..Default::default()
        };
        let mut body = body(cage.clone(), settings);
        body.reset_to_targets(ExactPosition::ZERO, &rest).unwrap();
        run(&mut body, 300, GRAVITY);
        let sag = body.nodes.iter().map(|node| -node.y).sum::<f32>() / rest.len() as f32;
        assert!((sag / expected - 1.0).abs() < 0.02, "{sag} {expected}");
    }
}

#[test]
fn targets_are_interpolated_across_microsteps() {
    let (_, cages) = torso_cages(8);
    let rest = cages[0].nodes().to_vec();
    let mut body = body(cages[0].clone(), free_settings());
    body.reset_to_targets(ExactPosition::ZERO, &rest).unwrap();
    let speed = Vec3::new(3.0, 0.0, 0.0);
    for tick in 1..=30 {
        let origin = ExactPosition::ZERO + speed * TICK * tick as f32;
        body.set_targets(origin, &rest).unwrap();
        run(&mut body, 1, Vec3::ZERO);
        let pinned = body.nodes.iter().zip(body.velocities());
        for (_, velocity) in pinned.filter(|(node, _)| node.w == 0.0) {
            assert!(velocity.abs_diff_eq(speed, 1.0e-2), "{velocity}");
        }
    }
    let origin = (ExactPosition::ZERO + speed * 0.5).local(body.origin());
    for (node, (position, rest)) in body.nodes.iter().zip(body.positions().zip(&rest)) {
        if node.w == 0.0 {
            assert!(position.abs_diff_eq(*rest + origin, 1.0e-5));
        }
    }
}

#[test]
fn nearly_touching_lobes_get_separate_cages() {
    let (positions, cages) = torso_cages(8);
    let regions = torso::regions();
    assert!(cages[0].cell_size() > torso::GAP * 4.0);
    // Эллипсоиды намеренно заходят в чужой выступ.
    let foreign = |side: f32, region: &SoftRegion| {
        positions
            .iter()
            .filter(|point| point.x * side > 0.0 && region.softness(**point) > 0.0)
            .count()
    };
    assert!(foreign(1.0, &regions[0]) > 0 && foreign(-1.0, &regions[1]) > 0);

    let mut owned = HashSet::new();
    for (cage, side) in cages.iter().zip([-1.0, 1.0]) {
        assert_eq!(cage.diagnostics().parts, 1);
        for vertex in cage.vertices() {
            assert!(owned.insert(vertex.vertex), "{vertex:?}");
            let point = positions[vertex.vertex as usize];
            // Граница владения проходит по середине тела; кольцо вершин шириной в шаг спорное.
            assert!(point.x * side > -0.01, "{point}");
        }
    }
    // Всё, что лежит на выступе внутри своего эллипсоида, привязано.
    for (index, &point) in positions.iter().enumerate() {
        let region = &regions[usize::from(point.x > 0.0)];
        if point.x.abs() > 0.01 && region.softness(point) > 0.0 {
            assert!(owned.contains(&(index as u32)), "{point}");
        }
    }

    // Сетки независимы: движение одной не меняет другую.
    let mut bodies: Vec<_> = cages
        .iter()
        .map(|cage| body(cage.clone(), free_settings()))
        .collect();
    place(&mut bodies[0], |rest| rest * 1.05);
    step_soft_bodies(&mut bodies, TICK, GRAVITY, threads(1)).unwrap();
    assert!(
        bodies[1]
            .nodes
            .iter()
            .all(|node| node.truncate() == Vec3::ZERO)
    );
}

/// Сетка не занимает соседний выступ, хотя эллипсоиды заходят в него на 2 и 5 см: за середину
/// выходит только ячейка с пограничным треугольником.
#[test]
fn cages_stay_out_of_the_other_lobe() {
    let spacing = 0.01;
    let (positions, triangles) = torso::mesh(spacing);
    let wide = torso::regions().map(|region| SoftRegion {
        radii: Vec3::new(0.12, 0.085, 0.095),
        ..region
    });
    for (regions, resolution) in [(torso::regions(), 8), (wide, 12)] {
        let cages = build_soft_regions(&positions, &triangles, &regions, resolution).unwrap();
        for (cage, side) in cages.iter().zip([-1.0, 1.0]) {
            assert_eq!(cage.diagnostics().parts, 1);
            let reach = cage
                .nodes()
                .iter()
                .filter(|node| node.z > torso::RADIUS_Z)
                .map(|node| -node.x * side)
                .fold(f32::NEG_INFINITY, f32::max);
            println!("resolution {resolution}, side {side}: reach {reach}");
            assert!(reach < spacing * 2.0 + cage.cell_size(), "{reach}");
            // Раздел проходит посередине с точностью до шага модели.
            let past = cage
                .vertices()
                .iter()
                .map(|vertex| -positions[vertex.vertex as usize].x * side)
                .fold(f32::NEG_INFINITY, f32::max);
            println!("resolution {resolution}, side {side}: owned past the middle {past}");
            assert!(past < spacing, "{past}");
        }
    }
}

#[test]
fn separate_shells_inside_one_region_are_both_owned() {
    let (mut positions, mut triangles) = box_mesh(Vec3::splat(0.1));
    let (outer, outer_triangles) = box_mesh(Vec3::splat(0.11));
    triangles.extend(
        outer_triangles
            .iter()
            .map(|triangle| triangle.map(|index| index + 8)),
    );
    positions.extend(outer);
    let region = sphere_region(Vec3::ZERO, 0.3);
    let cage = &build_soft_regions(&positions, &triangles, &[region], 8).unwrap()[0];
    assert_eq!(cage.vertices().len(), 16);
}

#[test]
fn equal_claims_go_to_the_first_region() {
    let (positions, triangles) = box_mesh(Vec3::splat(0.1));
    let region = sphere_region(Vec3::ZERO, 0.3);
    assert_eq!(
        build_soft_regions(&positions, &triangles, &[region, region], 6),
        Err(SoftBodyError::RegionMissesSurface { region: 1 })
    );
}

#[test]
fn embedding_reproduces_rest_positions_and_matches_across_the_seam() {
    let (positions, cages) = torso_cages(8);
    let (volume_positions, volume_triangles) = box_mesh(Vec3::new(0.2, 0.1, 0.07));
    let volume = build_soft_volume(&volume_positions, &volume_triangles, 7).unwrap();
    assert_eq!(volume.vertices().len(), 8);
    let mut seam_pairs = 0;
    let all = cages.iter().map(|cage| (&positions, cage));
    for (positions, cage) in all.chain([(&volume_positions, &volume)]) {
        let mut seen = HashMap::new();
        for vertex in cage.vertices() {
            let point = positions[vertex.vertex as usize];
            let sum: Vec3 = vertex
                .nodes
                .iter()
                .zip(vertex.weights)
                .map(|(&node, weight)| cage.nodes()[node as usize] * weight)
                .sum();
            assert!(sum.abs_diff_eq(point, 1.0e-5), "{sum} {point}");
            assert!(
                vertex
                    .weights
                    .iter()
                    .all(|weight| (0.0..=1.0).contains(weight))
            );
            assert!(vertex.softness > 0.0 && vertex.softness <= 1.0);
            let embedding = (vertex.nodes, vertex.weights, vertex.softness);
            if let Some(first) = seen.insert(point.to_array().map(f32::to_bits), embedding) {
                assert_eq!(first, embedding);
                seam_pairs += 1;
            }
        }
    }
    assert!(seam_pairs > 5, "{seam_pairs}");
}

/// Каждая внутренняя грань общая ровно у двух тетраэдров, а остальные образуют точную границу
/// коробки: при несовпадении диагоналей граница оказалась бы внутри.
#[test]
fn neighbouring_cells_share_face_diagonals() {
    let half = Vec3::new(0.2, 0.15, 0.1);
    let cage = box_cage(half, 8);
    assert!(tetrahedra_volumes(&cage, cage.nodes()).all(|volume| volume > 0.0));
    let total: f32 = tetrahedra_volumes(&cage, cage.nodes()).sum();
    assert!((total / (half * 2.0).element_product() - 1.0).abs() < 1.0e-4);

    let mut faces = HashMap::new();
    for [a, b, c, d] in cage.tetrahedra().iter().copied() {
        for mut face in [[a, b, c], [a, b, d], [a, c, d], [b, c, d]] {
            face.sort_unstable();
            *faces.entry(face).or_insert(0) += 1;
        }
    }
    let mut boundary = 0.0;
    for (face, count) in faces {
        assert!(count <= 2);
        if count == 1 {
            let [a, b, c] = face.map(|node| cage.nodes()[node as usize]);
            boundary += (b - a).cross(c - a).length() * 0.5;
        }
    }
    let expected = 8.0 * (half.x * half.y + half.y * half.z + half.z * half.x);
    assert!(
        (boundary / expected - 1.0).abs() < 1.0e-3,
        "{boundary} {expected}"
    );
}

#[test]
fn partly_filled_cells_keep_the_mesh_mass() {
    // Октаэдр не выровнен по ячейкам: без долей заполнения масса завышена в полтора раза и больше.
    let radius = 0.2;
    let positions: Vec<_> = Vec3::AXES
        .iter()
        .flat_map(|axis| [*axis, -*axis])
        .map(|axis| axis * radius)
        .collect();
    let triangles = [
        [0, 2, 4],
        [2, 1, 4],
        [1, 3, 4],
        [3, 0, 4],
        [2, 0, 5],
        [1, 2, 5],
        [3, 1, 5],
        [0, 3, 5],
    ];
    let expected = 4.0 / 3.0 * radius.powi(3);
    for flip in [false, true] {
        let triangles = triangles.map(|[a, b, c]| if flip { [a, c, b] } else { [a, b, c] });
        let cage = build_soft_volume(&positions, &triangles, 10).unwrap();
        let filled: f32 = tetrahedra_volumes(&cage, cage.nodes())
            .zip(&cage.fill)
            .map(|(volume, fill)| volume * fill)
            .sum();
        println!("filled volume {}", filled / expected);
        assert!(
            (filled / expected - 1.0).abs() < 0.15,
            "{}",
            filled / expected
        );
    }
}

#[test]
fn results_do_not_depend_on_thread_count() {
    let (_, cages) = torso_cages(6);
    let simulate = |count: usize| {
        let mut bodies: Vec<_> = (0..6)
            .map(|index| body(cages[index % 2].clone(), SoftBodySettings::default()))
            .collect();
        for tick in 0..60 {
            for (index, body) in bodies.iter_mut().enumerate() {
                let height = 0.05 * (tick as f32 * 0.2 + index as f32).sin();
                let rest = body.cage().nodes().to_vec();
                body.set_targets(Vec3::new(0.0, height, 0.0).into(), &rest)
                    .unwrap();
            }
            let workers =
                body::step_on_workers(&mut bodies, TICK, GRAVITY, threads(count)).unwrap();
            assert_eq!(workers, count.min(6));
        }
        bodies
            .iter()
            .flat_map(|body| {
                body.nodes
                    .iter()
                    .map(|node| node.to_array().map(f32::to_bits))
            })
            .collect::<Vec<_>>()
    };
    let serial = simulate(1);
    for count in [2, 4, 16] {
        assert_eq!(simulate(count), serial, "{count} threads");
    }
}

#[test]
fn far_bodies_match_bodies_near_the_origin() {
    let cage = Arc::new(box_cage(Vec3::splat(0.2), 5));
    let simulate = |offset: f64| {
        let start = ExactPosition::from_meters(DVec3::splat(offset));
        let pose = ExactPose::new(start, Quat::from_rotation_x(0.3)).unwrap();
        let settings = SoftBodySettings::default();
        let mut body = SoftBody::new(Arc::clone(&cage), settings, pose).unwrap();
        // За 3 с падения опора переносится много раз.
        run(&mut body, 180, GRAVITY + Vec3::X);
        let shift = body.origin().relative_to(start);
        assert!(shift.length() > 10.0);
        body.positions()
            .map(|node| node.as_dvec3() + shift)
            .collect::<Vec<_>>()
    };
    let near = simulate(0.0);
    for offset in [-1.0e7, 1.0e7] {
        assert_eq!(simulate(offset), near, "{offset}");
    }
    // Дробная часть не представима в `f32` на таком удалении.
    for offset in [-1.0e7 - 0.3, 1.0e7 + 0.3] {
        for (far, near) in simulate(offset).into_iter().zip(&near) {
            assert!(far.abs_diff_eq(*near, 1.0e-7), "{offset}: {far} {near}");
        }
    }
}

#[test]
fn targets_far_from_the_origin_match_targets_near_it() {
    let (_, cages) = torso_cages(6);
    let cage = Arc::new(cages[0].clone());
    let simulate = |offset: f64| {
        let start = ExactPosition::from_meters(DVec3::splat(offset));
        let pose = ExactPose::new(start, Quat::IDENTITY).unwrap();
        let settings = SoftBodySettings::default();
        let mut body = SoftBody::new(Arc::clone(&cage), settings, pose).unwrap();
        for tick in 1..=300 {
            let moved = start.translated(DVec3::new(f64::from(tick) / 32.0, 0.0, 0.0));
            body.set_targets(moved, cage.nodes()).unwrap();
            run(&mut body, 1, GRAVITY);
        }
        let shift = body.origin().relative_to(start);
        assert!(shift.x > 4.0);
        body.positions()
            .map(|node| node.as_dvec3() + shift)
            .collect::<Vec<_>>()
    };
    let near = simulate(0.0);
    for offset in [-1.0e7, 1.0e7] {
        assert_eq!(simulate(offset), near, "{offset}");
    }
    // Дробная часть не представима в `f32` на таком удалении.
    for offset in [-1.0e7 - 0.3, 1.0e7 + 0.3] {
        for (far, near) in simulate(offset).into_iter().zip(&near) {
            assert!(far.abs_diff_eq(*near, 1.0e-7), "{offset}: {far} {near}");
        }
    }
}

#[test]
fn open_surface_needs_an_explicit_ellipsoid() {
    // Плоский лист: внутренности нет, winding number у поверхности ±0.5.
    let positions: Vec<_> = (0..81)
        .map(|index| Vec3::new((index % 9) as f32 - 4.0, 0.0, (index / 9) as f32 - 4.0) * 0.05)
        .collect();
    let triangles: Vec<_> = (0..64)
        .flat_map(|index| {
            let corner = index / 8 * 9 + index % 8;
            [
                [corner, corner + 9, corner + 1],
                [corner + 1, corner + 9, corner + 10],
            ]
        })
        .collect();
    let mut region = sphere_region(Vec3::new(0.0, 0.01, 0.0), 0.15);
    let result = build_soft_regions(&positions, &triangles, &[region], 8);
    assert!(
        matches!(
            result,
            Err(SoftBodyError::AmbiguousInterior { region: 0 }
                | SoftBodyError::NoInterior { region: 0 })
        ),
        "{result:?}"
    );
    region.interior = RegionInterior::Ellipsoid;
    let cage = &build_soft_regions(&positions, &triangles, &[region], 8).unwrap()[0];
    assert!(!cage.vertices().is_empty());
    assert!(cage.softness().contains(&0.0));
}

#[test]
fn invalid_input_is_reported() {
    use SoftBodyError as Error;
    let (positions, triangles) = box_mesh(Vec3::splat(0.1));
    let volume = |positions: &[Vec3], triangles: &[[u32; 3]], resolution| {
        build_soft_volume(positions, triangles, resolution).map(|_| ())
    };
    assert_eq!(volume(&[], &[], 4), Err(Error::EmptyMesh));
    assert_eq!(volume(&positions, &[[0, 0, 1]], 4), Err(Error::EmptyMesh));
    assert_eq!(
        volume(&positions, &[[0, 1, 8]], 4),
        Err(Error::InvalidTriangleIndex)
    );
    for resolution in [MIN_SOFT_RESOLUTION - 1, MAX_SOFT_RESOLUTION + 1] {
        assert_eq!(
            volume(&positions, &triangles, resolution),
            Err(Error::InvalidResolution)
        );
    }
    assert_eq!(
        volume(&positions, &triangles, MAX_SOFT_RESOLUTION),
        Err(Error::TooManyNodes { region: 0 })
    );
    let mut broken = positions.clone();
    broken[3].y = f32::NAN;
    assert_eq!(volume(&broken, &triangles, 4), Err(Error::NonFiniteInput));
    broken[3].y = 1.0e30;
    assert_eq!(volume(&broken, &triangles, 4), Err(Error::OutsideWorld));
    assert_eq!(
        volume(
            &vec![Vec3::ZERO; MAX_SOFT_INPUT_VERTICES + 1],
            &triangles,
            4
        ),
        Err(Error::TooManyVertices)
    );
    assert_eq!(
        volume(
            &positions,
            &vec![[0, 1, 2]; MAX_SOFT_INPUT_TRIANGLES + 1],
            4
        ),
        Err(Error::TooManyTriangles)
    );

    let regions = |regions: &[SoftRegion], resolution| {
        build_soft_regions(&positions, &triangles, regions, resolution).map(|_| ())
    };
    let good = sphere_region(Vec3::ZERO, 0.3);
    assert_eq!(regions(&[], 4), Err(Error::NoRegions));
    assert_eq!(
        regions(&vec![good; MAX_SOFT_REGIONS + 1], 4),
        Err(Error::TooManyRegions)
    );
    for bad in [
        SoftRegion {
            radii: Vec3::new(0.1, 0.0, 0.1),
            ..good
        },
        SoftRegion {
            radii: Vec3::splat(f32::NAN),
            ..good
        },
        SoftRegion {
            center: Vec3::splat(f32::INFINITY),
            ..good
        },
        SoftRegion {
            rotation: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
            ..good
        },
        SoftRegion {
            falloff: 0.0,
            ..good
        },
        SoftRegion {
            falloff: 1.5,
            ..good
        },
    ] {
        assert_eq!(
            regions(&[good, bad], 4),
            Err(Error::InvalidRegion { region: 1 })
        );
    }
    let missing = sphere_region(Vec3::splat(5.0), 0.3);
    assert_eq!(
        regions(&[good, missing], 4),
        Err(Error::RegionMissesSurface { region: 1 })
    );

    let cage = Arc::new(box_cage(Vec3::splat(0.1), 2));
    let defaults = SoftBodySettings::default();
    for settings in [
        SoftBodySettings {
            poisson_ratio: 0.5,
            ..defaults
        },
        SoftBodySettings {
            poisson_ratio: f32::NAN,
            ..defaults
        },
        SoftBodySettings {
            young_modulus: 0.0,
            ..defaults
        },
        SoftBodySettings {
            density: f32::INFINITY,
            ..defaults
        },
        SoftBodySettings {
            damping: -1.0,
            ..defaults
        },
        SoftBodySettings {
            microsteps: 0,
            ..defaults
        },
        SoftBodySettings {
            microsteps: MAX_SOFT_MICROSTEPS + 1,
            ..defaults
        },
    ] {
        let result = SoftBody::new(Arc::clone(&cage), settings, ExactPose::IDENTITY);
        assert_eq!(result.err(), Some(Error::InvalidSettings));
    }

    let mut body = SoftBody::new(cage, defaults, ExactPose::IDENTITY).unwrap();
    assert_eq!(
        body.set_targets(ExactPosition::ZERO, &[Vec3::ZERO]),
        Err(Error::TargetCountMismatch)
    );
    let broken = vec![Vec3::NAN; body.nodes.len()];
    assert_eq!(
        body.set_targets(ExactPosition::ZERO, &broken),
        Err(Error::NonFiniteInput)
    );
    assert_eq!(
        body.reset_to_targets(ExactPosition::ZERO, &broken),
        Err(Error::NonFiniteInput)
    );
    let bodies = std::slice::from_mut(&mut body);
    for dt in [0.0, -1.0, f32::NAN] {
        assert_eq!(
            step_soft_bodies(bodies, dt, GRAVITY, threads(1)),
            Err(Error::InvalidTimeStep)
        );
    }
    assert_eq!(
        step_soft_bodies(bodies, TICK, Vec3::NAN, threads(1)),
        Err(Error::NonFiniteInput)
    );
}

/// Сетка вдали от начала координат либо годна для расчёта, либо отвергнута до обращения матриц.
#[test]
fn every_built_cage_has_finite_volumes_and_weights() {
    let (positions, triangles) = box_mesh(Vec3::ONE);
    let distant: Vec<_> = positions
        .iter()
        .map(|&point| point * 0.01 + Vec3::X * 9.0e4)
        .collect();
    assert_eq!(
        build_soft_volume(&distant, &triangles, 8),
        Err(SoftBodyError::UnrepresentableGrid { region: 0 })
    );
    let mut rejected = 0;
    for half in [1.0e-20, 1.0e-5, 0.01, 1.0, 1.0e3] {
        for far in [0.0, 1.0, 30.0, 1.0e3, 9.0e4] {
            for resolution in [2, 8] {
                let moved: Vec<_> = positions
                    .iter()
                    .map(|&point| point * half + Vec3::X * far)
                    .collect();
                let region = SoftRegion {
                    radii: Vec3::splat((half * 2.0).clamp(1.0e-4, 1.0e4)),
                    rotation: Quat::from_rotation_z(0.4),
                    ..sphere_region(Vec3::X * far, 1.0)
                };
                let built = [
                    build_soft_volume(&moved, &triangles, resolution),
                    build_soft_regions(&moved, &triangles, &[region], resolution)
                        .map(|mut cages| cages.remove(0)),
                ];
                for result in built {
                    let cage = match result {
                        Ok(cage) => cage,
                        Err(error) => {
                            rejected += i32::from(matches!(
                                error,
                                SoftBodyError::UnrepresentableGrid { .. }
                            ));
                            continue;
                        }
                    };
                    let case = format!("half {half}, far {far}, resolution {resolution}");
                    let cell = cage.cell_size().powi(3) / 6.0;
                    for volume in tetrahedra_volumes(&cage, cage.nodes()) {
                        assert!(
                            volume.is_finite() && volume > cell * 0.9,
                            "{case}: {volume}"
                        );
                    }
                    for vertex in cage.vertices() {
                        assert!(
                            vertex.weights.iter().all(|weight| weight.is_finite()),
                            "{case}"
                        );
                    }
                    let mut body = body(cage, free_settings());
                    run(&mut body, 1, Vec3::ZERO);
                    assert!(body.positions().all(Vec3::is_finite), "{case}");
                }
            }
        }
    }
    assert!(rejected > 0);

    for center in [1.1e5, 1.0e30, f32::MAX] {
        let region = sphere_region(Vec3::splat(center), 1.0);
        assert_eq!(
            build_soft_regions(&positions, &triangles, &[region], 8),
            Err(SoftBodyError::InvalidRegion { region: 0 })
        );
    }
}

/// Поверхность без толщины не даёт внутренности ни при каком разрешении, даже если центры ячеек
/// лежат точно на ней.
#[test]
fn surfaces_without_thickness_are_rejected() {
    let square = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y];
    let bend = |point: Vec3| point + Vec3::Z * 0.05 * (point.x * std::f32::consts::PI).sin();
    let sheet: Vec<_> = (0..81)
        .map(|index| Vec3::new((index % 9) as f32, (index / 9) as f32, 0.0) / 8.0)
        .collect();
    let front: Vec<_> = (0..64)
        .flat_map(|index| {
            let corner = index / 8 * 9 + index % 8;
            [
                [corner, corner + 1, corner + 9],
                [corner + 1, corner + 10, corner + 9],
            ]
        })
        .collect();
    let back: Vec<_> = front.iter().map(|&[a, b, c]| [a, c, b]).collect();
    let bent: Vec<_> = sheet.iter().copied().map(bend).collect();
    // Средняя полка ступени проходит через центры ячеек.
    let step: Vec<_> = [(0.0, -0.25), (0.25, 0.0), (0.75, 0.0), (1.0, 0.25)]
        .into_iter()
        .flat_map(|(x, z)| [Vec3::new(x, 0.0, z), Vec3::new(x, 1.0, z)])
        .collect();
    let step_sides: Vec<_> = [0, 2, 4]
        .into_iter()
        .flat_map(|a| [[a, a + 2, a + 1], [a + 1, a + 2, a + 3]])
        .flat_map(|[a, b, c]| [[a, b, c], [a, c, b]])
        .collect();
    let single = vec![[0, 1, 2], [1, 3, 2]];
    let crossed_diagonals = vec![[0, 1, 2], [1, 3, 2], [0, 1, 3], [0, 3, 2]];
    let meshes = [
        ("square", square.to_vec(), single),
        ("two tessellations", square.to_vec(), crossed_diagonals),
        (
            "two sides",
            sheet.clone(),
            [front.clone(), back.clone()].concat(),
        ),
        (
            "same side twice",
            sheet,
            [front.clone(), front.clone()].concat(),
        ),
        ("step, two sides", step, step_sides),
        ("bent", bent.clone(), front.clone()),
        (
            "bent, two sides",
            bent.clone(),
            [front.clone(), back].concat(),
        ),
        (
            "bent, same side twice",
            bent,
            [front.clone(), front].concat(),
        ),
    ];
    for (name, positions, triangles) in meshes {
        for turn in [
            Quat::IDENTITY,
            Quat::from_rotation_y(0.7),
            Quat::from_rotation_x(-1.1),
        ] {
            let turned: Vec<_> = positions.iter().map(|&point| turn * point).collect();
            let region = sphere_region(turn * Vec3::new(0.5, 0.5, 0.0), 0.8);
            for resolution in 2..=16 {
                let volume = build_soft_volume(&turned, &triangles, resolution).err();
                let zone = build_soft_regions(&turned, &triangles, &[region], resolution).err();
                for error in [volume, zone] {
                    assert!(
                        matches!(
                            error,
                            Some(
                                SoftBodyError::NoInterior { .. }
                                    | SoftBodyError::AmbiguousInterior { .. }
                            )
                        ),
                        "{name} {turn} {resolution}: {error:?}"
                    );
                }
            }
        }
    }

    for thickness in [0.1, 1.0e-3, 1.0e-5] {
        let (positions, triangles) = box_mesh(Vec3::new(0.5, 0.5, thickness * 0.5));
        for resolution in 2..=16 {
            let cage = build_soft_volume(&positions, &triangles, resolution).unwrap();
            assert_eq!(cage.vertices().len(), 8, "{thickness} {resolution}");
        }
    }
}

/// Вырожденный треугольник не влияет на сетку, но его вершина в занятой точке модели привязана.
#[test]
fn degenerate_triangles_do_not_change_the_cage() {
    let (mut positions, mut triangles) = box_mesh(Vec3::splat(0.1));
    let region = sphere_region(Vec3::ZERO, 0.3);
    let volume = build_soft_volume(&positions, &triangles, 4).unwrap();
    let zone = build_soft_regions(&positions, &triangles, &[region], 4).unwrap();
    positions.extend([Vec3::splat(10.0), positions[3], Vec3::ZERO]);
    triangles.extend([[8, 8, 8], [9, 9, 3], [10, 10, 0]]);
    triangles.rotate_right(3);
    let with_extra = build_soft_volume(&positions, &triangles, 4).unwrap();
    let zone_with_extra = build_soft_regions(&positions, &triangles, &[region], 4).unwrap();
    for (clean, extra) in [(&volume, &with_extra), (&zone[0], &zone_with_extra[0])] {
        assert_eq!(clean.nodes(), extra.nodes());
        assert_eq!(clean.tetrahedra(), extra.tetrahedra());
        assert_eq!(clean.diagnostics(), extra.diagnostics());
        assert_eq!(&extra.vertices()[..8], clean.vertices());
        let [twin] = extra.vertices()[8..] else {
            panic!("{:?}", &extra.vertices()[8..]);
        };
        assert_eq!(
            twin,
            SoftVertex {
                vertex: 9,
                ..clean.vertices()[3]
            }
        );
    }
}

/// Ошибка шага обнаруживается до расчёта, и не меняется ни одно тело.
#[test]
fn time_step_is_checked_for_every_body_before_any_moves() {
    let make = |microsteps: u32| {
        let settings = SoftBodySettings {
            microsteps,
            ..Default::default()
        };
        let mut body = body(box_cage(Vec3::splat(0.1), 2), settings);
        place(&mut body, |rest| rest * 1.1);
        body
    };
    for count in [1, 2] {
        // При длинном шаге не подходит первое тело, при коротком — второе.
        for dt in [f32::from_bits(1), 1.0e-20, 1.5e-6, 10.0, 1.0e20, f32::MAX] {
            let mut bodies = [make(1), make(8)];
            let before = bodies.each_ref().map(|body| body.nodes.clone());
            assert_eq!(
                step_soft_bodies(&mut bodies, dt, GRAVITY, threads(count)),
                Err(SoftBodyError::InvalidTimeStep),
                "{dt:e}"
            );
            assert_eq!(bodies.each_ref().map(|body| body.nodes.clone()), before);
        }
    }
    for dt in [1.0e-6, 1.0] {
        for (half, density, young_modulus) in [
            (1.0e-4, 1.0, 1.0e9),
            (0.1, 1.0e3, 2.0e4),
            (1.0e3, 1.0e5, 1.0),
        ] {
            let settings = SoftBodySettings {
                density,
                young_modulus,
                microsteps: 1,
                ..Default::default()
            };
            let mut body = body(box_cage(Vec3::splat(half), 4), settings);
            for _ in 0..100 {
                step_soft_bodies(std::slice::from_mut(&mut body), dt, GRAVITY, threads(1)).unwrap();
            }
            assert!(body.positions().all(Vec3::is_finite), "{dt} {half}");
            assert!(body.velocities().all(Vec3::is_finite), "{dt} {half}");
        }
    }
}

/// Длинные косые треугольники: рамка каждого накрывает всю сетку.
fn long_diagonals(count: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let positions = (0..count)
        .flat_map(|index| {
            let shift = Vec3::new(1.0, -1.0, 0.0) * (index as f32 / count as f32 * 0.1);
            [
                Vec3::splat(-1.0) + shift,
                Vec3::splat(1.0) + shift,
                Vec3::new(0.1, 0.0, -0.1) - shift,
            ]
        })
        .collect();
    let triangles = (0..count)
        .map(|index| [index * 3, index * 3 + 1, index * 3 + 2])
        .collect();
    (positions, triangles)
}

#[test]
fn build_work_is_bounded() {
    let error = SoftBodyError::TooComplex { region: 0 };
    // Одних рамок хватает для отказа: поиск внутренности до предела бы не дошёл.
    let (positions, triangles) = long_diagonals(2_800);
    let region = SoftRegion {
        interior: RegionInterior::Ellipsoid,
        ..sphere_region(Vec3::ZERO, 0.9)
    };
    assert_eq!(
        build_soft_regions(&positions, &triangles, &[region], MAX_SOFT_RESOLUTION),
        Err(error)
    );
    // Здесь рамки укладываются в предел, но каждая точка близка ко всем треугольникам.
    let (positions, triangles) = long_diagonals(4_000);
    assert_eq!(build_soft_volume(&positions, &triangles, 28), Err(error));

    // Обычная плотная модель у предела числа треугольников.
    let (positions, triangles) = torso::mesh(0.0025);
    assert!(triangles.len() > 450_000, "{}", triangles.len());
    let regions = torso::regions().map(|region| SoftRegion {
        radii: region.radii * Vec3::new(1.0, 0.5, 1.0),
        ..region
    });
    let cages = build_soft_regions(&positions, &triangles, &regions, MAX_SOFT_RESOLUTION);
    let nodes = cages
        .unwrap()
        .iter()
        .map(|cage| cage.nodes().len())
        .sum::<usize>();
    println!("{} triangles, {nodes} nodes", triangles.len());
}

/// Спутанная сетка может застрять в равновесии, поэтому одной удачной формы мало. Последние три
/// формы застревают, если группа раскрытия не берёт окружённые ею узлы.
#[test]
fn randomly_scrambled_bodies_recover() {
    let cage = box_cage(Vec3::splat(0.2), 4);
    let settings = SoftBodySettings {
        damping: 4.0,
        ..free_settings()
    };
    for seed in (0..40).chain([87, 166, 396]) {
        let mut body = body(cage.clone(), settings);
        place(&mut body, |rest| {
            let hash = |salt: f32| {
                let phase = rest.dot(Vec3::new(127.1, 311.7, 74.7)) + salt + seed as f32;
                (phase.sin() * 43_758.547).fract() * 0.2
            };
            Vec3::new(hash(0.0), hash(1.7), hash(3.1))
        });
        run(&mut body, 300, GRAVITY);
        let error = shape_error(&body);
        assert!(error < 0.02, "seed {seed}: {error}");
    }
}

/// Делает шаг и возвращает узлы, которые сдвинуло раскрытие: остальные бит в бит совпадают с шагом
/// без него.
fn step_and_find_recovered(body: &mut SoftBody) -> Vec<usize> {
    let mut plain = body.clone();
    plain.deform(TICK, GRAVITY);
    run(body, 1, GRAVITY);
    (0..body.nodes.len())
        .filter(|&node| {
            body.nodes[node] != plain.nodes[node] || body.velocities[node] != plain.velocities[node]
        })
        .collect()
}

#[test]
fn recovery_of_one_tetrahedron_leaves_the_rest_of_a_spinning_body_alone() {
    let cage = box_cage(Vec3::splat(0.2), 10);
    let rest = cage.nodes().to_vec();
    // Мягкий материал не раскрывается сам за первый же шаг.
    let settings = SoftBodySettings {
        young_modulus: 100.0,
        ..free_settings()
    };
    let spin = Vec3::new(0.1, 0.2, -0.05);
    for point in [Vec3::splat(-0.2), Vec3::ZERO] {
        let mut body = body(cage.clone(), settings);
        for (velocity, rest) in body.velocities.iter_mut().zip(&rest) {
            *velocity = spin.cross(*rest).into();
        }
        // Ближайшая к точке вершина одного из ближайших тетраэдров уходит за противоположную грань.
        let distance = |node: u32| rest[node as usize].distance(point);
        let mut nodes = *cage
            .tetrahedra()
            .iter()
            .min_by(|first, second| {
                let total = |nodes: &[u32; 4]| nodes.iter().map(|&node| distance(node)).sum();
                f32::total_cmp(&total(first), &total(second))
            })
            .unwrap();
        nodes.sort_by(|first, second| distance(*first).total_cmp(&distance(*second)));
        let [apex, a, b, c] = nodes.map(|node| rest[node as usize]);
        let normal = (b - a).cross(c - a).normalize();
        let height = (apex - a).dot(normal);
        body.nodes[nodes[0] as usize] -= (normal * height * 2.0).extend(0.0);
        let (_, angular) = momentum(&body);

        let mut recovered = HashSet::new();
        for tick in 0..120 {
            let moved = step_and_find_recovered(&mut body);
            assert!(tick > 0 || !moved.is_empty());
            recovered.extend(moved);
        }
        let reach = recovered
            .iter()
            .map(|&node| rest[node].distance(apex))
            .fold(0.0, f32::max);
        let (_, angular_after) = momentum(&body);
        let angular_error = angular_after.distance(angular) / angular.length();
        let error = shape_error(&body);
        println!(
            "{point}: {} of {} nodes within {reach}, angular {angular_error:e}, shape {error:e}",
            recovered.len(),
            rest.len()
        );
        assert!(reach < cage.cell_size() * 2.5, "{reach}");
        assert!(angular_error < 5.0e-3, "{angular_error}");
        assert!(error < 0.02, "{error}");
    }
}

#[test]
fn recovery_keeps_momentum_of_a_mirrored_spinning_body() {
    let mut body = body(box_cage(Vec3::splat(0.2), 4), free_settings());
    let rest = body.cage().nodes().to_vec();
    let mirrored = |rest: Vec3| rest * Vec3::new(1.0, -1.0, 1.0);
    place(&mut body, mirrored);
    for (velocity, &rest) in body.velocities.iter_mut().zip(&rest) {
        *velocity = Vec3::new(3.0, 5.0, -2.0).cross(mirrored(rest)).into();
    }
    let mut active = 0;
    for _ in 0..30 {
        let mut plain = body.clone();
        plain.deform(TICK, GRAVITY);
        active += usize::from(!step_and_find_recovered(&mut body).is_empty());
        let (linear, angular) = momentum(&plain);
        let (linear_after, angular_after) = momentum(&body);
        let mass: f64 = body
            .nodes
            .iter()
            .map(|node| f64::from(node.w).recip())
            .sum();
        assert!(linear_after.distance(linear) / mass < 1.0e-4);
        let error = angular_after.distance(angular) / angular.length();
        assert!(error < 1.0e-3, "{error}");
    }
    println!("recovery worked for {active} ticks");
    assert!(active > 1);
}

/// Группа, вывернутая у самого предела, поворачивается к своей форме и не должна выйти за него.
#[test]
fn recovery_respects_the_displacement_limit() {
    let settings = SoftBodySettings {
        young_modulus: 1.0,
        follow_frequency: 0.0,
        ..free_settings()
    };
    let limit = settings.max_displacement;
    let rest = single_tetrahedron().nodes().to_vec();
    let mut active = 0;
    let mut farthest = 0.0_f32;
    for seed in 0..200 {
        let mut body = body(single_tetrahedron(), settings);
        body.reset_to_targets(ExactPosition::ZERO, &rest).unwrap();
        let random = |index: usize| {
            let hash = |salt: f32| {
                ((index as f32 * 12.9898 + seed as f32 + salt).sin() * 43_758.547).fract()
            };
            Vec3::new(hash(0.0), hash(1.7), hash(3.1))
        };
        let shift = random(4).normalize() * limit;
        for (index, node) in body.nodes.iter_mut().enumerate() {
            let offset = shift + random(index) * limit;
            *node = offset.clamp_length_max(limit).extend(node.w);
        }
        for _ in 0..30 {
            active += usize::from(!step_and_find_recovered(&mut body).is_empty());
            for (position, target) in body.positions().zip(&rest) {
                farthest = farthest.max(position.distance(*target));
            }
        }
    }
    println!("recovery worked for {active} ticks, farthest {farthest}");
    assert!(active > 0);
    assert!(farthest < limit + 1.0e-6, "{farthest}");
}

/// Закреплённая грань задаёт место формы целей, поэтому вершина идёт к своей цели по прямой.
#[test]
fn recovery_leads_to_the_shape_of_deformed_targets() {
    let mut cage = single_tetrahedron();
    cage.softness = vec![0.0, 0.0, 0.0, 1.0];
    let mut targets = cage.nodes().to_vec();
    targets[3] += Vec3::new(0.06, 0.03, 0.02);
    let settings = SoftBodySettings {
        young_modulus: 1.0,
        follow_frequency: 0.0,
        max_displacement: 1.0,
        ..free_settings()
    };
    let mut body = body(cage, settings);
    body.reset_to_targets(ExactPosition::ZERO, &targets)
        .unwrap();
    let start = Vec3::new(0.0, 0.0, -0.1);
    body.nodes[3] = (start - body.cage().nodes()[3]).extend(body.nodes[3].w);
    run(&mut body, 12, GRAVITY);
    let way = targets[3] - start;
    let moved = body.positions().last().unwrap() - start;
    let aside = moved.reject_from(way).length() / way.length();
    println!("moved {moved}, aside {aside}");
    assert!(moved.length() > way.length() * 0.4, "{moved}");
    assert!(aside < 0.01, "{aside}");
}

/// Жёсткий участок вдавлен в тело так глубоко, что под его краем тетраэдры выворачиваются.
#[test]
fn recovery_keeps_a_held_dent() {
    let cage = box_cage(Vec3::splat(0.2), 10);
    let rest = cage.nodes().to_vec();
    let settings = SoftBodySettings {
        max_displacement: 0.4,
        gravity_scale: 0.0,
        ..Default::default()
    };
    for (depth, width) in [(0.2, 0.1), (0.25, 0.1), (0.25, 0.06)] {
        let mut dented = body(cage.clone(), settings);
        dented.reset_to_targets(ExactPosition::ZERO, &rest).unwrap();
        let held: Vec<_> = (0..rest.len())
            .filter(|&node| rest[node].y > 0.2 - 1.0e-4 && rest[node].with_y(0.0).length() < width)
            .collect();
        // Тяжёлый узел не сдвигают ни тетраэдры, ни раскрытие.
        for &node in &held {
            dented.nodes[node].w *= 1.0e-5;
        }
        let mut plain = dented.clone();
        let hold = |body: &mut SoftBody, tick: usize| {
            let pressed = depth * (tick as f32 / 20.0).min(1.0);
            for &node in &held {
                body.nodes[node] = (Vec3::NEG_Y * pressed).extend(body.nodes[node].w);
                body.velocities[node] = glam::Vec3A::ZERO;
            }
        };
        let mut recovered = HashSet::new();
        for tick in 1..=180 {
            hold(&mut dented, tick);
            hold(&mut plain, tick);
            recovered.extend(step_and_find_recovered(&mut dented));
            plain.deform(TICK, GRAVITY);
        }
        let outside: Vec<_> = (0..rest.len())
            .filter(|node| !recovered.contains(node) && !held.contains(node))
            .collect();
        let dent = |body: &SoftBody| {
            let depths = outside
                .iter()
                .map(|&node| body.nodes[node].truncate().length());
            depths.sum::<f32>()
        };
        let kept = dent(&dented) / dent(&plain);
        let difference = outside
            .iter()
            .map(|&node| (dented.nodes[node] - plain.nodes[node]).truncate().length())
            .fold(0.0, f32::max);
        // Сжатые у края тетраэдры дрожат и без раскрытия.
        let speed = |body: &SoftBody| {
            let mut speeds: Vec<_> = outside
                .iter()
                .map(|&node| body.velocities[node].length())
                .collect();
            speeds.sort_by(f32::total_cmp);
            speeds[speeds.len() * 95 / 100]
        };
        let shaking = speed(&dented) / speed(&plain);
        run(&mut dented, 300, GRAVITY);
        let error = shape_error(&dented);
        println!(
            "depth {depth}, width {width}: {} of {} nodes, dent {kept}, difference {difference}, shaking {shaking}, released {error:e}",
            recovered.len(),
            rest.len()
        );
        assert!(!recovered.is_empty() && recovered.len() < rest.len() / 30);
        assert!(kept > 0.98, "{kept}");
        assert!(difference < depth * 0.02, "{difference}");
        assert!(shaking < 1.6, "{shaking}");
        assert!(error < 0.02, "{error}");
    }
}

#[test]
fn scrambled_body_returns_to_rotated_targets_with_pinned_nodes() {
    let (_, cages) = torso_cages(8);
    let turn = Quat::from_euler(glam::EulerRot::XYZ, 0.7, -1.1, 2.0);
    let settings = SoftBodySettings {
        max_displacement: 0.4,
        ..free_settings()
    };
    for cage in cages {
        let targets: Vec<_> = cage.nodes().iter().map(|&node| turn * node).collect();
        let mut body = body(cage, settings);
        body.reset_to_targets(ExactPosition::ZERO, &targets)
            .unwrap();
        for (index, node) in body.nodes.iter_mut().enumerate() {
            if node.w > 0.0 {
                let hash = |salt: f32| ((index as f32 * 12.9898 + salt).sin() * 43_758.547).fract();
                *node += Vec3::new(hash(0.0), hash(1.7), hash(3.1)).extend(0.0) * 0.2;
            }
        }
        assert!(!step_and_find_recovered(&mut body).is_empty());
        run(&mut body, 300, Vec3::ZERO);
        let error = body
            .positions()
            .zip(&targets)
            .map(|(position, target)| position.distance(*target))
            .fold(0.0, f32::max);
        println!("distance to targets {error:e}");
        assert!(error < 1.0e-3, "{error}");
    }
}

/// Лента сложена вдвое: точка нижней ветви ближе к центру второй зоны по прямой, но по поверхности
/// до первой зоны намного короче.
#[test]
fn ownership_follows_the_surface_not_the_straight_line() {
    let lower = (0..=20).map(|step| Vec3::new(step as f32 * 0.05, 0.0, 0.0));
    let upper = (0..=20).map(|step| Vec3::new(1.0 - step as f32 * 0.05, 0.0, 0.1));
    let positions: Vec<_> = lower
        .chain(upper)
        .flat_map(|point| [point, point + Vec3::Y * 0.05])
        .collect();
    let triangles: Vec<_> = (0..41)
        .flat_map(|segment| {
            let corner = segment * 2;
            [
                [corner, corner + 1, corner + 2],
                [corner + 2, corner + 1, corner + 3],
            ]
        })
        .collect();
    let region = |center| SoftRegion {
        interior: RegionInterior::Ellipsoid,
        ..sphere_region(center, 2.0)
    };
    let regions = [region(Vec3::ZERO), region(Vec3::new(0.5, 0.0, 0.1))];
    let cages = build_soft_regions(&positions, &triangles, &regions, 8).unwrap();
    let point = Vec3::new(0.45, 0.0, 0.0);
    assert!(point.distance(regions[1].center) < point.distance(regions[0].center) * 0.5);
    let owns = |cage: &SoftCage| {
        cage.vertices()
            .iter()
            .any(|vertex| positions[vertex.vertex as usize].abs_diff_eq(point, 1.0e-4))
    };
    assert!(owns(&cages[0]) && !owns(&cages[1]));
}
