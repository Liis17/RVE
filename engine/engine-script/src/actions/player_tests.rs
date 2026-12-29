use super::{ActionMutation, InputActions, PlayerInput};
use crate::{
    SaveSchema, ScriptHost, ScriptInput, ScriptLoadOptions, ScriptTime, UiDocument, UiInputBridge,
    UiTick,
};
use engine_project::{InputAction, InputSettings};
use engine_scene::{SceneDocument, World};
use rve_sdk::{GamepadButton, Key, MouseButton};
use std::collections::BTreeMap;
use std::sync::Arc;

fn settings() -> InputSettings {
    let mut settings = InputSettings::default();
    settings.ensure_player_defaults().unwrap();
    settings
}

fn host(script: &str) -> (ScriptHost, World) {
    let document = SceneDocument::parse(
        "player.rvescene",
        r#"
[[assets]]
path = "/player.lua"
[[objects]]
id = "player"
[objects.camera]
[[objects.lite_scripts]]
path = "/player.lua"
"#,
    )
    .unwrap();
    let world = World::from_document(&document).unwrap();
    let scripts = ScriptHost::load_with_options(
        &world,
        "player",
        &BTreeMap::from([("player.lua".to_owned(), script.to_owned())]),
        None,
        ScriptLoadOptions {
            input: settings(),
            ..Default::default()
        },
    )
    .unwrap();
    (scripts, world)
}

#[test]
fn player_movement_and_edges_follow_keyboard_and_pad_without_latching() {
    let mut actions = InputActions::new(settings()).unwrap();
    let mut input = ScriptInput::default();
    for key in [
        Key::W,
        Key::ShiftLeft,
        Key::ControlLeft,
        Key::Space,
        Key::V,
        Key::Escape,
    ] {
        input.set_key(key, true);
    }
    actions.set_input(input.take_frame());
    let player = actions.player_input();
    assert_eq!(player.movement, [0.0, 1.0]);
    assert!(
        player.run
            && player.crouch_pressed
            && player.jump_pressed
            && player.view_pressed
            && player.release_cursor_pressed
    );
    actions.set_input(input.take_frame());
    let player = actions.player_input();
    assert!(player.run && !player.crouch_pressed && !player.jump_pressed && !player.view_pressed);

    input.release_all();
    actions.set_input(input.take_frame());
    let buttons = [
        GamepadButton::East,
        GamepadButton::South,
        GamepadButton::North,
        GamepadButton::LeftStick,
    ]
    .into_iter()
    .fold(0, |bits, button| bits | (1 << button as u32));
    input.set_pad(2, true, buttons, [0.25, -0.5, 0.0, 0.0, 0.0, 0.0]);
    actions.set_input(input.take_frame());
    let player = actions.player_input();
    assert_eq!(player.movement, [0.25, -0.5]);
    assert!(player.run && player.crouch_pressed && player.jump_pressed && player.view_pressed);
    input.set_pad(2, false, 0, [0.0; 6]);
    input.set_key(Key::A, true);
    actions.set_input(input);
    assert_eq!(actions.player_input().movement, [-1.0, 0.0]);
    assert!(!actions.player_input().run);
}

#[test]
fn look_integrates_only_rates_even_when_analog_sources_are_swapped() {
    let mut actions = InputActions::new(settings()).unwrap();
    for swapped in [false, true] {
        if swapped {
            for (action, source) in [
                ("PlayerLookMouse", "Gamepad.RightStick"),
                ("PlayerLookStick", "MouseDelta"),
            ] {
                actions.queue_mutations(vec![ActionMutation::Rebind {
                    context: "game".into(),
                    action: action.into(),
                    slot: "analog".into(),
                    inputs: vec![source.into()],
                }]);
            }
            actions.set_input(ScriptInput::default());
        }
        for fps in [30, 120] {
            let mut input = ScriptInput::default();
            input.set_pad(0, true, 0, [0.0, 0.0, 0.5, 0.25, 0.0, 0.0]);
            let mut total = [0.0; 2];
            for _ in 0..fps {
                input.add_mouse_delta(120.0 / fps as f32, 0.0);
                actions.set_input(input.take_frame());
                let look = actions
                    .player_input()
                    .look_delta(1.0 / fps as f32, 0.5, 120.0, true);
                total[0] += look[0];
                total[1] += look[1];
            }
            assert_eq!(total, [120.0, -30.0]);
            assert_eq!(
                actions.player_input().look_delta(1.0, 0.5, 120.0, false),
                [60.0, -30.0]
            );
        }
    }
}

