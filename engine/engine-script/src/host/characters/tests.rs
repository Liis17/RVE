use super::*;
use crate::npc::{NpcResult, NpcStatus};
use crate::perception::NoiseKind;
use crate::{Key, MouseButton};
use engine_locomotion::EventKind;
use engine_physics::PhysicsSceneDesc;
use engine_scene::SceneDocument;

const PLAYER: &str = r#"
[[objects]]
id="player"
[objects.transform]
position=[0.0,0.86,0.0]
[objects.character_controller]
radius=0.44
height=0.84
skin=0.001
[objects.player_controller]
camera="eyes"
[[objects]]
id="eyes"
parent="player"
[objects.camera]
active=true
[[objects]]
id="other"
[objects.camera]
"#;

fn locked_player() -> String {
    PLAYER.replace(
        "active=true",
        "active=true\ncursor={hide_on_start=true,lock_on_start=true}",
    )
}

fn scene(text: &str) -> World {
    let doc = SceneDocument::parse(
        "characters.rvescene",
        &format!(
            r#"{text}
[[objects]]
id="floor"
[objects.transform]
position=[0.0,-0.5,0.0]
[objects.collider]
half_extents=[30.0,0.5,30.0]
"#
        ),
    )
    .unwrap();
    World::from_document(&doc).unwrap()
}

fn attach(host: &mut ScriptHost, world: &World) {
    let (driver, bindings) = PhysicsSceneDesc::from_world(world, &[], -9.81 * Vec3::Y, 60, 8)
        .unwrap()
        .build()
        .unwrap();
    host.set_physics_snapshot(driver.world().query_snapshot().unwrap(), &bindings);
}

fn setup(extra: &str) -> (ScriptHost, World, ObjectHandle) {
    let world = scene(&format!("{PLAYER}{extra}"));
    let h = world.handle("player").unwrap();
    let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
    attach(&mut host, &world);
    (host, world, h)
}

fn step(host: &mut ScriptHost, world: &mut World, dt: f32) {
    host.update(
        world,
        dt,
        ScriptTime {
            elapsed: host.frame_time.elapsed + dt as f64,
            frame: host.frame_time.frame + 1,
        },
    );
}

fn input(keys: &[Key]) -> ScriptInput {
    let mut input = ScriptInput::default();
    for &key in keys {
        input.set_key(key, true);
    }
    input
}

#[test]
fn initial_pitch_is_applied_once_and_survives_view_changes() {
    for (initial, expected) in [("", 7.0), ("initial_pitch_deg=-13.5", -13.5)] {
        let mut world = scene(&PLAYER.replace(
            "[objects.player_controller]",
            &format!("[objects.player_controller]\n{initial}"),
        ));
        let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
        attach(&mut host, &world);
        let pitch = |w: &World| w.local_transform(w.active_camera()).unwrap().rotation_deg.x;
        step(&mut host, &mut world, 0.02);
        assert!((pitch(&world) - expected).abs() < 0.001);
        let mut look = input(&[Key::V]);
        look.set_mouse_button(MouseButton::Left, true);
        look.add_mouse_delta(0.0, 100.0);
        host.set_input(look);
        step(&mut host, &mut world, 0.02);
        let moved = pitch(&world);
        assert!(moved < expected - 1.0);
        host.set_input(ScriptInput::default());
        step(&mut host, &mut world, 0.02);
        assert!((pitch(&world) - moved).abs() < 0.001);
    }
}

#[test]
fn cinematic_rotation_turns_the_idle_body_without_turning_the_player_camera() {
    let (mut host, mut world, h) = setup("");
    let eyes = world.active_camera();
    step(&mut host, &mut world, 0.02);
    world
        .set_active_camera(world.handle("other").unwrap())
        .unwrap();
    for _ in 0..12 {
        let mut transform = *world.local_transform(h).unwrap();
        transform.rotation_deg.y = 92.0;
        world.set_local_transform(h, transform).unwrap();
        step(&mut host, &mut world, 0.02);
    }
    assert!((world.local_transform(h).unwrap().rotation_deg.y - 92.0).abs() < 0.01);
    world.set_active_camera(eyes).unwrap();
    for _ in 0..12 {
        step(&mut host, &mut world, 0.02);
    }
    assert!(world.local_transform(h).unwrap().rotation_deg.y.abs() < 0.01);
}

