use super::ScriptHost;
use crate::{ScriptEventLevel, ScriptFrameTime, ScriptTime};
use engine_scene::{AnimationRequest, SceneDocument, World};
use std::collections::BTreeMap;

const SCENE: &str = r#"
[[assets]]
path = "/models/hero.fbx"
[[assets]]
path = "/anim/walk.fbx"
[[assets]]
path = "/hero.lua"
[[assets]]
path = "/silent.lua"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "hero"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
clips = ["/anim/walk.fbx"]
[[objects.lite_scripts]]
path = "/hero.lua"

[[objects]]
id = "silent"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[[objects.lite_scripts]]
path = "/silent.lua"
"#;

fn world() -> World {
    World::from_document(&SceneDocument::parse("test.rvescene", SCENE).unwrap()).unwrap()
}

/// Загружает сцену: скрипт `hero` — `source`, у объекта `silent` скрипт пустой.
fn load(source: &str) -> (World, ScriptHost) {
    load_both(source, "return {}")
}

fn load_both(hero: &str, silent: &str) -> (World, ScriptHost) {
    let world = world();
    let sources = BTreeMap::from([
        ("hero.lua".to_owned(), hero.to_owned()),
        ("silent.lua".to_owned(), silent.to_owned()),
    ]);
    let host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    (world, host)
}

#[test]
fn animation_requests_are_committed_with_their_options() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.find("hero"):play_animation("walk", {fade = 0.25, loop = false, ["then"] = "idle"})
  rve.find("hero").set_animation_weight("idle", 0.5)
  rve.find("hero"):set_animation_parameter("speed", 2)
  rve.find("hero"):set_animation_speed(1.5)
  rve.find("hero"):stop_animation()
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_animation_requests();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(
        requests[0],
        AnimationRequest::Play {
            object: world.handle("hero").unwrap(),
            motion: "walk".to_owned(),
            fade: 0.25,
            looping: Some(false),
            then: Some("idle".to_owned()),
        }
    );
    assert!(matches!(
        &requests[1],
        AnimationRequest::SetWeight { motion, weight, fade, .. }
            if motion == "idle" && *weight == 0.5 && *fade == 0.0
    ));
    assert!(matches!(
        &requests[2],
        AnimationRequest::SetParameter { name, value, .. } if name == "speed" && *value == 2.0
    ));
    assert!(matches!(requests[3], AnimationRequest::SetSpeed { speed, .. } if speed == 1.5));
    assert!(matches!(requests[4], AnimationRequest::Stop { .. }));
    assert!(host.drain_events().is_empty());
}

#[test]
fn inherited_mesh_visibility_switches_without_a_second_script_animator() {
    let scene = format!(
        r#"{SCENE}
[[objects]]
id = "coat"
parent = "hero"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
inherit_pose = true
"#
    );
    let mut world =
        World::from_document(&SceneDocument::parse("test.rvescene", &scene).unwrap()).unwrap();
    let script = r#"
return { on_update = function()
  local hero, coat = rve.find("hero"), rve.find("coat")
  hero:set_visible(false)
  coat:set_visible(true)
  hero:play_animation("walk")
  assert(not pcall(function() coat:play_animation("walk") end))
end }
"#;
    let sources = BTreeMap::from([
        ("hero.lua".to_owned(), script.to_owned()),
        ("silent.lua".to_owned(), "return {}".to_owned()),
    ]);
    let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    host.update(&mut world, 1. / 60., ScriptTime::default());
    assert!(host.drain_events().is_empty());
    let hero = world.handle("hero").unwrap();
    let coat = world.handle("coat").unwrap();
    assert!(matches!(host.drain_animation_requests().as_slice(),
        [AnimationRequest::Play { object, .. }] if *object == hero));
    assert_eq!(world.active_in_hierarchy(hero), Some(true));
    let frame = world.build_frame().0;
    assert!(!frame.meshes.iter().any(|mesh| mesh.object == hero));
    assert!(frame.meshes.iter().any(|mesh| mesh.object == coat));
}

#[test]
fn animation_calls_on_objects_without_an_animator_are_lua_errors() {
    let (mut world, mut host) = load_both(
        "return {}",
        r#"
local Script = {}
function Script:on_update()
  local ok = pcall(function() rve.find("silent"):play_animation("walk") end)
  assert(not ok)
  local stopped = pcall(function() rve.find("silent"):stop_animation() end)
  assert(not stopped)
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_animation_requests().is_empty());
    assert!(host.drain_events().is_empty());
}

