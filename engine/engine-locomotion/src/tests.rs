use super::*;

use engine_physics::{
    BodyDesc, BodyHandle, CharacterController, CharacterError, PhysicsWorld, Pose, QueryOverrides,
    QuerySnapshot, Shape, character_controller_scaled,
};

fn mika() -> CharacterControllerComponent {
    CharacterControllerComponent {
        radius: 0.43,
        height: 0.84,
        skin: 0.01,
        step_height: 0.24,
        snap_distance: 0.20,
        ..Default::default()
    }
}

const BODY: BodyHandle = BodyHandle(u64::MAX);

fn controller(capsule: CharacterControllerComponent) -> CharacterController {
    character_controller_scaled(capsule, Vec3::ONE).unwrap()
}

fn block(center: Vec3, half: Vec3) -> BodyDesc {
    BodyDesc::static_collider(
        Shape::cuboid(half).unwrap(),
        Pose::new(center, Quat::IDENTITY).unwrap(),
    )
}

fn floor(y: f32) -> BodyDesc {
    block(Vec3::Y * (y - 0.5), Vec3::new(100.0, 0.5, 100.0))
}

struct Rig {
    scene: std::sync::Arc<QuerySnapshot>,
    position: Vec3,
    capsule: CharacterControllerComponent,
    pushes: usize,
    moves: usize,
    airborne: bool,
}

impl Rig {
    fn new(bodies: impl IntoIterator<Item = BodyDesc>) -> Self {
        let mut world = PhysicsWorld::new(Vec3::ZERO).unwrap();
        for body in bodies {
            world.insert_body(body).unwrap();
        }
        Self {
            scene: world.query_snapshot().unwrap(),
            position: Vec3::Y * 0.86,
            capsule: mika(),
            pushes: 0,
            moves: 0,
            airborne: false,
        }
    }
}

impl Motor for Rig {
    type Error = CharacterError;

    fn can_stand(&self, height: f32) -> Result<bool, Self::Error> {
        controller(self.capsule).can_stand(
            &self.scene,
            BODY,
            self.position,
            height,
            QueryOverrides::default(),
        )
    }

    fn move_character(&mut self, plan: MovePlan) -> Result<MotionResult, Self::Error> {
        self.moves += 1;
        self.capsule = plan.capsule;
        self.position.y += plan.center_delta;
        self.airborne = plan.airborne;
        let mover = controller(plan.movement_capsule());
        if plan.airborne {
            assert_eq!((mover.step_height, mover.snap_distance), (0.0, 0.0));
        } else {
            assert_eq!((mover.step_height, mover.snap_distance), (0.24, 0.20));
        }
        let result = mover.move_capsule(
            &self.scene,
            BODY,
            Pose::new(self.position, Quat::IDENTITY)?,
            plan.displacement,
        )?;
        if result
            .hits
            .iter()
            .any(|h| mover.push_impulse(h, 1.0 / 60.0).is_some_and(|p| p.x > 0.0))
        {
            self.pushes += 1;
        }
        self.position += result.translation;
        Ok(MotionResult {
            translation: result.translation,
            grounded: result.grounded,
            hit_ceiling: result.hits.iter().any(|h| h.normal.y > 0.5),
        })
    }
}

fn tick(actor: &mut Locomotion, rig: &mut Rig, intent: Intent, hz: u32) -> Frame {
    actor
        .tick(&LocomotionSettings::default(), intent, 1.0 / hz as f32, rig)
        .unwrap()
}

#[test]
fn suspension_keeps_the_capsule_but_drops_momentum_and_queued_jump() {
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let mut rig = Rig::new([floor(0.0)]);
    let mut intent = Intent {
        direction: Vec3::X,
        crouch: true,
        ..Default::default()
    };
    for _ in 0..30 {
        tick(&mut actor, &mut rig, intent, 60);
    }
    intent.jump = true;
    assert_eq!(
        tick(&mut actor, &mut rig, intent, 60).state,
        MotionState::Windup
    );
    let crouched = actor.capsule();
    let x = rig.position.x;
    actor.suspend(90.0);
    assert_eq!(actor.yaw_deg(), 90.0);
    assert!(!actor.grounded());
    assert_eq!(actor.capsule(), crouched);
    for _ in 0..30 {
        let frame = tick(&mut actor, &mut rig, Intent::default(), 60);
        assert!(frame.events.is_empty());
    }
    assert_eq!(rig.position.x, x);
    assert_eq!(actor.capsule(), mika());
}