#[test]
fn no_scripts_same_travel_at_different_fps_and_only_active_camera_owns_input() {
    for fps in [30, 60, 120, 144] {
        let (mut host, mut world, h) = setup("");
        host.set_input(input(&[Key::W]));
        for _ in 0..fps {
            step(&mut host, &mut world, 1.0 / fps as f32);
        }
        let distance = -world.world_position(h).unwrap().z;
        assert!((distance - 2.228).abs() < 0.01, "{fps} fps: {distance}");
        assert!(host.transaction.character_frame(h).unwrap().grounded);
        world
            .set_active_camera(world.handle("other").unwrap())
            .unwrap();
        host.set_input(input(&[Key::V, Key::C, Key::W]));
        step(&mut host, &mut world, 0.1);
        let frame = host.transaction.character_frame(h).unwrap();
        assert_eq!(frame.crouch, 0.0);
        assert_eq!(
            world
                .object(h)
                .unwrap()
                .player_controller
                .as_ref()
                .unwrap()
                .mode,
            PlayerCameraMode::FirstPerson
        );
        let stopped = world.world_position(h).unwrap();
        step(&mut host, &mut world, 0.1);
        assert!(world.world_position(h).unwrap().distance(stopped) < 0.001);
        assert!(host.drain_events().is_empty());
    }
}

#[test]
fn jump_and_view_are_edges_even_with_pause_and_multiple_fixed_callbacks() {
    let (mut host, mut world, h) = setup("");
    step(&mut host, &mut world, 0.033);
    host.set_input(input(&[Key::V, Key::Space]));
    let mut jumps = 0;
    let mut landings = 0;
    let mut peak = 0.0_f32;
    for _ in 0..30 {
        step(&mut host, &mut world, 0.05);
        peak = peak.max(world.world_position(h).unwrap().y);
        for event in host.transaction.character_events(h) {
            if let CharacterEvent::Motion(event) = event {
                match event.kind {
                    EventKind::Jump => jumps += 1,
                    EventKind::LightLanding | EventKind::HeavyLanding => landings += 1,
                    _ => {}
                }
            }
        }
    }
    assert_eq!((jumps, landings), (1, 1));
    assert!(peak > 1.52 && peak < 1.72, "{peak}");
    assert_eq!(
        world
            .object(h)
            .unwrap()
            .player_controller
            .as_ref()
            .unwrap()
            .mode,
        PlayerCameraMode::ThirdPerson
    );
    let at_rest = world.world_position(h).unwrap();
    host.set_input(input(&[Key::W, Key::C, Key::V]));
    step(&mut host, &mut world, 0.0);
    assert_eq!(at_rest, world.world_position(h).unwrap());
    assert!(host.transaction.character_events(h).is_empty());
    assert_eq!(
        world
            .object(h)
            .unwrap()
            .character_controller
            .unwrap()
            .height,
        0.84
    );
    assert!(host.drain_physics_commands().is_empty());
}

#[test]
fn stop_cancels_windup_in_command_order_for_both_roles() {
    let (mut host, mut world, player) = setup(
        r#"
[[objects]]
id="guard"
[objects.transform]
position=[3.0,0.9,0.0]
[objects.character_controller]
[objects.npc_controller]
"#,
    );
    let actors = [player, world.handle("guard").unwrap()];
    let commands = |host: &mut ScriptHost, world: &mut World, list: &[CharacterCommand]| {
        callback(host, world, |tx| {
            for h in actors {
                for command in list {
                    tx.character_command(h, command.clone()).unwrap();
                }
            }
            true
        });
    };
    use CharacterCommand::{Jump, Stop};
    use engine_locomotion::MotionState;
    step(&mut host, &mut world, 0.02);
    commands(&mut host, &mut world, &[Jump]);
    step(&mut host, &mut world, 0.04);
    for h in actors {
        assert_eq!(
            host.transaction.character_frame(h).unwrap().state,
            MotionState::Windup
        );
    }
    commands(&mut host, &mut world, &[Stop]);
    for _ in 0..4 {
        step(&mut host, &mut world, 0.04);
        for h in actors {
            assert_eq!(
                host.transaction.character_frame(h).unwrap().state,
                MotionState::Grounded
            );
            assert!(host.transaction.character_events(h).is_empty());
        }
    }
    commands(&mut host, &mut world, &[Jump, Stop]);
    step(&mut host, &mut world, 0.04);
    for h in actors {
        assert_eq!(
            host.transaction.character_frame(h).unwrap().state,
            MotionState::Grounded
        );
    }
    commands(&mut host, &mut world, &[Stop, Jump]);
    step(&mut host, &mut world, 0.11);
    for h in actors {
        assert_eq!(
            host.transaction.character_frame(h).unwrap().state,
            MotionState::Rising
        );
    }
    commands(&mut host, &mut world, &[Stop]);
    step(&mut host, &mut world, 0.04);
    for h in actors {
        assert!(host.transaction.character_frame(h).unwrap().velocity.y > 0.0);
    }
}