#[test]
fn invalid_animation_arguments_are_rejected_without_queueing() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local hero = rve.find("hero")
  local cases = {
    function() hero:play_animation(42) end,
    function() hero:play_animation("walk", {fade = -1}) end,
    function() hero:play_animation("walk", {speed = 1}) end,
    function() hero:play_animation("walk", {loop = "yes"}) end,
    function() hero:play_animation("") end,
    function() hero:set_animation_weight("idle", 0 / 0) end,
    function() hero:set_animation_speed(-1) end,
    function() hero:set_animation_parameter("speed", 1 / 0) end,
  }
  for index, case in ipairs(cases) do
    assert(not pcall(case), "case " .. index .. " must fail")
  end
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_animation_requests().is_empty());
    assert!(host.drain_events().is_empty());
}

#[test]
fn a_failed_script_rolls_back_its_animation_requests() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.find("hero"):play_animation("walk")
  error("boom")
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_animation_requests().is_empty());
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error),
        "{events:?}"
    );
}

#[test]
fn animation_finished_reaches_the_animated_object_on_the_next_update() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_message(sender, name, value)
  if name == "animation_finished" and sender == "hero" and value == "walk" then
    rve.find("hero"):set_animation_speed(3)
  end
end
return Script
"#,
    );
    let hero = world.handle("hero").unwrap();
    let silent = world.handle("silent").unwrap();
    host.queue_animation_events(&world, [(hero, "walk".to_owned())]);
    assert!(
        host.drain_animation_requests().is_empty(),
        "события доставляются только при update"
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let requests = host.drain_animation_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        matches!(requests[0], AnimationRequest::SetSpeed { object, speed } if object == hero && speed == 3.0)
    );

    host.queue_animation_events(&world, [(silent, "walk".to_owned())]);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(
        host.drain_animation_requests().is_empty(),
        "чужой объект сообщения не получает"
    );
}

#[test]
fn animation_markers_reach_lua_before_animation_finished() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_animation_marker(marker, motion, clip)
  assert(marker == "footstep" and motion == "walk" and clip == "walk.fbx")
  rve.log_info("marker")
end
function Script:on_message(sender, name, value)
  if name == "animation_finished" and sender == "hero" and value == "walk" then
    rve.log_info("finished")
  end
end
return Script
"#,
    );
    let hero = world.handle("hero").unwrap();
    host.queue_animation_markers(
        &world,
        [(
            hero,
            "walk".to_owned(),
            "walk.fbx".to_owned(),
            "footstep".to_owned(),
        )],
    );
    host.queue_animation_events(&world, [(hero, "walk".to_owned())]);

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());

    let messages: Vec<_> = host
        .drain_events()
        .into_iter()
        .filter(|event| event.level == ScriptEventLevel::Info)
        .map(|event| event.message)
        .collect();
    assert_eq!(messages, ["marker", "finished"]);
}

#[test]
fn current_markers_skip_destroyed_targets_and_keep_committed_commands() {
    let (mut world, mut host) = load_both(
        r#"
local S = {}
function S:on_animation_marker(marker)
  rve.log_info(marker)
  rve.find("hero"):set_animation_speed(3)
  assert(rve.destroy("silent"))
  assert(rve.destroy("hero"))
end
return S
"#,
        r#"return {on_animation_marker = function() rve.log_info("removed") end}"#,
    );
    let hero = world.handle("hero").unwrap();
    let silent = world.handle("silent").unwrap();
    host.update_frame_with_animation(&mut world, ScriptFrameTime::default(), |_, _| {
        [(hero, "first"), (silent, "second"), (hero, "third")]
            .map(|(target, name)| (target, "walk".into(), "walk.fbx".into(), name.into()))
            .into()
    });
    assert_eq!(
        host.drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect::<Vec<_>>(),
        ["first"]
    );
    assert!(world.object(hero).is_none() && world.object(silent).is_none());
    assert_eq!(host.drain_animation_requests().len(), 1);
}

