use super::*;
use PerceptionEvent::*;
use engine_physics::PhysicsSceneDesc;
use engine_scene::{SceneDocument, WorldPosition};
use glam::Quat;

fn fixture(extra: &str) -> (World, PhysicsScriptState, ObjectHandle, ObjectHandle) {
    let (world, sensor, target) = scene(extra);
    let physics = snapshot(&world);
    (world, physics, sensor, target)
}

fn scene(extra: &str) -> (World, ObjectHandle, ObjectHandle) {
    let doc = SceneDocument::parse(
        "senses",
        &format!(
            r#"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="sensor"
[objects.vision]
[objects.hearing]
[objects.collider]
[[objects]]
id="target"
[objects.transform]
position=[0.0,0.0,-8.0]
[objects.collider]
{extra}"#
        ),
    )
    .unwrap();
    let world = World::from_document(&doc).unwrap();
    let sensor = world.handle("sensor").unwrap();
    let target = world.handle("target").unwrap();
    (world, sensor, target)
}

fn snapshot(world: &World) -> PhysicsScriptState {
    let (driver, bindings) = PhysicsSceneDesc::from_world(world, &[], Vec3::ZERO, 60, 8)
        .unwrap()
        .build()
        .unwrap();
    let mut physics = PhysicsScriptState::default();
    physics.set_snapshot(driver.world().query_snapshot().unwrap(), &bindings);
    physics
}

const LAMP: &str = r#"
[[objects]]
id="lamp"
[objects.transform]
position=[0.0,2.0,-8.0]
[objects.point_light]
intensity=2.0
[objects.collider]
"#;
const WALL: &str = r#"
[[objects]]
id="wall"
[objects.transform]
position=[0.0,0.0,-4.0]
[objects.collider]
half_extents=[1.0,2.0,0.1]
"#;
fn stationary(_: ObjectHandle) -> (Vec3, f32) {
    (Vec3::ZERO, 0.)
}

#[test]
fn far_away_vision_light_and_hearing_preserve_meter_offsets_and_occlusion() {
    let (mut world, observer, target) = scene(&format!("{LAMP}{WALL}"));
    let wall = world.handle("wall").unwrap();
    let origin = DVec3::splat(1_000_000_010.0);
    let point = origin - DVec3::Z * 8.0;
    for (object, position) in [
        (observer, origin),
        (target, point),
        (wall, origin - DVec3::Z * 4.0),
        (world.handle("lamp").unwrap(), point + DVec3::Y * 5.0),
    ] {
        let position = WorldPosition::from_meters(position.to_array()).unwrap();
        world
            .set_exact_root_pose(object, position, Quat::IDENTITY)
            .unwrap();
    }
    let mut physics = snapshot(&world);
    let noise = Noise {
        position: point,
        ..sound(target, 12.0)
    };
    let mut senses = Perception::default();
    assert!(senses.watch(observer, target));
    assert!(senses.emit(noise));
    senses.tick(&world, &physics, 0.1, stationary);
    assert!(senses.take_events().is_empty());

    let body = physics.binding(wall).unwrap().body;
    physics.commit([], [], [(body, false)], []);
    assert!(senses.emit(noise));
    senses.tick(&world, &physics, 0.1, stationary);
    let sample = senses.observation(observer, target).unwrap();
    assert_eq!(sample.distance, 8.0);
    assert_eq!(sample.light, 0.5);
    assert_eq!(
        senses.take_events(),
        [
            Appeared { observer, target },
            Heard {
                listener: observer,
                noise,
                strength: 1.5
            }
        ]
    );
}

#[test]
fn moving_dynamic_target_uses_measured_body_velocity_without_locomotion() {
    let (world, mut physics, observer, target) = fixture("[objects.rigid_body]");
    let mut senses = Perception::default();
    senses.watch(observer, target);
    senses.tick(&world, &physics, 0.1, stationary);
    assert!(!senses.observation(observer, target).unwrap().visible);
    let (mut driver, bindings) = PhysicsSceneDesc::from_world(&world, &[], Vec3::ZERO, 60, 8)
        .unwrap()
        .build()
        .unwrap();
    let body = bindings.iter().find(|b| b.object == target).unwrap().body;
    driver
        .advance_step(
            0.02,
            [engine_physics::PhysicsCommand::SetVelocity {
                body,
                velocity: Vec3::X,
            }],
        )
        .unwrap();
    physics.set_snapshot(driver.world().query_snapshot().unwrap(), &bindings);
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
}