#[test]
fn reactivated_player_does_not_resume_a_pending_jump() {
    let (mut host, mut world, h) = setup("");
    step(&mut host, &mut world, 0.02);
    host.set_input(input(&[Key::Space]));
    step(&mut host, &mut world, 0.02);
    assert_eq!(
        host.transaction.character_frame(h).unwrap().state,
        engine_locomotion::MotionState::Windup
    );
    let eyes = world.active_camera();
    world
        .set_active_camera(world.handle("other").unwrap())
        .unwrap();
    world.set_active(h, false).unwrap();
    step(&mut host, &mut world, 0.02);
    assert!(host.transaction.character_frame(h).is_none());
    world.set_active(h, true).unwrap();
    world.set_active_camera(eyes).unwrap();
    for _ in 0..12 {
        step(&mut host, &mut world, 0.02);
        assert!(host.transaction.character_events(h).is_empty());
        assert!((world.world_position(h).unwrap().y - 0.86).abs() < 0.01);
    }
}

#[test]
fn third_person_arm_retracts_and_recovers_even_above_the_head() {
    let (mut host, mut world, h) = setup(
        r#"
[[objects]]
id="wall"
[objects.transform]
position=[0.0,1.0,1.5]
[objects.collider]
half_extents=[2.0,1.0,0.1]
"#,
    );
    let eye = world.active_camera();
    let mut capture = input(&[Key::V]);
    capture.set_mouse_button(MouseButton::Left, true);
    host.set_input(capture);
    step(&mut host, &mut world, 0.02);
    assert!(host.cursor().locked);
    let length = |world: &World| {
        world
            .world_position(eye)
            .unwrap()
            .distance(world.world_position(h).unwrap() + Vec3::Y * 0.15)
    };
    let retracted = length(&world);
    assert!((0.9..1.2).contains(&retracted), "{retracted}");
    let mut look = ScriptInput::default();
    look.add_mouse_delta(800.0, 1000.0);
    host.set_input(look);
    step(&mut host, &mut world, 0.02);
    assert!(length(&world) > retracted && length(&world) < 2.45);
    for _ in 0..60 {
        step(&mut host, &mut world, 0.02);
    }
    assert!((length(&world) - 2.45).abs() < 0.001);
    assert!(world.world_position(eye).unwrap().y > 3.4);
    assert_eq!(world.local_transform(h).unwrap().rotation_deg.y, 0.0);
    host.set_input(input(&[Key::Escape]));
    step(&mut host, &mut world, 0.02);
    assert_eq!(host.cursor(), ScriptCursor::default());
}

#[test]
fn crouching_preserves_feet_and_standing_respects_enabled_overrides() {
    let (mut host, mut world, h) = setup(
        r#"
[[objects]]
id="ceiling"
[objects.transform]
position=[0.0,1.6,0.0]
[objects.collider]
half_extents=[2.0,0.1,2.0]
"#,
    );
    let ceiling = host
        .physics
        .borrow()
        .binding(world.handle("ceiling").unwrap())
        .unwrap()
        .body;
    let enable = |host: &mut ScriptHost, enabled| {
        host.physics
            .borrow_mut()
            .commit([], [], [(ceiling, enabled)], [])
    };
    enable(&mut host, false);
    host.set_input(input(&[Key::C]));
    for _ in 0..10 {
        step(&mut host, &mut world, 0.05);
    }
    assert!((world.world_position(h).unwrap().y - 0.69).abs() < 0.01);
    let height = |world: &World| {
        world
            .object(h)
            .unwrap()
            .character_controller
            .unwrap()
            .height
    };
    assert!((height(&world) - 0.50).abs() < 1e-6);
    enable(&mut host, true);
    host.set_input(ScriptInput::default());
    host.set_input(input(&[Key::C]));
    host.drain_physics_commands();
    for _ in 0..10 {
        step(&mut host, &mut world, 0.05);
    }
    assert!((height(&world) - 0.50).abs() < 1e-6);
    assert!(host.drain_physics_commands().is_empty());
    enable(&mut host, false);
    for _ in 0..10 {
        step(&mut host, &mut world, 0.05);
    }
    assert!((height(&world) - 0.84).abs() < 1e-6);
    assert!((world.world_position(h).unwrap().y - 0.86).abs() < 0.01);
}

