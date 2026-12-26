//! Соединения в скриптах: Lua и Rust, событие разрыва, откат и объекты, которые ещё не созданы.

use super::*;
use crate::lifecycle::{PrefabCatalog, PrefabKind, PrefabSpec};
use crate::{ScriptEventLevel, ScriptLoadOptions};
use engine_files::VirtualPath;
use engine_scene::{JointType, PrefabTemplate};
use rve_sdk::abi::{RVE_SCRIPT_ABI_VERSION, RveHeader, RveModule, RveScriptDescV28};
use rve_sdk::{Context, HingeMotor, Joint, JointBreak, JointKind, Params, Script};
use std::sync::Arc;

const PREFAB: &str = "prefabs/link.rveprefab";
const DYNAMIC: &str = "[objects.collider]\n[objects.rigid_body]\nkind = \"dynamic\"\n";

/// Сцена с двумя dynamic телами; `script` стоит на `base`.
fn pair_scene(base: &str) -> String {
    format!(
        "[[assets]]\npath = \"/joint.lua\"\n\
[[objects]]\nid = \"camera\"\n[objects.camera]\n\
[[objects]]\nid = \"base\"\n{DYNAMIC}{base}\
[[objects.lite_scripts]]\npath = \"/joint.lua\"\n\
[[objects]]\nid = \"arm\"\n[objects.transform]\nposition = [3.0, 0.0, 0.0]\n{DYNAMIC}\
[[objects.lite_scripts]]\npath = \"/joint.lua\"\n"
    )
}

fn joint_loop(base: &str, script: &str) -> Loop {
    Loop::new(&pair_scene(base), &[("joint.lua", script)])
}

fn host_errors(host: &mut ScriptHost, level: ScriptEventLevel) -> Vec<String> {
    host.drain_events()
        .into_iter()
        .filter(|event| event.level == level)
        .map(|event| event.message)
        .collect()
}

#[test]
fn lua_joint_round_trips_and_is_visible_in_the_same_callback() {
    let script = r#"
local Script = {}
local frame = 0
function Script:on_update()
  if self.object.id ~= "base" then return end
  frame = frame + 1
  if frame == 1 then
    assert(self.object:get_joint() == nil)
    assert(self.object:set_joint({
      kind = "hinge", connected = rve.find("arm"), anchor = {x=1, y=0, z=0},
      connected_anchor = {x=-2, y=0, z=0}, axis = {x=0, y=0, z=1}, limits_deg = {-30, 45},
      motor_speed_deg = 90, motor_max_torque = 5, collide_connected = true,
      break_force = 1e6, break_torque = 2e6,
    }))
    local joint = self.object:get_joint()
    rve.log(joint.kind .. " " .. joint.connected.id .. " " .. joint.limits_deg[2]
      .. " " .. joint.axis.z .. " " .. tostring(joint.collide_connected))
    joint.motor_speed_deg = -90
    assert(self.object:set_joint(joint))
  elseif frame == 2 then
    rve.log("speed " .. self.object:get_joint().motor_speed_deg)
    assert(self.object:remove_joint())
    assert(self.object:get_joint() == nil)
    assert(self.object:remove_joint())
  end
end
return Script
"#;
    let mut scene_loop = joint_loop("", script);
    assert_eq!(scene_loop.step(), ["hinge arm 45.0 1.0 true"]);
    let base = scene_loop.handle("base");
    let joint = scene_loop.world.joint(base).unwrap();
    assert_eq!(joint.kind, JointType::Hinge);
    assert_eq!(joint.connected.as_deref(), Some("arm"));
    assert_eq!(joint.connected_anchor, Some([-2.0, 0.0, 0.0]));
    assert_eq!(joint.motor_speed_deg, -90.0);
    assert_eq!(joint.break_torque, Some(2.0e6));
    assert_eq!(scene_loop.driver.world().joint_count(), 1);
    assert_eq!(scene_loop.step(), ["speed -90.0"]);
    assert!(scene_loop.world.joint(base).is_none());
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
}

