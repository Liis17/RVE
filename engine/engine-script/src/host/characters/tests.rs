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

#[test]
fn native_pose_is_ready_before_advance_with_a_full_script_queue() {
    let with_model = PLAYER.replace(
        "camera=\"eyes\"",
        "camera=\"eyes\"\n[objects.player_controller.profile]\nmodel=\"skin\"",
    );
    let mut world = scene(&format!(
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
    ));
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

#[test]
fn patrol_survives_heavy_spawn_but_not_cancelled_reservations() {
    use crate::npc::PatrolStop;
    const PATH: &str = "guard.rveprefab";
    let mut world = scene(PLAYER);
    let mut options = ScriptLoadOptions::default();
    options.prefabs.insert(
        PATH,
        PrefabSpec {
            kind: PrefabKind::Heavy,
            max_instances: None,
        },
    );
    let mut host =
        ScriptHost::load_with_options(&world, "level", &BTreeMap::new(), None, options).unwrap();
    let mut handles = Vec::new();
    callback(&mut host, &mut world, |tx| {
        for _ in 0..3 {
            let handle = tx.spawn(PATH, SpawnArgs::default()).unwrap();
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
    let path = VirtualPath::parse(PATH).unwrap();
    let template = PrefabTemplate::load(&path, &mut |_: &VirtualPath| Ok(
        "[[objects]]\nid='guard'\n[objects.transform]\nposition=[4.0,0.9,0.0]\n[objects.character_controller]\n[objects.npc_controller]\n".to_owned()
    )).unwrap();
    host.register_prefab(&world, PATH, Arc::new(template), &BTreeMap::new())
        .unwrap();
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
fn remote_owner_does_not_get_a_second_motor_or_local_input() {
    let mut world = scene(&PLAYER.replace(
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
    host.set_object_net(h, NetId::scene(5).unwrap(), Some(1));
    step(&mut host, &mut world, 0.1);
    assert!(world.world_position(h).unwrap().z < -0.1);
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
        scene(PLAYER),
        &BTreeMap::new(),
        "game",
        ScriptTime::default(),
    )
    .unwrap();
    attach(&mut host, &world);
    host.set_input(input(&[Key::W]));
    step(&mut host, &mut world, 0.1);
    assert!(
        world
            .world_position(world.handle("player").unwrap())
            .unwrap()
            .z
            < -0.1
    );
}