#[test]
fn far_player_crosses_a_sector_with_the_same_motion_height_and_camera_clearance() {
    let simulate = |base: engine_scene::WorldPosition| {
        let mut world = scene(&format!(
            r#"{PLAYER}
[[objects]]
id="wall"
[objects.transform]
position=[0.0,1.0,1.5]
[objects.collider]
half_extents=[2.0,1.0,0.1]
"#
        ));
        let player = world.handle("player").unwrap();
        let eye = world.active_camera();
        for id in ["player", "floor", "wall"] {
            let h = world.handle(id).unwrap();
            let delta = world.local_transform(h).unwrap().position.as_dvec3();
            world
                .set_exact_local_position(h, base.translated(delta.to_array()).unwrap())
                .unwrap();
        }
        world.recalculate_world_matrices();
        let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
        attach(&mut host, &world);
        let mut samples = Vec::new();
        for keys in [&[][..], &[Key::V], &[Key::C, Key::W], &[Key::W]] {
            host.set_input(input(keys));
            for _ in 0..12 {
                step(&mut host, &mut world, 1.0 / 60.0);
                let p = world.exact_world_position(player).unwrap();
                samples.push((
                    DVec3::from_array(p.relative_to(base)),
                    DVec3::from_array(world.exact_world_position(eye).unwrap().relative_to(p)),
                ));
            }
        }
        assert!(host.drain_events().is_empty());
        samples
    };
    let near = simulate(engine_scene::WorldPosition::from_meters([0.; 3]).unwrap());
    let far =
        simulate(engine_scene::WorldPosition::from_parts([100_000; 3], [0., 0., -511.95]).unwrap());
    assert!((0.9..1.2).contains(&far[12].1.z));
    let (end, _) = far.last().unwrap();
    assert!(end.z < -0.1 && (end.y - 0.69).abs() < 0.01, "{end:?}");
    for ((p, camera), (far_p, far_camera)) in near.into_iter().zip(far) {
        assert!(p.distance(far_p) < 0.001, "{p:?} vs {far_p:?}");
        assert!(
            camera.distance(far_camera) < 0.001,
            "{camera:?} vs {far_camera:?}"
        );
    }
}

#[test]
fn native_sweep_pushes_each_dynamic_body_once() {
    let (mut host, mut world, _) = setup(
        r#"
[[objects]]
id="box"
[objects.transform]
position=[0.0,0.9,-1.05]
[objects.collider]
half_extents=[0.5,0.9,0.5]
[objects.rigid_body]
kind="dynamic"
"#,
    );
    host.set_input(input(&[Key::W]));
    step(&mut host, &mut world, 0.1);
    let commands = host.drain_physics_commands();
    assert!(
        matches!(commands.as_slice(), [PhysicsCommand::AddImpulse{ impulse, .. }] if impulse.z < 0.0),
        "{commands:?}"
    );
}

fn player_with_skin() -> World {
    let with_model = PLAYER.replace(
        "camera=\"eyes\"",
        "camera=\"eyes\"\n[objects.player_controller.profile]\nmodel=\"skin\"",
    );
    scene(&format!(
        r#"
[[assets]]
path="/skin.fbx"
auto_character=true
{with_model}
[[objects]]
id="skin"
parent="player"
[objects.mesh_renderer]
model="/skin.fbx"
[[objects.animator.matching]]
name="locomotion"
clips=[{{clip="idle"}}]
"#
    ))
}

#[test]
fn a_first_person_cutaway_releases_the_head_from_the_inactive_camera() {
    let mut world = player_with_skin();
    let h = world.handle("player").unwrap();
    let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
    attach(&mut host, &world);
    step(&mut host, &mut world, 0.02);
    world
        .set_active_camera(world.handle("other").unwrap())
        .unwrap();
    let mut head_yaw = None;
    for _ in 0..70 {
        let mut transform = *world.local_transform(h).unwrap();
        transform.rotation_deg.y = 90.0;
        world.set_local_transform(h, transform).unwrap();
        step(&mut host, &mut world, 0.02);
        for request in host.drain_animation_requests() {
            if let AnimationRequest::BoneOffset { name, offset, .. } = request
                && name == "Head"
            {
                head_yaw = Some(offset[1]);
            }
        }
    }
    assert!(head_yaw.unwrap().abs() < 0.01);
}