#[test]
fn only_requested_pairs_emit_edges_and_cache_samples_until_due() {
    let (mut world, physics, observer, target) = fixture(LAMP);
    let mut senses = Perception::default();
    senses.tick(&world, &physics, 0.1, stationary);
    assert!(senses.take_events().is_empty());
    assert!(senses.watch(observer, target));
    senses.tick(&world, &physics, 0.01, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
    let visible = senses.observation(observer, target).unwrap();
    assert_eq!(visible.light, 1.);
    assert!(visible.visible);
    world
        .set_light_enabled(world.handle("lamp").unwrap(), false)
        .unwrap();
    assert!(senses.watch(observer, target));
    senses.tick(&world, &physics, 0.04, stationary);
    assert_eq!(senses.observation(observer, target), Some(visible));
    senses.tick(&world, &physics, 0.07, stationary);
    assert_eq!(senses.take_events(), [Lost { observer, target }]);
    senses.tick(&world, &physics, 0.2, stationary);
    assert!(senses.take_events().is_empty());
    senses.tick(&world, &physics, 0.1, |_| (Vec3::X, 0.));
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
    senses.tick(&world, &physics, 0.1, |_| (Vec3::X, 1.));
    assert_eq!(senses.take_events(), [Lost { observer, target }]);
    senses.unwatch(observer, target);
    assert!(senses.observation(observer, target).is_none());
}

#[test]
fn real_shadow_between_lamp_and_target_and_wall_between_endpoints() {
    let roof = r#"
[[objects]]
id="roof"
[objects.transform]
position=[0.0,1.0,-8.0]
[objects.collider]
half_extents=[1.0,0.1,1.0]
"#;
    let (world, mut physics, observer, target) = fixture(&format!("{LAMP}{roof}{WALL}"));
    let mut senses = Perception::default();
    senses.watch(observer, target);
    senses.tick(&world, &physics, 0.1, |_| (Vec3::X, 0.));
    assert!(!senses.observation(observer, target).unwrap().visible);
    let body = |name| physics.binding(world.handle(name).unwrap()).unwrap().body;
    let wall = body("wall");
    let roof = body("roof");
    physics.commit([], [], [(wall, false)], []);
    senses.tick(&world, &physics, 0.1, stationary);
    let dark = senses.observation(observer, target).unwrap();
    assert!(!dark.visible);
    assert_eq!(dark.light, 0.);
    physics.commit([], [], [(roof, false)], []);
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
}

#[test]
fn field_of_view_range_and_lifecycle_use_world_space() {
    let (mut world, physics, observer, target) = fixture("");
    let mut senses = Perception::default();
    senses.watch(observer, target);
    for (p, visible) in [
        (Vec3::Z, false),
        (Vec3::X, false),
        (Vec3::NEG_Z * 16., false),
        (Vec3::NEG_Z, true),
    ] {
        world.set_root_pose(target, p, Quat::IDENTITY).unwrap();
        senses.tick(&world, &physics, 0.11, |_| (Vec3::X, 0.));
        assert_eq!(
            senses.observation(observer, target).unwrap().visible,
            visible
        );
    }
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
    world.set_active(target, false).unwrap();
    senses.tick(&world, &physics, 0.01, stationary);
    assert_eq!(senses.take_events(), [Lost { observer, target }]);
    world.set_active(target, true).unwrap();
    senses.tick(&world, &physics, 0.01, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
    world.despawn_many(&[target]).unwrap();
    senses.tick(&world, &physics, 0.01, stationary);
    assert_eq!(senses.take_events(), [Lost { observer, target }]);
    assert!(senses.observation(observer, target).is_none());
}

fn sound(source: ObjectHandle, radius: f32) -> Noise {
    Noise {
        source: Some(source),
        position: DVec3::NEG_Z * 8.,
        radius,
        kind: NoiseKind::Custom,
    }
}

#[test]
fn brief_noises_between_ticks_are_heard_once_by_each_listener() {
    let (world, physics, fast, target) = fixture(
        r#"
[[objects]]
id="slow"
[objects.transform]
position=[1.0,0.0,0.0]
[objects.hearing]
interval=0.5
"#,
    );
    let slow = world.handle("slow").unwrap();
    let mut senses = Perception::default();
    let tick = |s: &mut Perception, dt| {
        s.tick(&world, &physics, dt, stationary);
        s.take_events()
            .into_iter()
            .map(|event| match event {
                Heard {
                    listener, noise, ..
                } => (listener, noise.kind),
                _ => panic!("unexpected visibility event"),
            })
            .collect::<Vec<_>>()
    };
    assert!(senses.emit(sound(target, 12.)));
    assert_eq!(
        tick(&mut senses, 0.01),
        [(fast, NoiseKind::Custom), (slow, NoiseKind::Custom)]
    );
    for kind in [EventKind::LeftStep, EventKind::HeavyLanding] {
        let noise = Noise::locomotion(
            target,
            DVec3::NEG_Z * 8.,
            LocomotionEvent { kind, noise: 12. },
        );
        assert!(senses.emit(noise));
        assert!(tick(&mut senses, 0.01).is_empty());
    }
    assert_eq!(
        tick(&mut senses, 0.1),
        [(fast, NoiseKind::Footstep), (fast, NoiseKind::Landing)]
    );
    assert!(senses.emit(sound(target, 10.)));
    assert_eq!(tick(&mut senses, 0.1), [(fast, NoiseKind::Custom)]);
    assert_eq!(
        tick(&mut senses, 0.3),
        [
            (slow, NoiseKind::Footstep),
            (slow, NoiseKind::Landing),
            (slow, NoiseKind::Custom)
        ]
    );
    assert!(tick(&mut senses, 1.).is_empty());
    assert!(senses.noises.is_empty());
}

#[test]
fn hearing_excludes_own_body_and_source_and_attenuates_behind_wall() {
    let (world, physics, listener, target) = fixture(WALL);
    let mut senses = Perception::default();
    for noise in [
        sound(target, 12.),
        sound(listener, 40.),
        sound(target, 24.),
        Noise {
            position: DVec3::Z * 25.,
            ..sound(target, 80.)
        },
    ] {
        assert!(senses.emit(noise));
    }
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(
        senses.take_events(),
        [Heard {
            listener,
            noise: sound(target, 24.),
            strength: 3. * 0.35
        }]
    );
    assert!(!senses.emit(sound(target, f32::NAN)));
    for _ in 0..MAX_NOISES {
        assert!(senses.emit(sound(target, 24.)));
    }
    assert!(!senses.emit(sound(target, 24.)));
    senses.tick(&world, &physics, 0.11, stationary);
    assert_eq!(senses.take_events().len(), MAX_NOISES);
}

#[test]
fn full_event_buffer_defers_instead_of_losing_or_repeating_sound() {
    let (world, physics, listener, source) = fixture("");
    let mut senses = Perception::default();
    senses.events.resize(
        MAX_EVENTS - 1,
        Lost {
            observer: listener,
            target: source,
        },
    );
    for radius in [12.0, 16.0] {
        assert!(senses.emit(sound(source, radius)));
    }
    senses.tick(&world, &physics, 0.1, stationary);
    assert!(matches!(
        senses.take_events().last(),
        Some(Heard { strength: 1.5, .. })
    ));
    senses.tick(&world, &physics, 0.1, stationary);
    assert!(matches!(
        senses.take_events().as_slice(),
        [Heard { strength: 2.0, .. }]
    ));
    assert!(senses.noises.is_empty());
}

#[test]
fn reactivated_ears_skip_old_sounds_and_removed_sources_leave_only_position() {
    let (mut world, physics, listener, source) = fixture(
        r#"
[[objects]]
id="other"
[objects.hearing]
threshold=2.0
"#,
    );
    let other = world.handle("other").unwrap();
    let mut senses = Perception::default();
    senses.emit(sound(source, 12.0));
    senses.tick(&world, &physics, 0.01, stationary);
    assert!(
        matches!(senses.take_events().as_slice(), [Heard { listener:h, .. }] if *h == listener)
    );
    world.set_active(other, false).unwrap();
    senses.emit(sound(source, 24.0));
    senses.tick(&world, &physics, 0.01, stationary);
    world.set_active(other, true).unwrap();
    world.despawn_many(&[source]).unwrap();
    senses.tick(&world, &physics, 0.11, stationary);
    let events = senses.take_events();
    assert_eq!(
        events,
        [Heard {
            listener,
            noise: Noise {
                source: None,
                ..sound(source, 24.0)
            },
            strength: 3.0,
        }]
    );
    world.despawn_many(&[listener, other]).unwrap();
    senses.tick(&world, &physics, 0.01, stationary);
    assert!(senses.listeners.is_empty());
}

#[test]
fn spot_cone_and_directional_light_use_scene_orientation_and_ignore_triggers() {
    let lights = r#"
trigger=true
[[objects]]
id="spot"
[objects.transform]
position=[0.0,0.0,-2.0]
[objects.spot_light]
range=12.0
intensity=4.0
[[objects]]
id="sun"
[objects.transform]
rotation=[-90.0,0.0,0.0]
[objects.directional_light]
ambient=[0.0,0.0,0.0]
"#;
    let (mut world, physics, observer, target) = fixture(&format!("{WALL}{lights}"));
    let sun = world.handle("sun").unwrap();
    let spot = world.handle("spot").unwrap();
    let mut senses = Perception::default();
    senses.watch(observer, target);
    world.set_light_enabled(sun, false).unwrap();
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
    world
        .set_root_pose(
            spot,
            Vec3::NEG_Z * 2.,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        )
        .unwrap();
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(senses.take_events(), [Lost { observer, target }]);
    world.set_light_enabled(sun, true).unwrap();
    senses.tick(&world, &physics, 0.1, stationary);
    assert_eq!(senses.take_events(), [Appeared { observer, target }]);
}
