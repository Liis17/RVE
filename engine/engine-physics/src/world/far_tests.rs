//! Симуляция и запросы далеко от начала мира.

use super::*;
use crate::{CharacterController, ExactRay, JointKind, QueryFilter, QueryOverrides};
use engine_scene::WorldPosition;
use glam::DVec3;

const FAR: f64 = 10_000_000.0;
const DT: f32 = 1.0 / 60.0;

fn at(origin: ExactPosition, x: f32, y: f32, z: f32) -> ExactPose {
    ExactPose {
        position: origin + Vec3::new(x, y, z),
        rotation: Quat::IDENTITY,
    }
}

fn places() -> [ExactPosition; 5] {
    [
        DVec3::ZERO,
        DVec3::splat(FAR),
        DVec3::splat(-FAR),
        DVec3::new(FAR, 0.0, -FAR),
        // Локальные ±500 м: движение пересекает границу сектора.
        DVec3::new(511.9, -511.95, 1535.9),
    ]
    .map(ExactPosition::from_meters)
}

/// Пол, стопка, снаряд с CCD, маятник на мировом якоре и пара на шарнире. Возвращает тела,
/// чьё движение сравнивается.
fn build_area(world: &mut PhysicsWorld, origin: ExactPosition) -> Vec<BodyHandle> {
    let cube = || Shape::cuboid(Vec3::splat(0.5)).unwrap();
    let mut insert = |desc: BodyDesc| world.insert_body(desc).unwrap();
    insert(BodyDesc::static_collider(
        Shape::cuboid(Vec3::new(200.0, 0.5, 200.0)).unwrap(),
        at(origin, 90.0, -0.5, 60.0),
    ));
    let mut bodies: Vec<_> = (0..3)
        .map(|level| {
            insert(BodyDesc::dynamic(
                cube(),
                at(origin, 0.1 * level as f32, 0.52 + 1.02 * level as f32, 0.0),
                1.0,
            ))
        })
        .collect();
    insert(BodyDesc::static_collider(
        Shape::cuboid(Vec3::new(0.01, 2.0, 2.0)).unwrap(),
        at(origin, 20.0, 2.0, 20.0),
    ));
    let bullet = insert(BodyDesc::dynamic(
        Shape::sphere(0.05).unwrap(),
        at(origin, 10.0, 2.0, 20.0),
        0.1,
    ));
    let bob_pose = at(origin, 2.0, 5.0, -20.0);
    let bob = insert(BodyDesc::dynamic(
        Shape::sphere(0.2).unwrap(),
        bob_pose,
        1.0,
    ));
    let (left_pose, right_pose) = (at(origin, 0.0, 3.0, -30.0), at(origin, 1.5, 3.0, -30.0));
    let left = insert(BodyDesc::dynamic(cube(), left_pose, 1.0));
    let right = insert(BodyDesc::dynamic(cube(), right_pose, 2.0));
    world.bodies.get_mut(&bullet).unwrap().linear_velocity = Vec3::X * 300.0;
    for (handle, body, connected, anchor) in [
        (1, (bob, bob_pose), None, Vec3::X * -2.0),
        (
            2,
            (left, left_pose),
            Some((right, right_pose)),
            Vec3::X * 0.75,
        ),
    ] {
        let handle = JointHandle(handle + 10 * bodies[0].0);
        let desc = JointDesc::from_poses(JointKind::BallSocket, body, connected, anchor, Vec3::Y);
        world.insert_joint(handle, desc).unwrap();
    }
    bodies.extend([bullet, bob, left, right]);
    bodies
}

fn run(threads: usize, origins: &[ExactPosition]) -> Vec<Vec<Vec<DVec3>>> {
    let mut world = PhysicsWorld::default();
    world.set_solver_threads(NonZeroUsize::new(threads).unwrap());
    world.test_parallel_min_constraints = 1;
    let areas: Vec<_> = origins
        .iter()
        .map(|&origin| (origin, build_area(&mut world, origin)))
        .collect();
    let mut track = vec![Vec::new(); origins.len()];
    for _ in 0..240 {
        world.step_fixed(DT).unwrap();
        for ((origin, bodies), track) in areas.iter().zip(&mut track) {
            track.push(
                bodies
                    .iter()
                    .map(|body| world.bodies[body].pose.position.relative_to(*origin))
                    .collect(),
            );
        }
    }
    assert_eq!(world.skipped_pairs, 0);
    track
}