#[test]
fn native_pose_is_ready_before_advance_with_a_full_script_queue() {
    let mut world = player_with_skin();
    let skin = world.handle("skin").unwrap();
    let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
    attach(&mut host, &world);
    let limit = crate::transaction::MAX_ANIMATION_REQUESTS_PER_FRAME;
    host.animation_requests = vec![
        AnimationRequest::SetSpeed {
            object: skin,
            speed: 1.0
        };
        limit
    ];
    let time = ScriptFrameTime {
        dt: 0.02,
        ..Default::default()
    };
    host.update_frame_with_animation(&mut world, time, |host, world| {
        let model = world.local_transform(skin).unwrap();
        assert_eq!(model.rotation_deg.y, 180.0);
        assert!((model.position.y + 0.86).abs() < 0.03);
        let requests = host.drain_animation_requests();
        assert!(requests[limit..].iter().any(|request| {
            matches!(request, AnimationRequest::MatchGoal { object, .. } if *object == skin)
        }));
        assert_eq!(world.active_in_hierarchy(skin), Some(true));
        Vec::new()
    });
}

fn callback(
    host: &mut ScriptHost,
    world: &mut World,
    callback: impl FnOnce(&mut ScriptTransaction) -> bool,
) {
    host.transaction.begin(ScriptTransactionInit {
        world,
        self_object: None,
        source: "test",
        writable: true,
        actions: host.actions.frame(),
        queued_messages: (0, 0),
        queued_audio: 0,
        queued_animation: 0,
        queued_rumble: 0,
        queued_net: 0,
        physics: host.physics.clone(),
        physics_phase_dt: Some(0.02),
        net: host.net.clone(),
        lifecycle: host.lifecycle.clone(),
        lifecycle_writes: true,
        instance_serial: 0,
        instance_enabled: true,
        cursor: host.cursor,
    });
    if callback(&mut host.transaction) {
        host.transaction
            .commit(
                world,
                &mut host.queued_messages,
                &mut host.queued_bytes,
                &host.events,
                &mut host.audio_requests,
                &mut host.animation_requests,
                &mut host.net_requests,
                &mut host.rumble_requests,
                &mut host.particle_requests,
            )
            .unwrap();
    } else {
        host.transaction.discard();
    }
}

