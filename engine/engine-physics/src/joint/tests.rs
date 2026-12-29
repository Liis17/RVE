use std::num::NonZeroUsize;

use super::*;
use crate::{
    BodyChange, BodyDesc, BodyKind, PhysicsCommand, PhysicsEvent, PhysicsWorld, Shape, StepDriver,
    StepResult,
};

const GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

fn at(x: f32, y: f32, z: f32) -> Pose {
    Pose::new(Vec3::new(x, y, z), Quat::IDENTITY).unwrap()
}

fn undamped(shape: Shape, pose: Pose, mass: f32) -> BodyDesc {
    let mut desc = BodyDesc::dynamic(shape, pose, mass);
    desc.angular_damping = 0.0;
    desc
}

fn ball(pose: Pose) -> BodyDesc {
    undamped(Shape::sphere(0.25).unwrap(), pose, 1.0)
}

fn cube(pose: Pose) -> BodyDesc {
    undamped(Shape::cuboid(Vec3::splat(0.5)).unwrap(), pose, 1.0)
}

fn world_joint(world: &PhysicsWorld, kind: JointKind, body: BodyHandle, anchor: Vec3) -> JointDesc {
    let pose = world.body_pose(body).unwrap();
    JointDesc::from_poses(kind, (body, pose), None, anchor, Vec3::Y)
}

fn pair_joint(
    world: &PhysicsWorld,
    kind: JointKind,
    body: BodyHandle,
    connected: BodyHandle,
    anchor: Vec3,
) -> JointDesc {
    JointDesc::from_poses(
        kind,
        (body, world.body_pose(body).unwrap()),
        Some((connected, world.body_pose(connected).unwrap().into())),
        anchor,
        Vec3::Y,
    )
}

fn breaks(events: &[PhysicsEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, PhysicsEvent::JointBreak { .. }))
        .count()
}

fn step(driver: &mut StepDriver, changes: Vec<BodyChange>) -> StepResult {
    let dt = driver.fixed_dt();
    driver.advance_step_with_changes(dt, changes, []).unwrap()
}

#[test]
fn pendulum_keeps_its_length_at_every_rate() {
    for hz in [30, 60, 120] {
        let mut world = PhysicsWorld::new(GRAVITY).unwrap();
        let pivot = Vec3::new(0.0, 5.0, 0.0);
        let bob = world.insert_body(ball(at(2.0, 5.0, 0.0))).unwrap();
        let desc = world_joint(
            &world,
            JointKind::BallSocket,
            bob,
            Vec3::new(-2.0, 0.0, 0.0),
        );
        assert_eq!((desc.world_origin + desc.connected_anchor).to_vec3(), pivot);
        world.insert_joint(JointHandle(1), desc).unwrap();
        let mut lowest = f32::MAX;
        for _ in 0..hz * 10 {
            world.step_fixed(1.0 / hz as f32).unwrap();
            let position = world.body_pose(bob).unwrap().position;
            let length = position.distance(pivot);
            assert!((length - 2.0).abs() <= 0.02, "{hz} Hz: length {length}");
            lowest = lowest.min(position.y);
        }
        assert!(lowest < 3.1, "{hz} Hz: the pendulum must swing, y {lowest}");
    }
}

#[test]
fn hinge_limits_stop_within_a_degree_and_the_axis_stays_aligned() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let door = world.insert_body(cube(at(0.5, 0.0, 0.0))).unwrap();
    let limit = 30.0_f32.to_radians();
    let kind = JointKind::Hinge {
        limits: Some([-limit, limit]),
        motor: None,
    };
    let desc = world_joint(&world, kind, door, Vec3::new(-0.5, 0.0, 0.0));
    world.insert_joint(JointHandle(1), desc).unwrap();
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    let mut largest = 0.0_f32;
    for frame in 0..600 {
        let push = Vec3::new(0.0, 0.0, if frame < 300 { -5.0 } else { 5.0 });
        driver
            .advance_step(
                driver.fixed_dt(),
                [PhysicsCommand::AddForce {
                    body: door,
                    force: push,
                    point: Some(driver.world().body_pose(door).unwrap().position.into()),
                }],
            )
            .unwrap();
        let rotation = driver.world().body_pose(door).unwrap().rotation;
        assert!((rotation * Vec3::Y).dot(Vec3::Y) > 1.0_f32.to_radians().cos());
        let forward = rotation * Vec3::X;
        let angle = (-forward.z).atan2(forward.x).to_degrees();
        assert!(angle.abs() <= 31.0, "frame {frame}: {angle}");
        largest = largest.max(angle.abs());
    }
    assert!(largest > 29.0, "the door must reach its limit: {largest}");
}