#[test]
fn lua_joint_rejects_invalid_values_and_bodies_without_staging() {
    let script = r#"
local Script = {}
function Script:on_update()
  if self.object.id ~= "base" then return end
  local arm = rve.find("arm")
  local bad = {
    { kind = "rope" }, { typo = 1 }, { axis = {x=0, y=0, z=0} }, { limits_deg = {10, -10} },
    { limits_deg = {1} }, { kind = "distance", min_distance = 2, max_distance = 1 },
    { break_force = 0 }, { stiffness = -1 }, { connected = self.object }, { connected = "arm" },
    { connected = rve.find("camera") },
  }
  for index, joint in ipairs(bad) do
    local ok = pcall(function() return self.object:set_joint(joint) end)
    if ok then rve.log("accepted " .. index) end
  end
  assert(self.object:get_joint() == nil)
  rve.log("done")
end
return Script
"#;
    let mut scene_loop = joint_loop("", script);
    assert_eq!(scene_loop.step(), ["done"]);
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
}

#[test]
fn failed_callback_rolls_back_the_joint() {
    let script = r#"
local Script = {}
function Script:on_update()
  if self.object.id ~= "base" then return end
  assert(self.object:set_joint({ connected = rve.find("arm") }))
  error("stop")
end
return Script
"#;
    let mut scene_loop = joint_loop("", script);
    scene_loop.step();
    let base = scene_loop.handle("base");
    assert!(scene_loop.world.joint(base).is_none());
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
}

#[test]
fn rigid_body_cannot_leave_a_joint_without_a_dynamic_body() {
    let script = r#"
local Script = {}
local frame = 0
function Script:on_update()
  if self.object.id ~= "base" then return end
  frame = frame + 1
  local make_static = function() return self.object:set_rigid_body({ kind = "static" }) end
  if frame == 1 then
    rve.log("jointed " .. tostring((pcall(make_static))))
  else
    assert(self.object:remove_joint())
    rve.log("free " .. tostring((pcall(make_static))))
  end
end
return Script
"#;
    let mut scene_loop = joint_loop("[objects.joint]\nkind = \"ball_socket\"\n", script);
    assert_eq!(scene_loop.step(), ["jointed false"]);
    assert_eq!(scene_loop.driver.world().joint_count(), 1);
    assert_eq!(scene_loop.step(), ["free true"]);
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
    let base = scene_loop.handle("base");
    assert!(scene_loop.world.joint(base).is_none());
}

#[test]
fn break_event_reaches_both_objects_once_after_the_component_is_gone() {
    let script = r#"
local Script = {}
function Script:on_joint_break(other, force, torque)
  assert(rve.find("base"):get_joint() == nil)
  assert(force > 0 or torque > 0)
  rve.log(self.object.id .. " from " .. other.id)
end
return Script
"#;
    // Гравитация действует только на `arm`: одинаковое ускорение тел не нагрузило бы соединение.
    let joint = "gravity_scale = 0.0\n[objects.joint]\nconnected = \"arm\"\nbreak_force = 0.001\n";
    let mut scene_loop = joint_loop(joint, script);
    let base = scene_loop.handle("base");
    let mut events = Vec::new();
    for _ in 0..5 {
        events.extend(scene_loop.step());
    }
    assert_eq!(events, ["base from arm", "arm from base"]);
    assert!(scene_loop.world.joint(base).is_none());
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
}

#[test]
fn world_joint_break_reports_no_other_object() {
    let script = r#"
local Script = {}
function Script:on_joint_break(other)
  rve.log(self.object.id .. " " .. tostring(other))
end
return Script
"#;
    let mut scene_loop = joint_loop("[objects.joint]\nbreak_force = 0.5\n", script);
    let mut events = Vec::new();
    for _ in 0..3 {
        events.extend(scene_loop.step());
    }
    assert_eq!(events, ["base nil"]);
}

fn prefab_host(world: &World, script: &str, text: Option<&str>) -> ScriptHost {
    let mut prefabs = PrefabCatalog::default();
    prefabs.insert(
        PREFAB,
        PrefabSpec {
            kind: if text.is_some() {
                PrefabKind::Fast
            } else {
                PrefabKind::Heavy
            },
            max_instances: None,
        },
    );
    let mut host = ScriptHost::load_with_options(
        world,
        "scene",
        &sources(&[("joint.lua", script)]),
        None,
        ScriptLoadOptions {
            prefabs,
            ..ScriptLoadOptions::default()
        },
    )
    .unwrap();
    if let Some(text) = text {
        host.register_prefab(world, PREFAB, template(text), &sources(&[]))
            .unwrap();
    }
    host
}