#[test]
fn two_npcs_commit_independently_and_legacy_capsules_keep_the_script_motor() {
    let (mut host, mut world, player) = setup(
        r#"
[[objects]]
id="guard"
[objects.transform]
position=[3.0,0.9,0.0]
[objects.character_controller]
[objects.npc_controller]
[[objects]]
id="idle"
[objects.transform]
position=[-3.0,0.9,0.0]
[objects.character_controller]
[objects.npc_controller]
[[objects]]
id="legacy"
[objects.transform]
position=[6.0,0.9,0.0]
[objects.character_controller]
[[objects]]
id="listener"
[objects.transform]
position=[0.0,0.86,2.0]
[objects.vision]
[objects.hearing]
"#,
    );
    let guard = world.handle("guard").unwrap();
    let idle = world.handle("idle").unwrap();
    let legacy = world.handle("legacy").unwrap();
    let listener = world.handle("listener").unwrap();
    callback(&mut host, &mut world, |tx| {
        tx.character_command(idle, CharacterCommand::Move(Vec3::X))
            .unwrap();
        tx.emit_noise(None, Vec3::ZERO, 9.0).unwrap();
        tx.character_command(listener, CharacterCommand::Watch(idle))
            .unwrap();
        false
    });
    callback(&mut host, &mut world, |tx| {
        assert!(
            tx.character_command(
                player,
                CharacterCommand::Navigate(NpcCommand::GoTo(Vec3::X))
            )
            .is_err()
        );
        assert!(
            tx.character_command(guard, CharacterCommand::Move(Vec3::NAN))
                .is_err()
        );
        assert!(tx.move_character(guard, Vec3::X).is_err());
        assert!(tx.simple_move(player, Vec3::X).is_err());
        assert!(
            tx.set_controller_component(player, Default::default())
                .is_err()
        );
        assert!(tx.jump(player).is_err());
        tx.move_character(legacy, Vec3::X).unwrap();
        tx.character_command(guard, CharacterCommand::Move(Vec3::NEG_Z))
            .unwrap();
        tx.character_command(listener, CharacterCommand::Watch(player))
            .unwrap();
        tx.emit_noise(Some(player), Vec3::splat(1234.0), 5.0)
            .unwrap();
        true
    });
    step(&mut host, &mut world, 0.1);
    let diagnostics = host.drain_events();
    assert!(
        world.world_position(guard).unwrap().z < -0.1,
        "guard {:?}, events {diagnostics:?}",
        host.transaction.character_frame(guard)
    );
    assert_eq!(world.world_position(idle).unwrap().x, -3.0);
    assert_eq!(world.world_position(legacy).unwrap().x, 7.0);
    assert!(host.transaction.observation(listener, idle).is_none());
    assert!(
        host.transaction
            .observation(listener, player)
            .unwrap()
            .visible
    );
    let observed = host.transaction.character_events(listener);
    let [appeared, heard] = observed else {
        panic!("unexpected listener events {observed:?}");
    };
    assert!(matches!(
        appeared,
        CharacterEvent::Perception(PerceptionEvent::Appeared { .. })
    ));
    let CharacterEvent::Perception(PerceptionEvent::Heard { noise, .. }) = heard else {
        panic!("expected custom noise, got {heard:?}");
    };
    assert_eq!(noise.kind, NoiseKind::Custom);
    assert_eq!(noise.source, Some(player));
    callback(&mut host, &mut world, |tx| {
        tx.character_command(listener, CharacterCommand::Unwatch(player))
            .unwrap();
        tx.character_command(player, CharacterCommand::Jump)
            .unwrap();
        true
    });
    step(&mut host, &mut world, 0.11);
    assert!(host.transaction.observation(listener, player).is_none());
    assert!(
        host.transaction
            .character_events(listener)
            .iter()
            .any(|e| matches!(
                e,
                CharacterEvent::Perception(PerceptionEvent::Heard {
                    noise: Noise {
                        kind: NoiseKind::Jump,
                        ..
                    },
                    ..
                })
            ))
    );
    assert!(world.world_position(guard).unwrap().z < -0.3);
    world.set_active(guard, false).unwrap();
    step(&mut host, &mut world, 0.1);
    assert!(host.transaction.character_frame(guard).is_none());
    assert!(host.transaction.npc_status(guard).is_none());
    world.despawn_many(&[guard, idle]).unwrap();
    step(&mut host, &mut world, 0.1);
    assert!(host.characters.npcs.is_empty());
    assert_eq!(host.characters.bodies.len(), 1);
}

const GUARD_PATH: &str = "guard.rveprefab";

fn heavy_host(world: &World, sources: &BTreeMap<String, String>) -> ScriptHost {
    let mut options = ScriptLoadOptions::default();
    options.prefabs.insert(
        GUARD_PATH,
        PrefabSpec {
            kind: PrefabKind::Heavy,
            max_instances: None,
        },
    );
    ScriptHost::load_with_options(world, "level", sources, None, options).unwrap()
}

fn register_guard(host: &mut ScriptHost, world: &World) {
    let path = VirtualPath::parse(GUARD_PATH).unwrap();
    let template = PrefabTemplate::load(&path, &mut |_: &VirtualPath| Ok(
        "[[objects]]\nid='guard'\n[objects.transform]\nposition=[4.0,0.9,0.0]\n[objects.character_controller]\n[objects.npc_controller]\n".to_owned()
    )).unwrap();
    host.register_prefab(world, GUARD_PATH, Arc::new(template), &BTreeMap::new())
        .unwrap();
}

#[test]
fn patrol_survives_heavy_spawn_but_not_cancelled_reservations() {
    use crate::npc::PatrolStop;
    let mut world = scene(PLAYER);
    let mut host = heavy_host(&world, &BTreeMap::new());
    let mut handles = Vec::new();
    callback(&mut host, &mut world, |tx| {
        for _ in 0..3 {
            let handle = tx.spawn(GUARD_PATH, SpawnArgs::default()).unwrap();
            tx.character_command(
                handle,
                CharacterCommand::Navigate(NpcCommand::Patrol(vec![PatrolStop {
                    point: Vec3::X,
                    wait: 0.5,
                }])),
            )
            .unwrap();
            handles.push(handle);
        }
        tx.destroy(handles[1], 0.0).unwrap();
        tx.character_command(handles[2], CharacterCommand::Stop)
            .unwrap();
        true
    });
    step(&mut host, &mut world, 0.02);
    assert!(world.is_reserved(handles[0]));
    assert!(!world.is_reserved(handles[1]));
    register_guard(&mut host, &world);
    step(&mut host, &mut world, 0.02);
    assert!(world.is_alive(handles[0]));
    attach(&mut host, &world);
    step(&mut host, &mut world, 0.02);
    assert!(host.transaction.characters.queue.is_empty());
    assert_eq!(
        host.transaction.npc_status(handles[2]),
        Some(NpcStatus::Idle)
    );
    assert!(matches!(
        host.transaction.npc_status(handles[0]),
        Some(NpcStatus::Finished(NpcResult::Failed(
            crate::navigation::NavFailure::Unavailable
        )))
    ));
    assert!(matches!(
        host.transaction.character_events(handles[0]),
        [CharacterEvent::Navigation(NpcResult::Failed(_))]
    ));
    assert!(host.transaction.npc_status(handles[1]).is_none());
}