#[test]
fn hinge_motor_reaches_its_speed_and_respects_its_torque() {
    let run = |max_torque: f32, frames: usize| {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let wheel = world.insert_body(cube(at(0.0, 0.0, 0.0))).unwrap();
        let kind = JointKind::Hinge {
            limits: None,
            motor: Some(HingeMotor {
                speed: 2.0,
                max_torque,
            }),
        };
        let desc = world_joint(&world, kind, wheel, Vec3::ZERO);
        world.insert_joint(JointHandle(1), desc).unwrap();
        for _ in 0..frames {
            world.step_fixed(1.0 / 60.0).unwrap();
        }
        world.body_angular_velocity(wheel).unwrap()
    };
    let fast = run(100.0, 60);
    assert!((fast.y - 2.0).abs() < 0.02, "{fast}");
    assert!(fast.x.abs() < 1.0e-3 && fast.z.abs() < 1.0e-3);
    // Инерция куба 1/6 кг·м²: 0.1 Н·м за полсекунды даёт 0.3 рад/с.
    let slow = run(0.1, 30);
    assert!((slow.y - 0.3).abs() < 0.015, "{slow}");
    let settled = run(0.1, 600);
    assert!((settled.y - 2.0).abs() < 0.02, "{settled}");
}

#[test]
fn fixed_joint_holds_a_body_under_gravity() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let base = world
        .insert_body(BodyDesc::static_collider(
            Shape::cuboid(Vec3::splat(0.5)).unwrap(),
            at(0.0, 0.0, 0.0),
        ))
        .unwrap();
    let start = Vec3::new(1.5, 0.0, 0.0);
    let arm = world.insert_body(cube(at(1.5, 0.0, 0.0))).unwrap();
    let desc = pair_joint(
        &world,
        JointKind::Fixed,
        arm,
        base,
        Vec3::new(-0.75, 0.0, 0.0),
    );
    world.insert_joint(JointHandle(1), desc).unwrap();
    for _ in 0..600 {
        world.step_fixed(1.0 / 60.0).unwrap();
        let pose = world.body_pose(arm).unwrap();
        assert!(pose.position.distance(start) < 0.02, "{}", pose.position);
        assert!(pose.rotation.angle_between(Quat::IDENTITY) < 1.0_f32.to_radians());
    }
}

#[test]
fn spring_settles_at_its_static_extension_and_stays_finite_when_stiff() {
    let run = |stiffness: f32, damping: f32| {
        let mut world = PhysicsWorld::new(GRAVITY).unwrap();
        let body = world.insert_body(ball(at(0.0, -1.0, 0.0))).unwrap();
        let kind = JointKind::Spring {
            rest_length: 1.0,
            stiffness,
            damping,
        };
        let mut desc = world_joint(&world, kind, body, Vec3::ZERO);
        desc.connected_anchor = Vec3::ZERO;
        desc.world_origin = crate::ExactPosition::ZERO;
        world.insert_joint(JointHandle(1), desc).unwrap();
        for _ in 0..600 {
            world.step_fixed(1.0 / 60.0).unwrap();
        }
        world.body_pose(body).unwrap().position
    };
    let soft = run(100.0, 5.0);
    assert!((soft.y + 1.0981).abs() < 0.005, "{soft}");
    let stiff = run(1.0e7, 0.0);
    assert!(stiff.is_finite() && (stiff.y + 1.0).abs() < 0.05, "{stiff}");
}