#[test]
fn cancelling_windup_rearms_jump_but_does_not_change_a_flight() {
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let mut rig = Rig::new([floor(0.0)]);
    let jump = Intent {
        jump: true,
        direction: Vec3::X,
        ..Default::default()
    };
    assert_eq!(
        tick(&mut actor, &mut rig, jump, 60).state,
        MotionState::Windup
    );
    actor.cancel_windup();
    assert_eq!(
        tick(&mut actor, &mut rig, jump, 60).state,
        MotionState::Windup
    );
    let mut events = Vec::new();
    for _ in 0..90 {
        let frame = tick(&mut actor, &mut rig, Intent::default(), 60);
        events.extend(frame.events.into_iter().map(|e| e.kind));
        if !frame.grounded {
            let before = actor;
            actor.cancel_windup();
            assert_eq!(actor, before);
        }
    }
    assert_eq!(events, [EventKind::Jump, EventKind::LightLanding]);
}

#[test]
fn one_jump_survives_substeps_and_lands_audibly_at_all_frame_rates() {
    for hz in [30, 60, 144] {
        let mut actor = Locomotion::new(mika(), 0.0, true);
        let mut rig = Rig::new([floor(0.0)]);
        let mut peak = rig.position.y;
        let mut events = vec![];
        for i in 0..hz * 2 {
            let frame = tick(
                &mut actor,
                &mut rig,
                Intent {
                    jump: true,
                    ..Default::default()
                },
                hz,
            );
            if (i + 1) as f32 / (hz as f32) < 0.105 {
                assert_eq!(frame.state, MotionState::Windup);
                assert!(frame.grounded);
            }
            peak = peak.max(rig.position.y);
            for event in frame.events {
                assert!(event.noise > 0.0);
                if event.kind == EventKind::Jump {
                    let elapsed = (i + 1) as f32 / hz as f32;
                    assert!((0.105..=0.105 + 1.0 / hz as f32).contains(&elapsed));
                }
                events.push(event.kind);
            }
        }
        assert_eq!(events, [EventKind::Jump, EventKind::LightLanding]);
        assert!((peak - 1.617).abs() < 0.01, "{hz} Hz: {peak}");
        assert!(actor.grounded());
        assert_eq!(rig.moves, hz as usize * 2);
    }
}

#[test]
fn lost_ground_during_windup_preserves_step_and_snap_after_heavy_landing() {
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let mut rig = Rig::new([floor(0.0)]);
    let jump = tick(
        &mut actor,
        &mut rig,
        Intent {
            jump: true,
            ..Default::default()
        },
        60,
    );
    assert_eq!(jump.state, MotionState::Windup);
    rig.scene = Rig::new([floor(-2.0)]).scene;
    let mut events = vec![];
    for i in 0..120 {
        let frame = tick(&mut actor, &mut rig, Intent::default(), 60);
        if i == 2 {
            assert!(!frame.grounded && rig.airborne);
        }
        events.extend(frame.events);
    }
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, EventKind::Jump);
    assert_eq!(events[1].kind, EventKind::HeavyLanding);
    assert!(events[1].noise > events[0].noise);
    assert!(actor.grounded() && !rig.airborne);
    assert_eq!(actor.capsule(), mika());
    assert!((rig.position.y + 1.14).abs() < 0.002);
}

#[test]
fn initial_support_does_not_emit_a_landing_at_ten_fps() {
    let mut actor = Locomotion::new(mika(), 0.0, false);
    let mut rig = Rig::new([floor(0.0)]);
    let frame = tick(&mut actor, &mut rig, Intent::default(), 10);
    assert!(frame.grounded);
    assert!(frame.events.is_empty(), "{:?}", frame.events);
    assert_eq!(frame.state, MotionState::Grounded);

    // Реальное падение с небольшой высоты тоже может завершиться за первый кадр.
    let mut actor = Locomotion::new(mika(), 0.0, false);
    let mut rig = Rig::new([floor(-0.05)]);
    let frame = tick(&mut actor, &mut rig, Intent::default(), 10);
    assert!(frame.grounded);
    assert_eq!(frame.events.len(), 1);
    assert_eq!(frame.events[0].kind, EventKind::LightLanding);
    assert!(frame.events[0].noise > 0.0);
}

#[test]
fn fall_from_spawn_and_blocked_ascent() {
    let mut actor = Locomotion::new(mika(), 0.0, false);
    let mut rig = Rig::new([floor(-6.0)]);
    let mut events = Vec::new();
    for _ in 0..120 {
        let frame = tick(&mut actor, &mut rig, Intent::default(), 60);
        assert!(frame.velocity.y >= -9.001);
        events.extend(frame.events);
    }
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventKind::HeavyLanding);
    rig.scene = Rig::new([
        floor(-6.0),
        block(Vec3::Y * (-3.95), Vec3::new(2.0, 0.05, 2.0)),
    ])
    .scene;
    let mut falling = false;
    for i in 0..60 {
        let frame = tick(
            &mut actor,
            &mut rig,
            Intent {
                jump: i == 0,
                ..Default::default()
            },
            60,
        );
        falling |= frame.state == MotionState::Falling;
        assert!(rig.position.y < -4.84);
    }
    assert!(falling && actor.grounded());
}