#[test]
fn distant_areas_simulate_together_like_one_near_the_origin() {
    let near = run(1, &places()[..1]).remove(0);
    let together = run(1, &places());
    for (place, track) in together.iter().enumerate() {
        for (step, (expected, actual)) in near.iter().zip(track).enumerate() {
            for (body, (expected, actual)) in expected.iter().zip(actual).enumerate() {
                let error = expected.distance(*actual);
                assert!(
                    error < 1.0e-3,
                    "place {place} step {step} body {body}: {error}"
                );
            }
        }
    }
    // Снаряд остановлен тонкой стеной, стопка стоит на полу.
    let last = near.last().unwrap();
    assert!(last[3].x < 20.0, "{}", last[3]);
    assert!((last[0].y - 0.5).abs() < 0.01, "{}", last[0]);
    assert_eq!(
        together,
        run(4, &places()),
        "результат зависит от числа потоков"
    );
}

#[test]
fn near_queries_keep_a_millimetre_at_any_distance() {
    let sphere = Shape::sphere(0.5).unwrap();
    let cube = Shape::cuboid(Vec3::splat(0.5)).unwrap();
    for origin in places() {
        let mut world = PhysicsWorld::default();
        let target = world
            .insert_body(BodyDesc::static_collider(
                cube.clone(),
                at(origin, 60.0, 0.013, 0.0),
            ))
            .unwrap();
        let snapshot = world.query_snapshot().unwrap();
        let filter = QueryFilter::default();
        let ray = ExactRay {
            origin,
            direction: Vec3::X,
            max_distance: 100.0,
        };
        let hit = snapshot.raycast(ray, filter).unwrap().unwrap();
        assert!((hit.distance - 59.5).abs() < 1.0e-3);
        assert!(hit.point.local(origin).abs_diff_eq(Vec3::X * 59.5, 1.0e-3));
        let hit = snapshot
            .shape_cast(
                &sphere,
                at(origin, 0.0, 0.0, 0.0),
                Vec3::X * 100.0,
                0.01,
                filter,
            )
            .unwrap()
            .unwrap();
        assert!((hit.distance - 58.99).abs() < 1.0e-3, "{}", hit.distance);
        // Зазор в 1 см виден, как и заход на 1 см.
        for (x, expected) in [(58.99, vec![]), (59.01, vec![target])] {
            let overlap = snapshot
                .overlap(
                    &cube,
                    at(origin, x, 0.0, 0.0),
                    filter,
                    QueryOverrides::default(),
                )
                .unwrap();
            assert_eq!(overlap, expected);
        }
    }
}

#[test]
fn slow_long_motion_does_not_drift() {
    let velocity = Vec3::new(0.0007, -0.0003, 0.011);
    let steps = 200_000;
    let expected = velocity.as_dvec3() * f64::from(DT) * f64::from(steps);
    for origin in places() {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let mut desc = BodyDesc::dynamic(Shape::sphere(0.1).unwrap(), at(origin, 0., 0., 0.), 1.0);
        desc.angular_damping = 0.0;
        let body = world.insert_body(desc).unwrap();
        for _ in 0..steps {
            // Тело медленнее порога сна.
            let body = world.bodies.get_mut(&body).unwrap();
            body.sleep_time = 0.0;
            body.linear_velocity = velocity;
            world.step_fixed(DT).unwrap();
        }
        let moved = world.bodies[&body].pose.position.relative_to(origin);
        assert!(moved.distance(expected) < 1.0e-4, "{moved} {expected}");
    }
}

#[test]
fn character_crosses_a_sector_border_and_climbs_a_far_step() {
    let controller = CharacterController::new(0.3, 1.8, 0.4, 45.0, 0.2, 0.01, 1.0).unwrap();
    let mut reference: Option<Vec3> = None;
    for origin in places() {
        let mut world = PhysicsWorld::default();
        for (half, pose) in [
            (Vec3::new(50.0, 0.5, 50.0), at(origin, 0.0, -0.5, 0.0)),
            (Vec3::new(1.0, 0.15, 5.0), at(origin, 3.0, 0.15, 0.0)),
        ] {
            let shape = Shape::cuboid(half).unwrap();
            world
                .insert_body(BodyDesc::static_collider(shape, pose))
                .unwrap();
        }
        let snapshot = world.query_snapshot().unwrap();
        let mut pose = at(origin, 0.0, 1.22, 0.0);
        for _ in 0..150 {
            let step = controller
                .move_capsule(&snapshot, BodyHandle(99), pose, Vec3::new(0.02, -0.01, 0.0))
                .unwrap();
            assert!(!step.degraded);
            pose.position += step.translation;
        }
        let moved = pose.position.local(origin);
        assert!((moved.y - 1.51).abs() < 0.01, "{moved}");
        let reference = *reference.get_or_insert(moved);
        assert!(moved.distance(reference) < 1.0e-3, "{moved} {reference}");
    }
}