#[test]
fn distance_limits_work_as_a_rope_and_a_rod() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let rope = world.insert_body(ball(at(0.0, 0.0, 0.0))).unwrap();
    let rod = world.insert_body(ball(at(5.0, -1.0, 0.0))).unwrap();
    let mut rope_desc = world_joint(
        &world,
        JointKind::Distance { min: 0.0, max: 2.0 },
        rope,
        Vec3::ZERO,
    );
    rope_desc.connected_anchor = Vec3::ZERO;
    rope_desc.world_origin = crate::ExactPosition::ZERO;
    let mut rod_desc = world_joint(
        &world,
        JointKind::Distance { min: 1.0, max: 1.0 },
        rod,
        Vec3::ZERO,
    );
    rod_desc.connected_anchor = Vec3::new(5.0, 0.0, 0.0);
    rod_desc.world_origin = crate::ExactPosition::ZERO;
    world.insert_joint(JointHandle(1), rope_desc).unwrap();
    world.insert_joint(JointHandle(2), rod_desc).unwrap();
    for frame in 0..300 {
        world.step_fixed(1.0 / 60.0).unwrap();
        let y = world.body_pose(rope).unwrap().position.y;
        assert!(y >= -2.02, "{y}");
        if frame == 10 {
            assert_eq!(world.joint_impulses(JointHandle(1)).lower, 0.0);
            assert!(y < -0.05, "a slack rope must not hold the body: {y}");
        }
        let length = world
            .body_pose(rod)
            .unwrap()
            .position
            .distance(rod_desc.connected_anchor);
        assert!((length - 1.0).abs() < 0.01, "{length}");
    }
    assert!((world.body_pose(rope).unwrap().position.y + 2.0).abs() < 0.02);
}

#[test]
fn ccd_impact_breaks_a_link_in_the_same_step_once() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let lead = world.insert_body(ball(at(-1., 0., 0.))).unwrap();
    let tail = world.insert_body(ball(at(-2., 0., 0.))).unwrap();
    let mut joint = pair_joint(&world, JointKind::Fixed, lead, tail, -Vec3::X * 1.5);
    joint.break_force = Some(1.);
    world.insert_joint(JointHandle(1), joint).unwrap();
    world
        .insert_body(BodyDesc::static_collider(
            Shape::cuboid(Vec3::new(0.01, 2., 2.)).unwrap(),
            Pose::IDENTITY,
        ))
        .unwrap();
    let mut driver = StepDriver::new(world, 60, 4).unwrap();
    let commands = [lead, tail].map(|body| PhysicsCommand::SetVelocity {
        body,
        velocity: Vec3::X * 100.,
    });
    let result = driver.advance_step(driver.fixed_dt(), commands).unwrap();
    assert_eq!(breaks(&result.events), 1);
    assert!(driver.world().body_pose(lead).unwrap().position.x < 0.);
    assert_eq!(driver.world().joint_count(), 0);
    assert_eq!(breaks(&step(&mut driver, vec![]).events), 0);
}

#[test]
fn overload_breaks_a_joint_once() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let weak = world.insert_body(ball(at(0.0, 0.0, 0.0))).unwrap();
    let strong = world.insert_body(ball(at(5.0, 0.0, 0.0))).unwrap();
    let mut desc = world_joint(&world, JointKind::BallSocket, weak, Vec3::ZERO);
    desc.break_force = Some(5.0);
    world.insert_joint(JointHandle(1), desc).unwrap();
    let mut desc = world_joint(&world, JointKind::BallSocket, strong, Vec3::ZERO);
    desc.break_force = Some(20.0);
    world.insert_joint(JointHandle(2), desc).unwrap();
    let mut events = Vec::new();
    for _ in 0..60 {
        events.extend(world.step_fixed(1.0 / 60.0).unwrap());
    }
    assert_eq!(breaks(&events), 1);
    let force = events.iter().find_map(|event| match event {
        PhysicsEvent::JointBreak {
            joint: JointHandle(1),
            body,
            connected: None,
            force,
            ..
        } if *body == weak => Some(*force),
        _ => None,
    });
    assert!((force.unwrap() - 9.81).abs() < 0.1, "{force:?}");
    assert!(world.joint(JointHandle(1)).is_none());
    assert!(world.joint(JointHandle(2)).is_some());
    assert!(world.body_pose(weak).unwrap().position.y < -3.0);
    assert!(world.body_pose(strong).unwrap().position.y.abs() < 0.01);
}

#[test]
fn torque_breaks_a_fixed_joint() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let arm = world.insert_body(cube(at(1.0, 0.0, 0.0))).unwrap();
    // Плечо 1 м под весом 9.81 Н держит момент 9.81 Н·м.
    let mut desc = world_joint(&world, JointKind::Fixed, arm, Vec3::new(-1.0, 0.0, 0.0));
    desc.break_torque = Some(5.0);
    world.insert_joint(JointHandle(1), desc).unwrap();
    let events: Vec<_> = (0..30)
        .flat_map(|_| world.step_fixed(1.0 / 60.0).unwrap())
        .collect();
    assert_eq!(breaks(&events), 1);
    assert_eq!(world.joint_count(), 0);
}