#[test]
fn scene_replacement_keeps_only_commands_for_surviving_heavy_spawns() {
    let mut world = scene(
        r#"
[[assets]]
path="/keep.lua"
[[assets]]
path="/old.lua"
[[objects]]
id="director"
keep_on_load=true
[[objects.lite_scripts]]
path="/keep.lua"
[[objects]]
id="vanishing"
[[objects.lite_scripts]]
path="/old.lua"
[[objects]]
id="menu"
[objects.camera]
"#,
    );
    let sources = BTreeMap::from([
        (
            "keep.lua".into(),
            r#"return {on_start=function()
            local guard = rve.spawn("guard.rveprefab", {id="staying"})
            guard:character_stop()
            guard:character_move(0,0,-1)
            local old = rve.find("vanishing")
            guard:look_at_object(old)
            guard:watch(old)
            guard:chase(old)
            guard:emit_noise(10)
        end}"#
                .into(),
        ),
        (
            "old.lua".into(),
            r#"return {
            on_start=function()
                rve.spawn("guard.rveprefab", {id="cancelled"}):character_move(1,0,0)
            end,
            on_destroy=function()
                rve.emit_noise(0,0,0,10)
            end
        }"#
            .into(),
        ),
    ]);
    let mut host = heavy_host(&world, &sources);
    step(&mut host, &mut world, 0.02);
    let events = host.drain_events();
    assert!(events.is_empty(), "{events:?}");
    let staying = host.lifecycle.borrow().pending_ids["staying"];
    let cancelled = host.lifecycle.borrow().pending_ids["cancelled"];
    assert!(world.is_reserved(staying) && world.is_reserved(cancelled));
    host.replace_scene(
        &mut world,
        scene(PLAYER),
        &BTreeMap::new(),
        "next",
        ScriptTime::default(),
    )
    .unwrap();
    let events = host.drain_events();
    assert!(events.is_empty(), "{events:?}");
    assert!(world.is_reserved(staying) && !world.is_reserved(cancelled));
    assert_eq!(host.transaction.characters.queue.len(), 2);
    register_guard(&mut host, &world);
    step(&mut host, &mut world, 0.02);
    attach(&mut host, &world);
    step(&mut host, &mut world, 0.1);
    assert!(host.transaction.characters.queue.is_empty());
    assert_eq!(world.handle("staying"), Some(staying));
    assert!(world.world_position(staying).unwrap().z < -0.1);
    assert!(world.handle("cancelled").is_none());
}

#[test]
fn remote_owner_does_not_get_a_second_motor_or_local_input() {
    let mut world = scene(&locked_player().replace(
        "[objects.character_controller]",
        "[objects.network_identity]\nauthority='owner'\n[objects.character_controller]",
    ));
    let h = world.handle("player").unwrap();
    let mut host = ScriptHost::load(&world, "level", &BTreeMap::new(), None).unwrap();
    attach(&mut host, &world);
    host.set_network_state(NetMode::Client, Some(1), vec![1, 2]);
    host.set_object_net(h, NetId::scene(5).unwrap(), Some(2));
    host.set_input(input(&[Key::W]));
    callback(&mut host, &mut world, |tx| {
        assert!(
            tx.character_command(h, CharacterCommand::Move(Vec3::X))
                .is_err()
        );
        true
    });
    step(&mut host, &mut world, 0.1);
    assert!(host.transaction.character_frame(h).is_none());
    assert_eq!(world.world_position(h).unwrap().z, 0.0);
    assert_eq!(host.cursor(), ScriptCursor::default());
    host.set_object_net(h, NetId::scene(5).unwrap(), Some(1));
    step(&mut host, &mut world, 0.1);
    assert!(world.world_position(h).unwrap().z < -0.1);
    assert!(host.cursor().locked);
    host.set_object_net(h, NetId::scene(5).unwrap(), Some(2));
    step(&mut host, &mut world, 0.02);
    assert_eq!(host.cursor(), ScriptCursor::default());
    host.replace_scene(
        &mut world,
        scene(PLAYER),
        &BTreeMap::new(),
        "next",
        ScriptTime {
            elapsed: 0.2,
            frame: 2,
        },
    )
    .unwrap();
    assert!(host.transaction.character_frame(h).is_none());
    assert!(host.characters.players.is_empty());
}