fn template(text: &str) -> Arc<PrefabTemplate> {
    let path = VirtualPath::parse(PREFAB).unwrap();
    let mut read = |_: &VirtualPath| -> Result<String, String> { Ok(text.to_owned()) };
    Arc::new(PrefabTemplate::load(&path, &mut read).unwrap())
}

const SPAWN_CHAIN: &str = r#"
local Script = {}
local done = false
function Script:on_update()
  if done or self.object.id ~= "base" then return end
  done = true
  local previous = self.object
  for index = 1, 3 do
    local link = rve.spawn("prefabs/link.rveprefab", { id = "link" .. index })
    assert(link:set_joint({ kind = "ball_socket", connected = previous }))
    assert(link:get_joint().connected.id == previous.id)
    previous = link
  end
end
return Script
"#;

#[test]
fn joints_between_objects_spawned_in_one_callback_appear_after_the_spawn() {
    let mut world = world(&pair_scene(""));
    let text = format!("[[objects]]\nid = \"root\"\n{DYNAMIC}");
    let mut host = prefab_host(&world, SPAWN_CHAIN, Some(&text));
    host.update(&mut world, DT, ScriptTime::default());
    assert_eq!(event_messages(&mut host), Vec::<String>::new());
    for (link, target) in [("link1", "base"), ("link2", "link1"), ("link3", "link2")] {
        let joint = world.joint(world.handle(link).unwrap()).unwrap();
        assert_eq!(joint.kind, JointType::BallSocket);
        assert_eq!(joint.connected.as_deref(), Some(target));
    }
}

#[test]
fn joints_wait_for_a_heavy_prefab_and_are_cancelled_when_it_fails() {
    let mut world = world(&pair_scene(""));
    let text = format!("[[objects]]\nid = \"root\"\n{DYNAMIC}");
    let mut host = prefab_host(&world, SPAWN_CHAIN, None);
    host.update(&mut world, DT, ScriptTime::default());
    host.update(&mut world, DT, ScriptTime::default());
    assert!(world.handle("link1").is_none());
    host.register_prefab(&world, PREFAB, template(&text), &sources(&[]))
        .unwrap();
    host.update(&mut world, DT, ScriptTime::default());
    assert!(world.joint(world.handle("link3").unwrap()).is_some());

    let mut world = super::world(&pair_scene(""));
    let mut host = prefab_host(&world, SPAWN_CHAIN, None);
    host.update(&mut world, DT, ScriptTime::default());
    host.prefab_failed(&world, PREFAB, "disk error");
    host.drain_events();
    host.update(&mut world, DT, ScriptTime::default());
    let warnings = host_errors(&mut host, ScriptEventLevel::Warn);
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    host.update(&mut world, DT, ScriptTime::default());
    assert!(event_messages(&mut host).is_empty());
}

#[test]
fn deferred_joint_with_a_target_without_a_body_is_an_error_not_a_broken_scene() {
    let mut world = world(&pair_scene(""));
    let mut host = prefab_host(&world, SPAWN_CHAIN, Some("[[objects]]\nid = \"root\"\n"));
    host.update(&mut world, DT, ScriptTime::default());
    let errors = host_errors(&mut host, ScriptEventLevel::Error);
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert!(world.joint(world.handle("link1").unwrap()).is_none());
}

#[test]
fn removing_a_joint_cancels_the_one_waiting_for_a_spawn() {
    let script = r#"
local Script = {}
local frame = 0
function Script:on_update()
  if self.object.id ~= "base" then return end
  frame = frame + 1
  if frame == 1 then
    assert(self.object:set_joint({ connected = rve.spawn("prefabs/link.rveprefab", { id = "link" }) }))
  elseif frame == 2 then
    assert(self.object:remove_joint())
  end
end
return Script
"#;
    let mut world = world(&pair_scene(""));
    let text = format!("[[objects]]\nid = \"root\"\n{DYNAMIC}");
    let mut host = prefab_host(&world, script, None);
    host.update(&mut world, DT, ScriptTime::default());
    host.update(&mut world, DT, ScriptTime::default());
    host.register_prefab(&world, PREFAB, template(&text), &sources(&[]))
        .unwrap();
    host.update(&mut world, DT, ScriptTime::default());
    assert!(world.handle("link").is_some());
    assert!(world.joint(world.handle("base").unwrap()).is_none());
}