#[test]
fn joint_only_island_sleeps_and_wakes_as_a_whole() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let bodies: Vec<_> = (0..3)
        .map(|index| {
            world
                .insert_body(ball(at(index as f32 * 2.0, 0.0, 0.0)))
                .unwrap()
        })
        .collect();
    for index in 1..3 {
        let desc = pair_joint(
            &world,
            JointKind::BallSocket,
            bodies[index],
            bodies[index - 1],
            Vec3::new(-1.0, 0.0, 0.0),
        );
        world.insert_joint(JointHandle(index as u64), desc).unwrap();
    }
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    for _ in 0..180 {
        step(&mut driver, Vec::new());
    }
    let sleeping = |driver: &StepDriver| {
        bodies
            .iter()
            .map(|&body| driver.world().body_is_sleeping(body).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(sleeping(&driver), [true; 3]);
    driver
        .advance_step(
            driver.fixed_dt(),
            [PhysicsCommand::AddImpulse {
                body: bodies[0],
                impulse: Vec3::new(0.0, 2.0, 0.0),
                point: None,
            }],
        )
        .unwrap();
    assert_eq!(sleeping(&driver), [false; 3]);
    for _ in 0..10 {
        step(&mut driver, Vec::new());
    }
    let last = driver.world().body_pose(bodies[2]).unwrap();
    assert!(last != at(4.0, 0.0, 0.0), "the chain must pull its far end");
}

#[test]
fn running_motor_keeps_its_island_awake() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let wheel = world.insert_body(cube(at(0.0, 0.0, 0.0))).unwrap();
    // Момента не хватает, чтобы заметно сдвинуть тело: без правила мотора остров уснул бы.
    let kind = JointKind::Hinge {
        limits: None,
        motor: Some(HingeMotor {
            speed: 1.0,
            max_torque: 1.0e-7,
        }),
    };
    let desc = world_joint(&world, kind, wheel, Vec3::ZERO);
    world.insert_joint(JointHandle(1), desc).unwrap();
    for _ in 0..180 {
        world.step_fixed(1.0 / 60.0).unwrap();
    }
    assert_eq!(world.body_is_sleeping(wheel), Some(false));
}

#[test]
fn unsolvable_rows_leave_poses_finite() {
    let mut world = PhysicsWorld::new(GRAVITY).unwrap();
    let mut locked = cube(at(0.0, 0.0, 0.0));
    locked.lock_rotation = true;
    let first = world.insert_body(locked.clone()).unwrap();
    locked.pose = at(0.0, 3.0, 0.0).into();
    let second = world.insert_body(locked).unwrap();
    let hinge = JointKind::Hinge {
        limits: Some([-0.5, 0.5]),
        motor: Some(HingeMotor {
            speed: 3.0,
            max_torque: 10.0,
        }),
    };
    let desc = pair_joint(&world, hinge, first, second, Vec3::new(0.0, 1.5, 0.0));
    world.insert_joint(JointHandle(1), desc).unwrap();
    // Якоря совпадают, поэтому направление стержня не определено.
    let coincident = pair_joint(
        &world,
        JointKind::Distance { min: 0.5, max: 0.5 },
        second,
        first,
        Vec3::ZERO,
    );
    world.insert_joint(JointHandle(2), coincident).unwrap();
    for _ in 0..120 {
        world.step_fixed(1.0 / 60.0).unwrap();
        for body in [first, second] {
            let pose = world.body_pose(body).unwrap();
            assert!(pose.position.is_finite() && pose.rotation.is_finite());
        }
    }
    assert_eq!(
        world.body_pose(first).unwrap().rotation,
        Quat::IDENTITY,
        "lock_rotation must survive the joint"
    );
}

#[test]
fn connected_pair_collides_only_when_allowed() {
    let run = |collide_connected: bool| {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let first = world.insert_body(ball(at(0.0, 0.0, 0.0))).unwrap();
        let second = world.insert_body(ball(at(0.4, 0.0, 0.0))).unwrap();
        let mut desc = pair_joint(&world, JointKind::BallSocket, first, second, Vec3::ZERO);
        desc.collide_connected = collide_connected;
        world.insert_joint(JointHandle(1), desc).unwrap();
        let events = world.step_fixed(1.0 / 60.0).unwrap();
        let entered = events
            .iter()
            .any(|event| matches!(event, PhysicsEvent::CollisionEnter { .. }));
        (entered, world)
    };
    assert!(run(true).0);
    let (entered, mut world) = run(false);
    assert!(!entered);
    world.remove_joint(JointHandle(1)).unwrap();
    let events = world.step_fixed(1.0 / 60.0).unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PhysicsEvent::CollisionEnter { .. })),
        "removing the joint restores the pair"
    );
}