#[test]
fn crouch_keeps_feet_planted_and_cannot_expand_under_a_low_beam() {
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let mut rig = Rig::new([floor(0.0)]);
    for _ in 0..30 {
        tick(
            &mut actor,
            &mut rig,
            Intent {
                crouch: true,
                ..Default::default()
            },
            60,
        );
        assert!((rig.position.y - rig.capsule.height * 0.5 - 0.44).abs() < 0.001);
    }
    assert!((rig.position.y - 0.69).abs() < 0.001);
    rig.scene = Rig::new([floor(0.0), block(Vec3::Y * 1.54, Vec3::new(1.0, 0.05, 1.0))]).scene;
    for _ in 0..30 {
        let frame = tick(&mut actor, &mut rig, Intent::default(), 60);
        assert_eq!(frame.crouch, 1.0);
        assert!(frame.events.is_empty());
    }
    rig.scene = Rig::new([floor(0.0)]).scene;
    for _ in 0..30 {
        tick(&mut actor, &mut rig, Intent::default(), 60);
    }
    assert!((rig.position.y - 0.86).abs() < 0.001);
    assert_eq!(actor.capsule(), mika());
}

#[test]
fn eight_directions_use_real_displacement_in_model_space_without_double_compensation() {
    let settings = LocomotionSettings::default();
    for (i, expected) in [
        Direction::Forward,
        Direction::ForwardRight,
        Direction::Right,
        Direction::BackRight,
        Direction::Back,
        Direction::BackLeft,
        Direction::Left,
        Direction::ForwardLeft,
    ]
    .into_iter()
    .enumerate()
    {
        let mut actor = Locomotion::new(mika(), 90.0, true);
        let mut rig = Rig::new([floor(0.0)]);
        let yaw = Quat::from_rotation_y(90f32.to_radians());
        let local = Quat::from_rotation_y(-(i as f32) * std::f32::consts::FRAC_PI_4) * Vec3::NEG_Z;
        let intent = Intent {
            direction: yaw * local * 2.0,
            yaw_deg: 90.0,
            ..Default::default()
        };
        for _ in 0..20 {
            tick(&mut actor, &mut rig, intent, 60);
        }
        let frame = tick(&mut actor, &mut rig, intent, 60);
        assert_eq!(frame.direction, Some(expected));
        let goal = frame.model_velocity(180.0);
        assert!(
            (goal + local * settings.walk_speed).length() < 0.001,
            "{goal:?}"
        );
        if i == 1 {
            assert!(goal.x < -1.5 && goal.z > 1.5);
        }
    }
}

#[test]
fn walking_running_and_crouching_have_distance_driven_cadence() {
    for hz in [30, 60, 144] {
        for (run, crouch, range) in [
            (false, false, 125..=140),
            (true, false, 165..=185),
            (false, true, 80..=100),
        ] {
            let mut actor = Locomotion::new(mika(), 0.0, true);
            let mut rig = Rig::new([floor(0.0)]);
            let mut steps = Vec::new();
            let intent = Intent {
                direction: Vec3::NEG_Z,
                run,
                crouch,
                ..Default::default()
            };
            for _ in 0..hz * 12 {
                steps.extend(tick(&mut actor, &mut rig, intent, hz).events);
            }
            assert!(
                range.contains(&(steps.len() * 5)),
                "{hz} {run} {crouch}: {} steps",
                steps.len()
            );
            assert!(steps.windows(2).all(|pair| pair[0].kind != pair[1].kind));
        }
    }
}

#[test]
fn dynamic_obstacle_stops_phase_and_reports_push_contacts() {
    let obstacle = BodyDesc::dynamic(
        Shape::cuboid(Vec3::new(0.1, 1.0, 2.0)).unwrap(),
        Pose::new(Vec3::new(1.0, 1.0, 0.0), Quat::IDENTITY).unwrap(),
        2.0,
    );
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let mut rig = Rig::new([floor(0.0), obstacle]);
    for i in 0..90 {
        let frame = tick(
            &mut actor,
            &mut rig,
            Intent {
                direction: Vec3::X,
                ..Default::default()
            },
            60,
        );
        assert!(frame.events.is_empty());
        if i > 30 {
            assert_eq!(frame.rate, 0.0);
            assert_eq!(frame.direction, None);
        }
    }
    assert!(rig.pushes > 0);
    assert!(rig.position.x < 0.5);
}