struct JointGuest {
    name: &'static str,
    done: bool,
}

fn first_guest(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(JointGuest {
        name: "first",
        done: false,
    }))
}

fn second_guest(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(JointGuest {
        name: "second",
        done: false,
    }))
}

impl Script for JointGuest {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        ctx.log_info(format!("{} update", self.name));
        if self.name != "second" {
            return;
        }
        let invalid = rve_sdk::Vec3::new(f32::NAN, 0.0, 0.0);
        assert_eq!(
            ctx.navigation().find_path(invalid, rve_sdk::Vec3::ZERO),
            Err(rve_sdk::navigation::NavError::InvalidPoint)
        );
        let object = ctx.object();
        let arm = ctx.find("arm");
        let body = object.rigid_body(ctx).unwrap();
        object.set_ccd(ctx, rve_sdk::CcdMode::On).unwrap();
        object.set_rigid_body(ctx, body).unwrap();
        assert_eq!(object.get_ccd(ctx), Ok(rve_sdk::CcdMode::On));
        assert_eq!(object.joint(ctx), Ok(None));
        let mut joint = Joint::new(
            JointKind::Hinge {
                limits_deg: Some([-5.0, 5.0]),
                motor: Some(HingeMotor {
                    speed_deg: 10.0,
                    max_torque: 1.0,
                }),
            },
            arm,
        );
        joint.break_force = Some(1.0e6);
        object.set_joint(ctx, joint).unwrap();
        assert_eq!(object.joint(ctx), Ok(Some(joint)));
        object.remove_joint(ctx).unwrap();
        assert_eq!(object.joint(ctx), Ok(None));
        let mut joint = Joint::new(JointKind::Fixed, None);
        joint.break_force = Some(0.5);
        object.set_joint(ctx, joint).unwrap();
    }

    fn on_joint_break(&mut self, ctx: &mut Context<'_>, event: JointBreak) {
        ctx.log_info(format!(
            "{} broke {} {}",
            self.name,
            event.other.is_none(),
            event.force > 0.5
        ));
    }
}

fn guest_loop(module: &'static RveModule) -> Loop {
    // SAFETY: the module and its descriptor table live for the whole test process.
    let library = unsafe { ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let scene = pair_scene("").replace(
        "[[objects.lite_scripts]]\npath = \"/joint.lua\"\n",
        "[[objects.heavy_scripts]]\nname = \"First\"\n[[objects.heavy_scripts]]\nname = \"Second\"\n",
    );
    // Скрипты нужны одному телу: на `arm` они повторили бы те же сообщения.
    let arm = scene
        .rfind("[[objects.heavy_scripts]]\nname = \"First\"")
        .unwrap();
    Loop::build(&scene[..arm], &[], &[], Some(&library))
}

fn sdk_module() -> &'static RveModule {
    rve_sdk::script_module! {
        "First" => first_guest,
        "Second" => second_guest,
    }
}

#[test]
fn rust_guest_edits_joints_and_both_scripts_receive_the_break() {
    assert_eq!(sdk_module().header.abi_version, 41);
    let mut scene_loop = guest_loop(sdk_module());
    let mut messages = Vec::new();
    for _ in 0..4 {
        messages.extend(scene_loop.step());
    }
    assert_eq!(
        messages,
        [
            "first update",
            "second update",
            "first broke true true",
            "second broke true true",
        ]
    );
    let base = scene_loop.handle("base");
    assert!(scene_loop.world.joint(base).is_none());
}

/// Дескриптор с ABI v38 не менялся: гости прошлых версий загружаются и получают разрыв.
#[test]
fn abi38_to_abi40_guests_still_receive_the_joint_break() {
    let current = sdk_module();
    for abi_version in [38, 39, 40] {
        let module = Box::leak(Box::new(RveModule {
            header: RveHeader {
                abi_version,
                header_size: std::mem::size_of::<RveHeader>() as u32,
            },
            scripts: current.scripts,
            script_count: current.script_count,
        }));
        let mut scene_loop = guest_loop(module);
        let mut messages = Vec::new();
        for _ in 0..4 {
            messages.extend(scene_loop.step());
        }
        assert_eq!(
            messages,
            [
                "first update",
                "second update",
                "first broke true true",
                "second broke true true",
            ]
        );
    }
}