#[test]
fn insertion_rejects_wrong_participants_and_numbers() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let dynamic = world.insert_body(ball(at(0.0, 0.0, 0.0))).unwrap();
    let wall = |x: f32| BodyDesc::static_collider(Shape::sphere(0.5).unwrap(), at(x, 0.0, 0.0));
    let first = world.insert_body(wall(3.0)).unwrap();
    let second = world.insert_body(wall(6.0)).unwrap();
    let mut character = BodyDesc::new(
        BodyKind::Kinematic,
        at(9.0, 0.0, 0.0),
        crate::ColliderDesc::new(Shape::capsule(0.3, 1.0).unwrap()),
    );
    character.character_controller = true;
    let character = world.insert_body(character).unwrap();
    let invalid = Err(PhysicsWorldError::InvalidJoint);

    let good = pair_joint(&world, JointKind::Fixed, dynamic, first, Vec3::ZERO);
    let statics = pair_joint(&world, JointKind::Fixed, first, second, Vec3::ZERO);
    assert_eq!(world.insert_joint(JointHandle(1), statics), invalid);
    let with_character = pair_joint(&world, JointKind::Fixed, dynamic, character, Vec3::ZERO);
    assert_eq!(world.insert_joint(JointHandle(1), with_character), invalid);
    let itself = JointDesc {
        connected: Some(dynamic),
        ..good
    };
    assert_eq!(world.insert_joint(JointHandle(1), itself), invalid);
    let missing = JointDesc {
        connected: Some(BodyHandle(99)),
        ..good
    };
    assert_eq!(
        world.insert_joint(JointHandle(1), missing),
        Err(PhysicsWorldError::UnknownBody(BodyHandle(99)))
    );
    for kind in [
        JointKind::Distance { min: 2.0, max: 1.0 },
        JointKind::Distance {
            min: 0.0,
            max: f32::INFINITY,
        },
        JointKind::Spring {
            rest_length: 1.0,
            stiffness: -1.0,
            damping: 0.0,
        },
        JointKind::Hinge {
            limits: Some([1.0, -1.0]),
            motor: None,
        },
        JointKind::Hinge {
            limits: None,
            motor: Some(HingeMotor {
                speed: f32::NAN,
                max_torque: 1.0,
            }),
        },
    ] {
        assert_eq!(
            world.insert_joint(JointHandle(1), JointDesc { kind, ..good }),
            invalid
        );
    }
    let weightless = JointDesc {
        break_force: Some(0.0),
        ..good
    };
    assert_eq!(world.insert_joint(JointHandle(1), weightless), invalid);

    world.insert_joint(JointHandle(1), good).unwrap();
    assert_eq!(
        world.insert_joint(JointHandle(1), good),
        Err(PhysicsWorldError::DuplicateJoint(JointHandle(1)))
    );
    assert_eq!(
        world.remove_joint(JointHandle(2)),
        Err(PhysicsWorldError::UnknownJoint(JointHandle(2)))
    );
}

#[test]
fn losing_the_last_dynamic_body_is_rejected_and_removed_bodies_drop_their_joints() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let first = world.insert_body(ball(at(0.0, 0.0, 0.0))).unwrap();
    let second = world.insert_body(ball(at(2.0, 0.0, 0.0))).unwrap();
    let desc = pair_joint(&world, JointKind::Fixed, first, second, Vec3::ZERO);
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    step(
        &mut driver,
        vec![BodyChange::InsertJoint {
            handle: JointHandle(1),
            desc,
        }],
    );
    let make_static = |body| PhysicsCommand::SetBodyProperties {
        body,
        kind: BodyKind::Static,
        mass: 1.0,
        linear_damping: 0.0,
        angular_damping: 0.0,
        ccd: Default::default(),
        gravity_scale: 1.0,
        lock_rotation: false,
    };
    let result = driver.advance_step(0.0, [make_static(first)]).unwrap();
    assert_eq!(result.skipped_commands, 0);
    let result = driver.advance_step(0.0, [make_static(second)]).unwrap();
    assert_eq!(result.skipped_commands, 1);

    step(&mut driver, vec![BodyChange::Remove { handle: first }]);
    assert_eq!(driver.world().joint_count(), 0);
    // Соединение ушло вместе с телом: повторное удаление и правка не считаются ошибкой.
    step(
        &mut driver,
        vec![
            BodyChange::UpdateJoint {
                handle: JointHandle(1),
                desc,
            },
            BodyChange::RemoveJoint {
                handle: JointHandle(1),
            },
        ],
    );
    assert_eq!(driver.world().joint_count(), 0);
}