#[test]
fn real_step_and_walkable_incline_use_capsule_support() {
    let mut incline = floor(0.0);
    incline.pose.rotation = Quat::from_rotation_z(0.18);
    let step = block(Vec3::new(2.5, 0.09, 0.0), Vec3::new(2.0, 0.09, 2.0));
    for bodies in [vec![incline], vec![floor(0.0), step]] {
        let mut actor = Locomotion::new(mika(), 0.0, true);
        let mut rig = Rig::new(bodies);
        for _ in 0..60 {
            tick(
                &mut actor,
                &mut rig,
                Intent {
                    direction: Vec3::X,
                    ..Default::default()
                },
                60,
            );
        }
        assert!(actor.grounded());
        assert!(
            rig.position.x > 1.8 && rig.position.y > 1.0,
            "{:?}",
            rig.position
        );
    }
}

#[test]
fn analog_input_accelerates_brakes_and_turns_through_zero() {
    let mut actor = Locomotion::new(mika(), 355.0, true);
    let mut rig = Rig::new([floor(0.0)]);
    let intent = Intent {
        direction: Vec3::X * 0.5,
        yaw_deg: 20.0,
        ..Default::default()
    };
    let first = tick(&mut actor, &mut rig, intent, 60);
    assert!((0.0..10.0).contains(&first.yaw_deg));
    assert!(first.velocity.x > 0.0 && first.velocity.x < 1.0);
    for _ in 0..10 {
        tick(&mut actor, &mut rig, intent, 60);
    }
    let steady = tick(&mut actor, &mut rig, intent, 60);
    assert!((steady.velocity.x - LocomotionSettings::default().walk_speed * 0.5).abs() < 0.001);
    assert!((steady.yaw_deg - 20.0).abs() < 1.0e-4);
    let braking = tick(&mut actor, &mut rig, Intent::default(), 60);
    assert!(braking.velocity.x > 0.0 && braking.velocity.x < steady.velocity.x);
    for _ in 0..4 {
        tick(&mut actor, &mut rig, Intent::default(), 60);
    }
    let stopped = tick(&mut actor, &mut rig, Intent::default(), 60);
    assert!(stopped.direction.is_none() && stopped.events.is_empty());
}

#[test]
fn failed_move_does_not_consume_the_jump_or_change_posture() {
    struct Rejected;
    impl Motor for Rejected {
        type Error = ();
        fn can_stand(&self, _: f32) -> Result<bool, ()> {
            Ok(true)
        }
        fn move_character(&mut self, _: MovePlan) -> Result<MotionResult, ()> {
            Err(())
        }
    }
    let mut actor = Locomotion::new(mika(), 0.0, true);
    let before = actor;
    let intent = Intent {
        jump: true,
        crouch: true,
        direction: Vec3::X,
        ..Default::default()
    };
    assert!(
        actor
            .tick(
                &LocomotionSettings::default(),
                intent,
                1.0 / 60.0,
                &mut Rejected
            )
            .is_err()
    );
    assert_eq!(actor, before);
    let mut rig = Rig::new([floor(0.0)]);
    assert_eq!(
        tick(&mut actor, &mut rig, intent, 60).state,
        MotionState::Windup
    );
}

#[test]
fn directional_clips_drive_speed_and_cadence_in_body_axes() {
    let settings = LocomotionSettings {
        walk_speed: 1.34,
        walk_step_length: 0.67,
        diagonal: Some(DirectionalGait {
            walk: [1.33, 0.532],
            run: [2.82, 0.846],
            crouch: [0.8, 0.454],
        }),
        sideways: Some(DirectionalGait {
            walk: [1.02, 0.34],
            run: [2.04, 0.544],
            crouch: [0.65, 0.325],
        }),
        ..Default::default()
    };
    for hz in [30, 60, 120, 144] {
        for (angle, speed, length, run, crouch) in [
            (0.0f32, 1.34, 0.67, false, false),
            (45.0, 1.33, 0.532, false, false),
            (-67.5, 1.175, 0.436, false, false),
            (90.0, 1.02, 0.34, false, false),
            (-90.0, 2.04, 0.544, true, false),
            (135.0, 0.8, 0.454, false, true),
        ] {
            let mut actor = Locomotion::new(mika(), 35.0, true);
            let mut rig = Rig::new([floor(0.0)]);
            let intent = Intent {
                direction: Quat::from_rotation_y((angle + 35.0).to_radians()) * Vec3::NEG_Z,
                yaw_deg: 35.0,
                run,
                crouch,
                ..Default::default()
            };
            for step in 0..hz {
                let f = actor
                    .tick(&settings, intent, 1.0 / hz as f32, &mut rig)
                    .unwrap();
                if step > hz / 2 {
                    assert!((f.run_weight - if run { 1.0 } else { 0.0 }).abs() < 0.003);
                    assert!(
                        (f.velocity.with_y(0.0).length() - speed).abs() < 0.002,
                        "{hz} {angle} {f:?}"
                    );
                    assert!(
                        (f.rate - speed / (2.0 * length)).abs() < 0.003,
                        "{hz} {angle} {f:?}"
                    );
                }
            }
        }
    }
}