#[test]
fn descendant_markers_stop_only_for_immediate_ancestor_removal() {
    for (delay, expected) in [(0, vec!["parent"]), (1, vec!["parent", "child"])] {
        let (mut world, mut host) = load_both(
            r#"
local S = {}
function S:on_animation_marker(delay)
  assert(rve.destroy("hero", tonumber(delay)))
  rve.log_info("parent")
end
return S
"#,
            r#"return {on_animation_marker = function() rve.log_info("child") end}"#,
        );
        let parent = world.handle("hero").unwrap();
        let child = world.handle("silent").unwrap();
        world.set_parent(child, Some(parent), false).unwrap();
        host.update_frame_with_animation(&mut world, ScriptFrameTime::default(), |_, _| {
            vec![
                (parent, "walk".into(), "walk.fbx".into(), delay.to_string()),
                (child, "walk".into(), "walk.fbx".into(), "step".into()),
            ]
        });
        let messages: Vec<_> = host
            .drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect();
        assert_eq!(messages, expected, "delay {delay}");
        assert_eq!(world.object(child).is_some(), delay > 0);
    }
}

#[test]
fn current_and_deferred_markers_share_one_budget_without_replaying() {
    let (mut world, mut host) = load(
        r#"
local S = { count = 0 }
function S:on_animation_marker(marker)
  self.count = self.count + 1
  if marker ~= "queued" then rve.log_info(marker .. self.count) end
end
return S
"#,
    );
    let hero = world.handle("hero").unwrap();
    let marker = |name: &str| (hero, "walk".into(), "walk.fbx".into(), name.to_owned());
    host.queue_animation_markers(&world, (0..1023).map(|_| marker("queued")));
    host.update_frame_with_animation(&mut world, ScriptFrameTime::default(), |host, world| {
        host.queue_animation_markers(world, [marker("next")]);
        vec![marker("now"), marker("overflow"), marker("overflow")]
    });
    let events = host.drain_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].message, "now1024");
    assert_eq!(events[1].level, ScriptEventLevel::Warn);
    assert_eq!(
        events[1].message,
        "dropped 2 animation marker event(s); limit is 1024 per frame"
    );
    host.update(&mut world, 0.0, ScriptTime::default());
    assert_eq!(
        host.drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect::<Vec<_>>(),
        ["next1025"]
    );
}

#[test]
fn animation_marker_errors_roll_back_script_requests() {
    let (mut world, mut host) = load_both(
        r#"
local Script = {}
function Script:on_animation_marker()
  rve.find("hero"):set_animation_speed(3)
  rve.destroy("silent")
  error("marker failed")
end
return Script
"#,
        r#"return {on_animation_marker = function() rve.log_info("survived") end}"#,
    );
    let hero = world.handle("hero").unwrap();
    let silent = world.handle("silent").unwrap();
    host.update_frame_with_animation(&mut world, ScriptFrameTime::default(), |_, _| {
        [hero, silent]
            .map(|object| (object, "walk".into(), "walk.fbx".into(), "footstep".into()))
            .into()
    });
    assert!(host.drain_animation_requests().is_empty());
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error
                && event.message.contains("marker failed"))
    );
    assert_eq!(events.last().unwrap().message, "survived");
    host.update(&mut world, 0.0, ScriptTime::default());
    assert!(host.drain_events().is_empty());
}

#[test]
fn animation_marker_queue_drops_only_the_tail_and_reports_once() {
    let (mut world, mut host) = load(
        r#"
local Script = {count = 0}
function Script:on_animation_marker() self.count = self.count + 1 end
function Script:on_update() rve.log_info("count=" .. self.count) end
return Script
"#,
    );
    let hero = world.handle("hero").unwrap();
    host.queue_animation_markers(
        &world,
        (0..=crate::MAX_ANIMATION_MARKERS_PER_FRAME).map(|_| {
            (
                hero,
                "walk".to_owned(),
                "walk.fbx".to_owned(),
                "footstep".to_owned(),
            )
        }),
    );

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());

    let first_events = host.drain_events();
    let warnings: Vec<_> = first_events
        .iter()
        .filter(|event| event.level == ScriptEventLevel::Warn)
        .collect();
    assert_eq!(warnings.len(), 1, "{first_events:?}");
    assert!(
        warnings[0]
            .message
            .contains("dropped 1 animation marker event(s)")
    );

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.message == "count=1024")
    );
}