#[test]
fn joints_are_inserted_after_commands_that_make_a_participant_dynamic() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let body = world
        .insert_body(BodyDesc::static_collider(
            Shape::sphere(0.5).unwrap(),
            at(0.0, 0.0, 0.0),
        ))
        .unwrap();
    let desc = world_joint(&world, JointKind::BallSocket, body, Vec3::ZERO);
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    let insert = |handle| BodyChange::InsertJoint {
        handle: JointHandle(handle),
        desc,
    };
    let rejected = step(&mut driver, vec![insert(1)]);
    assert_eq!(rejected.skipped_commands, 1);
    let accepted = driver
        .advance_step_with_changes(
            0.0,
            [insert(2)],
            [PhysicsCommand::SetBodyProperties {
                body,
                kind: BodyKind::Dynamic,
                mass: 1.0,
                linear_damping: 0.0,
                angular_damping: 0.0,
                ccd: Default::default(),
                gravity_scale: 1.0,
                lock_rotation: false,
            }],
        )
        .unwrap();
    assert_eq!(accepted.skipped_commands, 0);
    assert!(driver.world().joint(JointHandle(2)).is_some());
}

#[test]
fn update_keeps_participants_and_changes_settings() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let wheel = world.insert_body(cube(at(0.0, 0.0, 0.0))).unwrap();
    let other = world.insert_body(cube(at(5.0, 0.0, 0.0))).unwrap();
    let motor = |speed| JointKind::Hinge {
        limits: None,
        motor: Some(HingeMotor {
            speed,
            max_torque: 100.0,
        }),
    };
    let desc = world_joint(&world, motor(1.0), wheel, Vec3::ZERO);
    world.insert_joint(JointHandle(1), desc).unwrap();
    let update = JointDesc {
        kind: motor(-3.0),
        ..desc
    };
    world.update_joint(JointHandle(1), update).unwrap();
    for _ in 0..30 {
        world.step_fixed(1.0 / 60.0).unwrap();
    }
    let velocity = world.body_angular_velocity(wheel).unwrap();
    assert!((velocity.y + 3.0).abs() < 0.03, "{velocity}");
    let moved = JointDesc {
        body: other,
        ..update
    };
    assert_eq!(
        world.update_joint(JointHandle(1), moved),
        Err(PhysicsWorldError::InvalidJoint)
    );
}

#[test]
fn dragged_slow_body_never_crosses_a_thin_wall() {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    world
        .insert_body(BodyDesc::static_collider(
            Shape::cuboid(Vec3::new(0.01, 2.0, 5.0)).unwrap(),
            at(0.0, 0.0, 0.0),
        ))
        .unwrap();
    // Быстрое тело пролетает над стеной, а стержень тянет сквозь неё медленное.
    let fast = world.insert_body(ball(at(-1.0, 2.5, 0.0))).unwrap();
    let slow = world.insert_body(ball(at(-1.0, 0.0, 0.0))).unwrap();
    let rod = JointKind::Distance { min: 2.5, max: 2.5 };
    let mut desc = pair_joint(&world, rod, fast, slow, Vec3::ZERO);
    desc.connected_anchor = Vec3::ZERO;
    desc.world_origin = crate::ExactPosition::ZERO;
    world.insert_joint(JointHandle(1), desc).unwrap();
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    driver
        .advance_step(
            0.0,
            [PhysicsCommand::SetVelocity {
                body: fast,
                velocity: Vec3::new(120.0, 0.0, 0.0),
            }],
        )
        .unwrap();
    for frame in 0..120 {
        step(&mut driver, Vec::new());
        let position = driver.world().body_pose(slow).unwrap().position;
        // Выше края стены тело имеет право перелететь на другую сторону.
        if position.y > 1.7 {
            break;
        }
        assert!(position.x < 0.0, "frame {frame}: {position}");
    }
}