#[test]
fn script_errors_discard_commands_and_fixed_callbacks_observe_each_jump_once() {
    let mut world = scene(&format!(
        r#"
[[assets]]
path="/read.lua"
[[assets]]
path="/fail.lua"
{PLAYER}
[[objects]]
id="scripts"
[[objects.lite_scripts]]
path="/read.lua"
[[objects.lite_scripts]]
path="/fail.lua"
"#
    ));
    let sources = BTreeMap::from([
        (
            "fail.lua".into(),
            r#"return { on_update=function()
            rve.find("player"):character_move(1,0,0)
            error("rollback movement")
        end }"#
                .into(),
        ),
        (
            "read.lua".into(),
            r#"return { on_fixed_update=function()
            for _,e in ipairs(rve.find("player"):character_events()) do
                if e.event=="jump" then rve.log_info("one jump") end
            end
        end }"#
                .into(),
        ),
    ]);
    let h = world.handle("player").unwrap();
    let mut host = ScriptHost::load(&world, "level", &sources, None).unwrap();
    attach(&mut host, &world);
    step(&mut host, &mut world, 0.05);
    host.set_input(input(&[Key::Space]));
    for _ in 0..7 {
        step(&mut host, &mut world, 0.05);
    }
    assert_eq!(world.world_position(h).unwrap().x, 0.0);
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|e| e.message.contains("rollback movement")),
        "{events:?}"
    );
    assert_eq!(
        events.iter().filter(|e| e.message == "one jump").count(),
        1,
        "{events:?}"
    );
}

#[test]
fn entering_game_from_actionless_menu_enables_default_player_input() {
    let mut world = scene("[[objects]]\nid='menu'\n[objects.camera]");
    let mut host = ScriptHost::load(&world, "menu", &BTreeMap::new(), None).unwrap();
    step(&mut host, &mut world, 0.02);
    assert!(host.characters.handles.is_empty());
    host.replace_scene(
        &mut world,
        scene(&locked_player()),
        &BTreeMap::new(),
        "game",
        ScriptTime::default(),
    )
    .unwrap();
    attach(&mut host, &world);
    let mut movement = input(&[Key::W]);
    movement.add_mouse_delta(100.0, 0.0);
    host.set_input(movement);
    step(&mut host, &mut world, 0.1);
    assert!(host.cursor().locked && !host.cursor().visible);
    assert_ne!(
        world
            .local_transform(world.handle("player").unwrap())
            .unwrap()
            .rotation_deg
            .y,
        0.0
    );
    assert!(
        world
            .world_position(world.handle("player").unwrap())
            .unwrap()
            .z
            < -0.1
    );
}

#[test]
fn player_camera_cursor_is_set_before_start_and_only_when_control_changes() {
    let mut world = scene(&format!(
        r#"
[[assets]]
path="/cursor.lua"
{}
[[objects]]
id="script"
[[objects.lite_scripts]]
path="/cursor.lua"
"#,
        locked_player()
    ));
    let sources = BTreeMap::from([(
        "cursor.lua".into(),
        r#"return {on_start=function()
        assert(rve.input.cursor_locked() and not rve.input.cursor_visible())
        rve.input.set_cursor_locked(false)
        rve.input.set_cursor_visible(true)
    end}"#
            .into(),
    )]);
    let mut host = ScriptHost::load(&world, "game", &sources, None).unwrap();
    attach(&mut host, &world);
    for _ in 0..2 {
        step(&mut host, &mut world, 0.02);
        assert_eq!(host.cursor(), ScriptCursor::default());
    }
    let events = host.drain_events();
    assert!(events.is_empty(), "{events:?}");
    world
        .set_active_camera(world.handle("other").unwrap())
        .unwrap();
    step(&mut host, &mut world, 0.02);
    world
        .set_active_camera(world.handle("eyes").unwrap())
        .unwrap();
    step(&mut host, &mut world, 0.02);
    assert!(host.cursor().locked && !host.cursor().visible);
}