/// Мир без силы тяжести у границы: тело касается соседа и соединено с третьим.
fn edge_world(sign: f32) -> (StepDriver, ExactPosition, [BodyHandle; 3]) {
    let (sector, offset) = if sign > 0.0 {
        (i32::MAX, 512.0_f32.next_down())
    } else {
        (i32::MIN, -512.0)
    };
    let edge = WorldPosition::from_parts([sector, 0, 0], [offset, 0.0, 0.0]).unwrap();
    let edge = ExactPosition::from(edge);
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let sphere = || Shape::sphere(0.5).unwrap();
    let mut insert = |x: f32, y: f32| {
        let mut desc = BodyDesc::dynamic(sphere(), at(edge, x * sign, y, 0.0), 1.0);
        desc.angular_damping = 0.0;
        world.insert_body(desc).unwrap()
    };
    let bodies = [insert(0.0, 0.0), insert(-0.99, 0.0), insert(0.0, 3.0)];
    let desc = JointDesc::from_poses(
        JointKind::Distance { min: 0.0, max: 5.0 },
        (bodies[2], world.bodies[&bodies[2]].pose),
        Some((bodies[0], world.bodies[&bodies[0]].pose)),
        Vec3::ZERO,
        Vec3::Y,
    );
    world.insert_joint(JointHandle(1), desc).unwrap();
    (StepDriver::new(world, 60, 8).unwrap(), edge, bodies)
}

#[test]
fn a_body_at_the_last_valid_point_stays_and_only_the_leaving_one_is_dropped() {
    for sign in [1.0, -1.0] {
        let (mut driver, edge, [leaving, neighbour, partner]) = edge_world(sign);
        let entered = driver.advance_step(0.0, []).unwrap();
        assert_eq!(entered.events.len(), 1);
        // Неподвижный партнёр на самой границе остаётся в мире.
        driver
            .world_mut()
            .bodies
            .get_mut(&neighbour)
            .unwrap()
            .linear_velocity = Vec3::ZERO;
        let push = PhysicsCommand::SetVelocity {
            body: leaving,
            velocity: Vec3::X * sign,
        };
        let result = driver.advance_step(DT, [push]).unwrap();
        let [(lost, pose)] = result.lost[..] else {
            panic!("{:?}", result.lost);
        };
        assert_eq!((lost, pose.position), (leaving, edge));
        assert!(result.poses.iter().all(|(body, _)| *body != leaving));
        let exits = |events: &[PhysicsEvent]| {
            events
                .iter()
                .filter(|event| matches!(event, PhysicsEvent::CollisionExit { .. }))
                .count()
        };
        assert_eq!(exits(&result.events), 1);
        assert!(
            !result
                .events
                .iter()
                .any(|event| matches!(event, PhysicsEvent::JointBreak { .. }))
        );
        assert_eq!(driver.world().joint_count(), 0);
        // Поздняя команда удалённому телу не ломает шаг, событий больше нет.
        let result = driver.advance_step(DT, [push]).unwrap();
        assert!(result.lost.is_empty() && exits(&result.events) == 0);
        assert!(driver.world().body_pose(neighbour).is_some());
        let still = driver.world().body_exact_pose(partner).unwrap();
        assert!(still.position.to_world().is_some());
    }
}

#[test]
fn dense_distant_areas_stay_within_the_comparison_budget() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    // В каждой области 1200 тел стоят вдоль Z с одинаковым X.
    for place in [-FAR, FAR] {
        let origin = ExactPosition::from_meters(DVec3::new(place, 0.0, 0.0));
        for index in 0..1200 {
            let pose = at(origin, 0.0, 0.0, 2.0 * index as f32);
            world
                .insert_body(BodyDesc::dynamic(Shape::sphere(0.5).unwrap(), pose, 1.0))
                .unwrap();
        }
    }
    world.step_fixed(DT).unwrap();
    assert_eq!(world.broadphase_truncations, 0);
}