#[test]
fn fast_connected_pair_stops_at_a_thin_wall() {
    for kind in [
        JointKind::Distance { min: 1.0, max: 1.0 },
        JointKind::BallSocket,
        JointKind::Fixed,
    ] {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        world
            .insert_body(BodyDesc::static_collider(
                Shape::cuboid(Vec3::new(0.01, 5.0, 5.0)).unwrap(),
                at(0.0, 0.0, 0.0),
            ))
            .unwrap();
        let fast = world.insert_body(ball(at(-2.0, 0.0, 0.0))).unwrap();
        let slow = world.insert_body(ball(at(-3.0, 0.0, 0.0))).unwrap();
        let mut desc = pair_joint(&world, kind, slow, fast, Vec3::ZERO);
        if let JointKind::Distance { .. } = kind {
            desc.connected_anchor = Vec3::ZERO;
            desc.world_origin = crate::ExactPosition::ZERO;
        }
        world.insert_joint(JointHandle(1), desc).unwrap();
        let mut driver = StepDriver::new(world, 60, 8).unwrap();
        driver
            .advance_step(
                0.0,
                [PhysicsCommand::SetVelocity {
                    body: fast,
                    velocity: Vec3::new(300.0, 0.0, 0.0),
                }],
            )
            .unwrap();
        for frame in 0..120 {
            step(&mut driver, Vec::new());
            for body in [fast, slow] {
                let x = driver.world().body_pose(body).unwrap().position.x;
                assert!(x < 0.0, "{kind:?}, frame {frame}: {x}");
            }
        }
    }
}

#[test]
fn swept_collision_ignores_the_connected_partner() {
    let run = |collide_connected: bool| {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        let post = world
            .insert_body(BodyDesc::static_collider(
                Shape::cuboid(Vec3::new(0.01, 1.0, 1.0)).unwrap(),
                at(0.0, 0.0, 0.0),
            ))
            .unwrap();
        let body = world.insert_body(ball(at(-2.0, 0.0, 0.0))).unwrap();
        let rope = JointKind::Distance {
            min: 0.0,
            max: 100.0,
        };
        let mut desc = pair_joint(&world, rope, body, post, Vec3::ZERO);
        desc.collide_connected = collide_connected;
        world.insert_joint(JointHandle(1), desc).unwrap();
        let mut driver = StepDriver::new(world, 60, 8).unwrap();
        driver
            .advance_step(
                0.0,
                [PhysicsCommand::SetVelocity {
                    body,
                    velocity: Vec3::new(120.0, 0.0, 0.0),
                }],
            )
            .unwrap();
        for _ in 0..5 {
            step(&mut driver, Vec::new());
        }
        driver.world().body_pose(body).unwrap().position.x
    };
    assert!(run(false) > 1.0);
    assert!(run(true) < 0.0);
}