#[test]
fn changing_context_or_stick_masks_only_held_sources_until_neutral() {
    let mut settings = settings();
    settings.contexts.insert("menu".into(), BTreeMap::new());
    let mut actions = InputActions::new(settings).unwrap();
    let mut input = ScriptInput::default();
    input.set_pad(0, true, 0, [0.0, 0.8, 0.6, 0.0, 0.0, 0.0]);
    actions.set_input(input);
    actions.queue_mutations(vec![ActionMutation::Rebind {
        context: "game".into(),
        action: "PlayerMove".into(),
        slot: "analog".into(),
        inputs: vec!["Gamepad.RightStick".into()],
    }]);
    assert_eq!(actions.player_input().movement, [0.0, 0.8]);
    actions.set_input(input);
    assert_eq!(actions.player_input().movement, [0.0; 2]);
    input.set_pad(1, true, 0, [0.0, 0.0, -0.3, 0.0, 0.0, 0.0]);
    actions.set_input(input);
    assert_eq!(actions.player_input().movement, [-0.3, 0.0]);
    for context in ["menu", "game"] {
        actions.queue_mutations(vec![ActionMutation::SetContext(context.into())]);
        actions.set_input(input);
        assert_eq!(actions.player_input(), PlayerInput::default());
    }
    actions.set_input(ScriptInput::default());
    actions.set_input(input);
    assert_eq!(actions.player_input().movement, [0.6, 0.0]);
}