#[test]
fn abi37_keeps_the_joint_descriptor_stride() {
    let current = sdk_module();
    let module = Box::leak(Box::new(RveModule {
        header: RveHeader {
            abi_version: 37,
            header_size: std::mem::size_of::<RveHeader>() as u32,
        },
        scripts: current.scripts,
        script_count: current.script_count,
    }));
    let mut scene = guest_loop(module);
    let messages = (0..4).flat_map(|_| scene.step()).collect::<Vec<_>>();
    assert!(messages.iter().any(|line| line.contains("second broke")));
}

#[test]
fn guests_from_abi28_to_abi36_run_both_scripts_without_the_break_callback() {
    let current = sdk_module();
    // SAFETY: the SDK macro owns an immutable process-lifetime descriptor table.
    let descriptors = unsafe { std::slice::from_raw_parts(current.scripts, current.script_count) };
    let legacy: &'static [RveScriptDescV28] = Box::leak(
        descriptors
            .iter()
            .map(|descriptor| RveScriptDescV28 {
                name: descriptor.name,
                create: descriptor.create,
                start: descriptor.start,
                update: descriptor.update,
                message: descriptor.message,
                destroy: descriptor.destroy,
                drop: descriptor.drop,
                params: descriptor.params,
                param_count: descriptor.param_count,
                command: descriptor.command,
                collision: descriptor.collision,
                net_event: descriptor.net_event,
                ui_event: descriptor.ui_event,
                on_enable: descriptor.on_enable,
                on_disable: descriptor.on_disable,
                on_fixed_update: descriptor.on_fixed_update,
                on_late_update: descriptor.on_late_update,
                on_timer: descriptor.on_timer,
                set_property: descriptor.set_property,
                animation_marker: descriptor.animation_marker,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    for abi_version in [28, 35, 36] {
        assert!(abi_version < RVE_SCRIPT_ABI_VERSION);
        let module = Box::leak(Box::new(RveModule {
            header: RveHeader {
                abi_version,
                header_size: std::mem::size_of::<RveHeader>() as u32,
            },
            scripts: legacy.as_ptr().cast(),
            script_count: legacy.len(),
        }));
        let mut scene_loop = guest_loop(module);
        let mut messages = Vec::new();
        for _ in 0..4 {
            messages.extend(scene_loop.step());
        }
        // Гость этой сборки знает новые функции хоста, но его таблица не содержит callback разрыва.
        assert_eq!(messages, ["first update", "second update"]);
        let base = scene_loop.handle("base");
        assert!(scene_loop.world.joint(base).is_none());
    }
}

/// Сцена с парами `a1`/`b1`…: `a` — dynamic владелец соединения, `b` — kinematic цель.
fn swap_scene(pairs: usize) -> String {
    let mut scene = String::from(
        "[[assets]]\npath = \"/joint.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n\
[[objects.lite_scripts]]\npath = \"/joint.lua\"\n",
    );
    for index in 1..=pairs {
        let x = index as f32 * 4.0;
        scene.push_str(&format!(
            "[[objects]]\nid = \"b{index}\"\n[objects.transform]\nposition = [{x:.1}, 2.0, 0.0]\n\
[objects.collider]\n[objects.rigid_body]\nkind = \"kinematic\"\n\
[[objects]]\nid = \"a{index}\"\n[objects.transform]\nposition = [{x:.1}, 0.0, 0.0]\n{DYNAMIC}\
[objects.joint]\nconnected = \"b{index}\"\n"
        ));
    }
    scene
}

#[test]
fn swapping_the_dynamic_body_of_a_joint_in_one_callback_does_not_depend_on_map_order() {
    // Порядок HashMap случаен: на 16 парах прежний код почти наверняка встречал неверный.
    const PAIRS: usize = 16;
    let script = r#"
local Script = {}
local done = false
function Script:on_update()
  if done then return end
  done = true
  for index = 1, 16 do
    assert(rve.find("b" .. index):set_rigid_body({ kind = "dynamic" }))
    assert(rve.find("a" .. index):set_rigid_body({ kind = "kinematic" }))
  end
  rve.log("swapped")
end
return Script
"#;
    let mut scene_loop = Loop::new(&swap_scene(PAIRS), &[("joint.lua", script)]);
    assert_eq!(scene_loop.step(), ["swapped"]);
    for index in 1..=PAIRS {
        let (a, b) = (
            scene_loop.handle(&format!("a{index}")),
            scene_loop.handle(&format!("b{index}")),
        );
        assert!(!scene_loop.world.object(a).unwrap().is_dynamic_body());
        assert!(scene_loop.world.object(b).unwrap().is_dynamic_body());
        assert!(scene_loop.world.joint(a).is_some());
    }
    assert_eq!(scene_loop.driver.world().joint_count(), PAIRS);
}

#[test]
fn a_swap_that_leaves_no_dynamic_body_changes_nothing() {
    let script = r#"
local Script = {}
local done = false
function Script:on_update()
  if done then return end
  done = true
  assert(rve.find("b1"):set_rigid_body({ kind = "dynamic" }))
  assert(rve.find("a1"):set_rigid_body({ kind = "kinematic" }))
  rve.find("b1"):set_rigid_body({ kind = "kinematic" })
end
return Script
"#;
    let mut scene_loop = Loop::new(&swap_scene(1), &[("joint.lua", script)]);
    scene_loop.step();
    let (a, b) = (scene_loop.handle("a1"), scene_loop.handle("b1"));
    assert!(scene_loop.world.object(a).unwrap().is_dynamic_body());
    assert!(!scene_loop.world.object(b).unwrap().is_dynamic_body());
    assert!(scene_loop.world.joint(a).is_some());
    assert_eq!(scene_loop.driver.world().joint_count(), 1);
}

#[test]
fn a_character_is_rejected_as_owner_and_target_in_the_callback_that_edits_it() {
    let script = r#"
local Script = {}
local done = false
function Script:on_update()
  if done or self.object.id ~= "base" then return end
  done = true
  local hero = rve.find("hero")
  local controller = hero:get_controller()
  controller.jump_height = 3
  assert(hero:set_controller(controller))
  rve.log("target " .. tostring((pcall(function() return self.object:set_joint({ connected = hero }) end))))
  rve.log("owner " .. tostring((pcall(function() return hero:set_joint({ connected = self.object }) end))))
  assert(self.object:get_joint() == nil and hero:get_joint() == nil)
end
return Script
"#;
    let scene = format!(
        "{}[[objects]]\nid = \"hero\"\n[objects.transform]\nposition = [0.0, 5.0, 0.0]\n\
[objects.character_controller]\n",
        pair_scene("")
    );
    let mut scene_loop = Loop::new(&scene, &[("joint.lua", script)]);
    assert_eq!(scene_loop.step(), ["target false", "owner false"]);
    let hero = scene_loop.handle("hero");
    let controller = scene_loop.world.object(hero).unwrap().character_controller;
    assert_eq!(controller.unwrap().jump_height, 3.0);
    assert_eq!(scene_loop.driver.world().joint_count(), 0);
}

#[test]
fn a_spawned_character_does_not_replace_the_joint_of_its_owner() {
    let script = r#"
local Script = {}
local done = false
function Script:on_update()
  if done or self.object.id ~= "base" then return end
  done = true
  assert(self.object:set_joint({ connected = rve.spawn("prefabs/link.rveprefab", { id = "link" }) }))
end
return Script
"#;
    let mut world = world(&pair_scene("[objects.joint]\nconnected = \"arm\"\n"));
    let prefab = "[[objects]]\nid = \"root\"\n[objects.character_controller]\n";
    let mut host = prefab_host(&world, script, Some(prefab));
    host.update(&mut world, DT, ScriptTime::default());
    let errors = host_errors(&mut host, ScriptEventLevel::Error);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let joint = world.joint(world.handle("base").unwrap()).unwrap();
    assert_eq!(joint.connected.as_deref(), Some("arm"));
}

#[test]
fn removing_the_joint_of_a_reserved_object_also_removes_the_one_from_its_prefab() {
    let script = r#"
local Script = {}
local done = false
function Script:on_update()
  if done or self.object.id ~= "base" then return end
  done = true
  local plain = rve.spawn("prefabs/link.rveprefab", { id = "plain" })
  assert(plain:remove_joint())
  assert(plain:get_joint() == nil)
  local cancelled = rve.spawn("prefabs/link.rveprefab", { id = "cancelled" })
  assert(cancelled:set_joint({ kind = "hinge", connected = self.object }))
  assert(cancelled:remove_joint())
  assert(cancelled:get_joint() == nil)
  local replaced = rve.spawn("prefabs/link.rveprefab", { id = "replaced" })
  assert(replaced:remove_joint())
  assert(replaced:set_joint({ kind = "hinge", connected = self.object }))
  rve.spawn("prefabs/link.rveprefab", { id = "kept" })
end
return Script
"#;
    let text =
        format!("[[objects]]\nid = \"root\"\n{DYNAMIC}[objects.joint]\nkind = \"ball_socket\"\n");
    // Быстрый префаб создаётся в той же фазе, тяжёлый ждёт загрузки.
    for heavy in [false, true] {
        let mut world = world(&pair_scene(""));
        let mut host = prefab_host(&world, script, (!heavy).then_some(text.as_str()));
        host.update(&mut world, DT, ScriptTime::default());
        if heavy {
            assert!(world.handle("plain").is_none());
            host.register_prefab(&world, PREFAB, template(&text), &sources(&[]))
                .unwrap();
            host.update(&mut world, DT, ScriptTime::default());
        }
        assert!(event_messages(&mut host).is_empty());
        let kind = |id: &str| {
            world
                .joint(world.handle(id).unwrap())
                .map(|joint| joint.kind)
        };
        assert_eq!(kind("plain"), None);
        assert_eq!(kind("cancelled"), None);
        assert_eq!(kind("replaced"), Some(JointType::Hinge));
        assert_eq!(kind("kept"), Some(JointType::BallSocket));
    }
}

/// Соединение `base` после кадра `script` и отката объектов `reverted` в этом порядке.
fn joint_after_revert(script: &str, reverted: &[&str]) -> Option<(JointType, Option<String>)> {
    let mut world = world(&pair_scene(
        "[objects.joint]\nkind = \"ball_socket\"\nconnected = \"arm\"\n",
    ));
    let text = format!(
        "[[objects]]\nid = \"root\"\n{DYNAMIC}\
[[objects]]\nid = \"hook\"\nparent = \"root\"\n[objects.collider]\n"
    );
    let mut host = prefab_host(&world, script, Some(&text));
    host.update(&mut world, DT, ScriptTime::default());
    assert_eq!(event_messages(&mut host), Vec::<String>::new());
    assert!(!host.drain_world_changes().spawned.is_empty());
    for id in reverted {
        let root = world.handle(id).unwrap();
        host.revert_spawn(&mut world, root, "test");
    }
    let joint = world.joint(world.handle("base").unwrap())?;
    Some((joint.kind, joint.connected.clone()))
}

fn revert_script(update: &str, late_update: &str) -> String {
    format!(
        r#"
local Script = {{}}
local function spawn(id) return rve.spawn("prefabs/link.rveprefab", {{ id = id }}) end
function Script:on_update()
  if self.object.id ~= "base" then return end
  {update}
end
function Script:on_late_update()
  if self.object.id ~= "base" then return end
  {late_update}
end
return Script
"#
    )
}

#[test]
fn reverted_spawn_returns_the_joint_it_replaced() {
    let original = Some((JointType::BallSocket, Some("arm".to_owned())));
    let deferred = revert_script(
        "assert(self.object:set_joint({ connected = spawn(\"x\") }))",
        "",
    );
    assert_eq!(joint_after_revert(&deferred, &["x"]), original);
    assert_eq!(
        joint_after_revert(&deferred, &[]),
        Some((JointType::Fixed, Some("x".to_owned())))
    );
    // Объект уже в мире, но физика его ещё не приняла: обычная запись тоже обратима.
    let direct = revert_script(
        "spawn(\"x\")",
        "assert(self.object:set_joint({ connected = rve.find(\"x\") }))",
    );
    assert_eq!(joint_after_revert(&direct, &["x"]), original);
    // Настройка соединения с тем же объектом не скрывает исходное.
    let tuned = revert_script(
        "assert(self.object:set_joint({ connected = spawn(\"x\") }))",
        "assert(self.object:set_joint({ connected = rve.find(\"x\"), break_force = 5 }))",
    );
    assert_eq!(joint_after_revert(&tuned, &["x"]), original);
}

#[test]
fn reverted_spawn_keeps_a_newer_replacement() {
    let first = "assert(self.object:set_joint({ connected = spawn(\"x\") }))";
    let removed = revert_script(first, "assert(self.object:remove_joint())");
    assert_eq!(joint_after_revert(&removed, &["x"]), None);
    let world_joint = revert_script(first, "assert(self.object:set_joint({ kind = \"hinge\" }))");
    assert_eq!(
        joint_after_revert(&world_joint, &["x"]),
        Some((JointType::Hinge, None))
    );
    let returned = revert_script(
        first,
        "assert(self.object:remove_joint()) \
         assert(self.object:set_joint({ kind = \"hinge\", connected = rve.find(\"arm\") }))",
    );
    assert_eq!(
        joint_after_revert(&returned, &["x"]),
        Some((JointType::Hinge, Some("arm".to_owned())))
    );
}

#[test]
fn chained_replacements_fall_back_to_the_newest_living_target() {
    let chain = revert_script(
        "assert(self.object:set_joint({ kind = \"hinge\", connected = spawn(\"x\") }))",
        "assert(self.object:set_joint({ connected = spawn(\"y\") }))",
    );
    let original = Some((JointType::BallSocket, Some("arm".to_owned())));
    let to_x = Some((JointType::Hinge, Some("x".to_owned())));
    let to_y = Some((JointType::Fixed, Some("y".to_owned())));
    assert_eq!(joint_after_revert(&chain, &["y"]), to_x);
    assert_eq!(joint_after_revert(&chain, &["x"]), to_y);
    assert_eq!(joint_after_revert(&chain, &["x", "y"]), original);
    assert_eq!(joint_after_revert(&chain, &["y", "x"]), original);
}

#[test]
fn a_foreign_revert_does_not_undo_the_destruction_of_the_joint_target() {
    let to_x = "assert(self.object:set_joint({ connected = spawn(\"x\") }))";
    let destroy_x = "assert(rve.destroy(rve.find(\"x\")))";
    // Скрипт сам удалил цель, поэтому отказ `y` прежнее соединение не возвращает.
    let foreign = revert_script(to_x, &format!("{destroy_x} spawn(\"y\")"));
    assert_eq!(joint_after_revert(&foreign, &["y"]), None);
    // То же для звена цепочки: до соединения с `y` у владельца уже ничего бы не осталось.
    let chain = revert_script(
        to_x,
        &format!("{destroy_x} assert(self.object:set_joint({{ connected = spawn(\"y\") }}))"),
    );
    assert_eq!(
        joint_after_revert(&chain, &[]),
        Some((JointType::Fixed, Some("y".to_owned())))
    );
    assert_eq!(joint_after_revert(&chain, &["y"]), None);
    // Цель удалена вместе с поддеревом.
    let subtree = revert_script(
        "spawn(\"x\")",
        &format!(
            "assert(self.object:set_joint({{ connected = rve.find(\"x.hook\") }})) \
             {destroy_x} spawn(\"y\")"
        ),
    );
    assert_eq!(joint_after_revert(&subtree, &["y"]), None);
    // Более поздняя запись переживает и удаление, и чужой откат.
    let newer = revert_script(
        to_x,
        &format!(
            "{destroy_x} spawn(\"y\") \
             assert(self.object:set_joint({{ kind = \"hinge\", connected = rve.find(\"arm\") }}))"
        ),
    );
    assert_eq!(
        joint_after_revert(&newer, &["y"]),
        Some((JointType::Hinge, Some("arm".to_owned())))
    );
}

#[test]
fn destroying_an_unrelated_object_keeps_the_rollback_of_a_rejected_target() {
    let original = Some((JointType::BallSocket, Some("arm".to_owned())));
    let unrelated = revert_script(
        "spawn(\"z\") assert(self.object:set_joint({ connected = spawn(\"x\") }))",
        "assert(rve.destroy(rve.find(\"z\"))) spawn(\"y\")",
    );
    assert_eq!(joint_after_revert(&unrelated, &["x"]), original);
    assert_eq!(joint_after_revert(&unrelated, &["x", "y"]), original);
    assert_eq!(joint_after_revert(&unrelated, &["y", "x"]), original);
    let subtree = revert_script(
        "spawn(\"x\")",
        "assert(self.object:set_joint({ connected = rve.find(\"x.hook\") }))",
    );
    assert_eq!(joint_after_revert(&subtree, &["x"]), original);
}