#[test]
fn thread_count_does_not_change_a_single_bit() {
    let run = |threads: usize| {
        let mut world = PhysicsWorld::new(GRAVITY).unwrap();
        world.set_solver_threads(NonZeroUsize::new(threads).unwrap());
        let mut bodies = Vec::new();
        let mut joint = 0;
        for chain in 0..8 {
            let z = chain as f32 * 3.0;
            for link in 0..48 {
                let x = link as f32;
                let body = world.insert_body(ball(at(x, 0.0, z))).unwrap();
                let anchor = Vec3::new(-0.5, 0.0, 0.0);
                let kind = match link % 3 {
                    0 => JointKind::BallSocket,
                    1 => JointKind::Hinge {
                        limits: Some([-0.4, 0.4]),
                        motor: None,
                    },
                    _ => JointKind::Fixed,
                };
                let desc = if link == 0 {
                    world_joint(&world, kind, body, anchor)
                } else {
                    pair_joint(&world, kind, body, *bodies.last().unwrap(), anchor)
                };
                joint += 1;
                world.insert_joint(JointHandle(joint), desc).unwrap();
                bodies.push(body);
            }
        }
        for _ in 0..90 {
            world.step_fixed(1.0 / 60.0).unwrap();
        }
        bodies
            .iter()
            .flat_map(|&body| {
                let pose = world.body_pose(body).unwrap();
                pose.position
                    .to_array()
                    .into_iter()
                    .chain(pose.rotation.to_array())
                    .map(f32::to_bits)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(1), run(4));
}

/// Нагружает соединение тела `desc` силой `force` до покоя.
fn loaded_driver(
    body: BodyDesc,
    joint: impl FnOnce(&PhysicsWorld, BodyHandle) -> JointDesc,
    force: Vec3,
) -> (StepDriver, BodyHandle, JointDesc) {
    let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
    let body = world.insert_body(body).unwrap();
    let desc = joint(&world, body);
    world.insert_joint(JointHandle(1), desc).unwrap();
    let mut driver = StepDriver::new(world, 60, 8).unwrap();
    for _ in 0..240 {
        let dt = driver.fixed_dt();
        let push = PhysicsCommand::AddForce {
            body,
            force,
            point: None,
        };
        driver.advance_step(dt, [push]).unwrap();
    }
    (driver, body, desc)
}

fn release(driver: &mut StepDriver, desc: JointDesc) -> usize {
    let update = BodyChange::UpdateJoint {
        handle: JointHandle(1),
        desc,
    };
    breaks(&step(driver, vec![update]).events)
}

#[test]
fn a_disabled_distance_or_spring_row_neither_pushes_nor_breaks() {
    let distance = |min: f32, max: f32| JointKind::Distance { min, max };
    let spring = |stiffness: f32, damping: f32| JointKind::Spring {
        rest_length: 1.0,
        stiffness,
        damping,
    };
    let pull = Vec3::new(10.0, 0.0, 0.0);
    for (loaded, released, force) in [
        (distance(1.0, 1.0), distance(0.0, 3.0), pull),
        (distance(0.0, 1.0), distance(0.0, 3.0), pull),
        (distance(1.0, 3.0), distance(0.0, 3.0), -pull),
        (spring(200.0, 20.0), spring(0.0, 0.0), pull),
    ] {
        let (mut driver, body, desc) = loaded_driver(
            ball(at(1.0, 0.0, 0.0)),
            |world, body| JointDesc {
                connected_anchor: Vec3::ZERO,
                world_origin: crate::ExactPosition::ZERO,
                ..world_joint(world, loaded, body, Vec3::ZERO)
            },
            force,
        );
        let impulses = driver.world().joint_impulses(JointHandle(1));
        let axial = impulses.drive + impulses.lower - impulses.upper;
        assert!((axial.abs() * 60.0 - 10.0).abs() < 0.2, "{impulses:?}");
        let broken = release(
            &mut driver,
            JointDesc {
                kind: released,
                break_force: Some(1.0),
                ..desc
            },
        );
        assert_eq!(broken, 0, "{loaded:?} -> {released:?}");
        // Прежний импульс толкнул бы тело на 10 / 60 м/с.
        let velocity = driver.world().body_velocity(body).unwrap();
        assert!(velocity.length() < 0.02, "{loaded:?}: {velocity}");
        let impulses = driver.world().joint_impulses(JointHandle(1));
        assert_eq!(impulses, JointImpulses::default(), "{loaded:?}");
    }
}

#[test]
fn a_disabled_hinge_motor_or_limit_leaves_no_torque() {
    let motor = Some(HingeMotor {
        speed: 2.0,
        max_torque: 5.0,
    });
    let limits = Some([-0.2, 0.2]);
    // Мотор давит на верхний предел, поэтому нагружены обе строки.
    let loaded = JointKind::Hinge { limits, motor };
    for (limits, motor, break_torque) in [
        (limits, None, 1.0),
        (None, None, 1.0),
        // Момент самого мотора допустим, но снятый предел к нему не прибавляется.
        (None, motor, 5.5),
    ] {
        let (mut driver, wheel, desc) = loaded_driver(
            cube(at(0.0, 0.0, 0.0)),
            |world, body| world_joint(world, loaded, body, Vec3::ZERO),
            Vec3::ZERO,
        );
        let impulses = driver.world().joint_impulses(JointHandle(1));
        assert!((impulses.drive * 60.0 - 5.0).abs() < 0.05, "{impulses:?}");
        assert!((impulses.upper * 60.0 - 5.0).abs() < 0.05, "{impulses:?}");
        let broken = release(
            &mut driver,
            JointDesc {
                kind: JointKind::Hinge { limits, motor },
                break_torque: Some(break_torque),
                ..desc
            },
        );
        assert_eq!(broken, 0, "{limits:?} {motor:?}");
        let impulses = driver.world().joint_impulses(JointHandle(1));
        if limits.is_some() {
            // У действующего предела после отключения мотора возможна погрешность округления.
            let torque = impulses.upper.abs() / driver.fixed_dt();
            assert!(torque < 1.0e-5, "{impulses:?}");
        } else {
            assert_eq!(impulses.upper, 0.0, "{impulses:?}");
        }
        let spin = driver.world().body_angular_velocity(wheel).unwrap().y;
        if motor.is_some() {
            assert!(spin > 0.1, "{spin}");
        } else {
            assert_eq!(impulses.drive, 0.0);
            assert!(spin.abs() < 0.02, "{spin}");
        }
    }
}