#[test]
fn axis_remap_rejects_vector_sources_and_suppresses_each_trigger_independently() {
    let mut settings = settings();
    settings.contexts.get_mut("game").unwrap().insert(
        "Zoom".into(),
        InputAction::Axis {
            negative: vec![],
            positive: vec![],
            analog: Some("WheelY".into()),
            scale: 0.5,
        },
    );
    let mut actions = InputActions::new(settings).unwrap();
    let rebind = |name: &str| ActionMutation::Rebind {
        context: "game".into(),
        action: "Zoom".into(),
        slot: "analog".into(),
        inputs: vec![name.into()],
    };
    for invalid in [
        "MouseDelta",
        "Gamepad.LeftStick",
        "Gamepad5.RightTrigger",
        "Unknown",
    ] {
        assert!(actions.frame().validate_mutation(&rebind(invalid)).is_err());
    }
    let axis = |actions: &InputActions| {
        actions
            .frame()
            .state("Zoom", engine_project::InputActionKind::Axis)
            .unwrap()
            .value[0]
    };
    let trigger = rebind("Gamepad.RightTrigger");
    actions.frame().validate_mutation(&trigger).unwrap();
    actions.queue_mutations(vec![trigger]);
    let mut input = ScriptInput::default();
    input.set_pad(0, true, 0, [0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    actions.set_input(input);
    assert_eq!(axis(&actions), 0.0);
    input.set_pad(1, true, 0, [0.0, 0.0, 0.0, 0.0, 0.0, 0.5]);
    actions.set_input(input);
    assert_eq!(axis(&actions), 0.25);
    actions.queue_mutations(vec![rebind("MouseY")]);
    input.add_mouse_delta(0.0, 8.0);
    actions.set_input(input);
    assert_eq!(axis(&actions), 4.0);
}

#[test]
fn ui_claimed_click_cannot_capture_the_player_cursor() {
    let (mut host, _) = host("return {}");
    let menu = UiDocument::parse("menu.rveui", r#"
[[elements]]
id = "button"
button = {}
rect = { anchor_min = [0.0, 0.0], anchor_max = [1.0, 1.0], offset_min = [0.0, 0.0], offset_max = [0.0, 0.0] }
"#).unwrap();
    let canvas = host.ui_mut().open(Arc::new(menu), 1);
    let mut bridge = UiInputBridge::new(Arc::default());
    let tick = UiTick {
        accepting: true,
        pointer: Some([50.0; 2]),
        screen_px: [100; 2],
        ..Default::default()
    };
    let mut input = ScriptInput::default();
    for (i, pressed) in [true, true, false, true].into_iter().enumerate() {
        input.set_mouse_button(MouseButton::Left, pressed);
        let masked = bridge.tick(&mut host, input.take_frame(), tick.clone(), i as f64);
        host.set_input(masked);
        assert_eq!(host.player_input().capture_cursor_pressed, i == 3);
        if i == 0 {
            host.ui_mut().close(canvas).unwrap();
        }
    }
}

#[test]
fn only_successful_lua_overrides_persist_and_reset_restores_current_project() {
    let directory = std::env::temp_dir().join(format!("rve-actions-{}", std::process::id()));
    let save = directory.join("save.toml");
    let prefs = directory.join("save.toml.input.toml");
    let run = |script| {
        let (mut scripts, mut world) = host(script);
        scripts
            .load_save_file(&save, &SaveSchema::default())
            .unwrap();
        scripts.update(&mut world, 0.1, ScriptTime::default());
    };
    run(r#"return { on_update = function()
        rve.input.rebind("game", "PlayerJump", "inputs", {"Enter"})
        rve.input.rebind("game", "PlayerMove", "analog", {"MouseX"})
    end }"#);
    assert!(!prefs.exists());
    run(r#"return { on_update = function()
        local input = rve.input
        assert(not pcall(input.rebind, "game", "PlayerJump", "analog", {}))
        assert(not pcall(input.rebind, "game", "PlayerMove", "analog", {"Wheel","MouseDelta"}))
        input.rebind("game", "PlayerJump", "inputs", {"Enter"})
        input.rebind("game", "PlayerMove", "analog", {"Gamepad2.RightStick"})
        input.rebind("game", "PlayerLookMouse", "analog", {})
        assert(input.bindings("game", "PlayerMove", "analog")[1] == "Gamepad.LeftStick")
    end }"#);
    assert!(prefs.is_file());
    let mut updated = settings();
    let InputAction::Vector2 { up, .. } = updated
        .contexts
        .get_mut("game")
        .unwrap()
        .get_mut("PlayerMove")
        .unwrap()
    else {
        unreachable!()
    };
    *up = vec!["I".into()];
    let reload = || {
        let mut actions = InputActions::new(updated.clone()).unwrap();
        actions.attach_preferences(&save);
        actions.frame()
    };
    let frame = reload();
    assert_eq!(frame.bindings("game", "PlayerMove", "up").unwrap(), ["I"]);
    assert_eq!(
        frame.bindings("game", "PlayerMove", "analog").unwrap(),
        ["Gamepad2.RightStick"]
    );
    assert_eq!(
        frame.bindings("game", "PlayerJump", "inputs").unwrap(),
        ["Enter"]
    );
    assert!(
        frame
            .bindings("game", "PlayerLookMouse", "analog")
            .unwrap()
            .is_empty()
    );
    run("return { on_update = function() rve.input.reset_bindings() end }");
    let frame = reload();
    assert_eq!(
        frame.bindings("game", "PlayerMove", "analog").unwrap(),
        ["Gamepad.LeftStick"]
    );
    assert_eq!(
        frame.bindings("game", "PlayerJump", "inputs").unwrap(),
        ["Space", "Gamepad.South"]
    );
    assert_eq!(
        frame.bindings("game", "PlayerLookMouse", "analog").unwrap(),
        ["MouseDelta"]
    );
    std::fs::remove_dir_all(directory).unwrap();
}