#[test]
fn animation_marker_delivery_skips_objects_removed_after_queueing() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_animation_marker() rve.log_info("marker") end
return Script
"#,
    );
    let hero = world.handle("hero").unwrap();
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    host.drain_events();
    host.queue_animation_markers(
        &world,
        [(
            hero,
            "walk".to_owned(),
            "walk.fbx".to_owned(),
            "footstep".to_owned(),
        )],
    );
    world.despawn_many(&[hero]).unwrap();
    host.queue_animation_markers(
        &world,
        [(
            hero,
            "walk".to_owned(),
            "walk.fbx".to_owned(),
            "stale".to_owned(),
        )],
    );

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());

    assert!(
        host.drain_events()
            .iter()
            .all(|event| event.message != "marker")
    );
}

#[test]
fn animation_marker_without_lua_hook_is_silent() {
    let (mut world, mut host) = load("return {}");
    let silent = world.handle("silent").unwrap();
    let camera = world.handle("camera").unwrap();
    host.queue_animation_markers(
        &world,
        [
            (
                silent,
                "walk".to_owned(),
                "walk.fbx".to_owned(),
                "footstep".to_owned(),
            ),
            (
                camera,
                "walk".to_owned(),
                "walk.fbx".to_owned(),
                "footstep".to_owned(),
            ),
        ],
    );

    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());

    assert!(host.drain_events().is_empty());
}

#[test]
fn animation_goal_is_staged_with_velocity_and_optional_tag() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  rve.find("hero"):set_animation_goal({x = 1, y = 0.5, z = -2}, "air")
  rve.find("hero").set_animation_goal({x = 0, y = 0, z = 0})
end
return Script
"#,
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let hero = world.handle("hero").unwrap();
    assert_eq!(
        host.drain_animation_requests(),
        [
            AnimationRequest::MatchGoal {
                object: hero,
                velocity: [1.0, 0.5, -2.0],
                tag: "air".to_owned(),
            },
            AnimationRequest::MatchGoal {
                object: hero,
                velocity: [0.0; 3],
                tag: String::new(),
            },
        ]
    );
    assert!(host.drain_events().is_empty());
}

#[test]
fn invalid_animation_goals_are_rejected_without_queueing() {
    let (mut world, mut host) = load_both(
        r#"
local Script = {}
function Script:on_update()
  local hero = rve.find("hero")
  local cases = {
    function() hero:set_animation_goal() end,
    function() hero:set_animation_goal("walk") end,
    function() hero:set_animation_goal({x = 0 / 0, y = 0, z = 0}) end,
    function() hero:set_animation_goal({x = 0, y = 0}) end,
    function() hero:set_animation_goal({x = 0, y = 0, z = 0}, 7) end,
    function() hero:set_animation_goal({x = 0, y = 0, z = 0}, "air", 1) end,
    function() hero:get_animation_match("loco") end,
    function() rve.find("silent"):set_animation_goal({x = 0, y = 0, z = 0}) end,
    function() rve.find("silent"):get_animation_match() end,
  }
  for index, case in ipairs(cases) do
    assert(not pcall(case), "case " .. index .. " must fail")
  end
end
return Script
"#,
        "return {}",
    );
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert!(host.drain_animation_requests().is_empty());
    assert!(host.drain_events().is_empty(), "{:?}", host.drain_events());
}

#[test]
fn animation_match_reads_the_latest_snapshot() {
    let (mut world, mut host) = load(
        r#"
local Script = {}
function Script:on_update()
  local frame = rve.find("hero"):get_animation_match()
  if frame then
    rve.find("hero"):set_animation_parameter(frame.motion .. "_" .. frame.clip, frame.time)
  else
    rve.find("hero"):set_animation_parameter("none", 0)
  end
end
return Script
"#,
    );
    let hero = world.handle("hero").unwrap();
    let parameters = |host: &mut ScriptHost| -> Vec<(String, f32)> {
        host.drain_animation_requests()
            .into_iter()
            .map(|request| match request {
                AnimationRequest::SetParameter { name, value, .. } => (name, value),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(parameters(&mut host), [("none".to_owned(), 0.0)]);

    host.set_animation_matches([(
        hero,
        engine_scene::AnimationMatch {
            motion: "loco".to_owned(),
            clip: "walk".to_owned(),
            time: 0.25,
        },
    )]);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(
        parameters(&mut host),
        [
            ("loco_walk".to_owned(), 0.25),
            ("loco_walk".to_owned(), 0.25)
        ],
        "снимок живёт до следующей замены"
    );

    host.set_animation_matches([]);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(parameters(&mut host), [("none".to_owned(), 0.0)]);
}
