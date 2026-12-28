//! Ленты и следы в скриптах: один сценарий на Lua и Rust, порядок команд, откат, пределы и ошибки.

use super::*;
use engine_scene::{SceneDocument, TrailPoint, World};
use rve_sdk::{Context, Params, RibbonError, Script, SplineMesh, Trail};
use std::collections::BTreeMap;

const SCENE: &str = r#"
[[assets]]
path = "/driver.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "groove"
[objects.trail_renderer]
min_distance = 0.01
[[objects]]
id = "blade"
[objects.trail_renderer]
source = "blade"
[[objects]]
id = "road"
[objects.spline]
[[objects.spline.points]]
position = [0.0, 0.0, 0.0]
[[objects.spline.points]]
position = [1.0, 0.0, 0.0]
[objects.spline_mesh]
[[objects]]
id = "bare"
[[objects]]
id = "driver"
"#;

fn load_lua(body: &str) -> (World, ScriptHost) {
    let source =
        format!("local Script = {{}}\nfunction Script:on_update()\n{body}\nend\nreturn Script\n");
    let scene = format!("{SCENE}[[objects.lite_scripts]]\npath = \"/driver.lua\"\n");
    let document = SceneDocument::parse("test.rvescene", &scene).unwrap();
    let world = World::from_document(&document).unwrap();
    let sources = BTreeMap::from([("driver.lua".to_owned(), source)]);
    let host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
    (world, host)
}

fn load_rust(script: &str) -> (World, ScriptHost) {
    let module = rve_sdk::script_module! { "Parity" => parity, "Reject" => reject };
    // SAFETY: the SDK macro returns an immutable process-lifetime table.
    let library = unsafe { crate::ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let scene = format!("{SCENE}[[objects.heavy_scripts]]\nname = \"{script}\"\n");
    let world =
        World::from_document(&SceneDocument::parse("test.rvescene", &scene).unwrap()).unwrap();
    let host = ScriptHost::load(&world, "scene", &BTreeMap::new(), Some(&library)).unwrap();
    (world, host)
}

fn run(world: &mut World, host: &mut ScriptHost) -> Vec<(ScriptEventLevel, String)> {
    host.update(world, 1.0 / 60.0, ScriptTime::default());
    host.drain_events()
        .into_iter()
        .map(|event| (event.level, event.message))
        .collect()
}

#[track_caller]
fn messages(world: &mut World, host: &mut ScriptHost) -> Vec<String> {
    run(world, host)
        .into_iter()
        .map(|(level, message)| {
            assert_ne!(level, ScriptEventLevel::Error, "{message}");
            message
        })
        .collect()
}

fn points(world: &World, id: &str) -> Vec<TrailPoint> {
    let object = world.object_by_id(id).unwrap();
    object.trail.points().iter().copied().collect()
}

/// Числа участков подряд: `[2, 3]` — два участка из двух и трёх точек.
fn sections(world: &World, id: &str) -> Vec<usize> {
    points(world, id)
        .chunk_by(|left, right| left.section == right.section)
        .map(<[TrailPoint]>::len)
        .collect()
}

const PARITY: &str = r#"
  local groove, road = rve.find("groove"), rve.find("road")
  local up = {x=0, y=2, z=0}
  local function add(x) groove:trail_add_point({x=x, y=0, z=0}, up) end
  local function show()
    local t, m = groove:get_trail(), road:get_spline_mesh()
    rve.log(string.format("%s %.3f %.3f %.3f %.2f/%.2f/%.2f/%.2f", tostring(t.emitting), t.width,
      t.lifetime, t.fade_time, t.color.r, t.color.g, t.color.b, t.color.a))
    rve.log(string.format("%s %.3f %.2f/%.2f/%.2f/%.2f", tostring(m.visible), m.width,
      m.color.r, m.color.g, m.color.b, m.color.a))
  end
  show()
  add(9) add(10)
  groove:trail_clear()
  add(0) add(1)
  groove:trail_break()
  add(1.5) add(2)
  groove:set_trail({emitting = false})
  add(50)
  groove:set_trail({emitting = true, width = 0.2, lifetime = 3, fade_time = 1,
    color = {r=2, g=0.5, b=0.25, a=0.5}})
  add(2.5) add(3) add(3.5)
  road:set_spline_mesh({visible = false, width = 2, color = {r=0, g=1, b=0, a=0.75}})
  show()
"#;

struct ParityProbe;

impl Script for ParityProbe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let (groove, road) = (ctx.find("groove").unwrap(), ctx.find("road").unwrap());
        let v = rve_sdk::Vec3::new;
        let add = |ctx: &mut Context<'_>, x: f32| {
            let up = v(0.0, 2.0, 0.0);
            groove.add_trail_point(ctx, v(x, 0.0, 0.0), up).unwrap();
        };
        let show = |ctx: &mut Context<'_>| {
            let t = groove.trail(ctx).unwrap().unwrap();
            let m = road.spline_mesh(ctx).unwrap().unwrap();
            let color = |[r, g, b, a]: [f32; 4]| format!("{r:.2}/{g:.2}/{b:.2}/{a:.2}");
            ctx.log_info(format!(
                "{} {:.3} {:.3} {:.3} {}",
                t.emitting,
                t.width,
                t.lifetime,
                t.fade_time,
                color(t.color)
            ));
            ctx.log_info(format!("{} {:.3} {}", m.visible, m.width, color(m.color)));
        };
        show(ctx);
        add(ctx, 9.0);
        add(ctx, 10.0);
        groove.clear_trail(ctx).unwrap();
        add(ctx, 0.0);
        add(ctx, 1.0);
        groove.break_trail(ctx).unwrap();
        add(ctx, 1.5);
        add(ctx, 2.0);
        let mut trail = groove.trail(ctx).unwrap().unwrap();
        trail.emitting = false;
        groove.set_trail(ctx, &trail).unwrap();
        add(ctx, 50.0);
        let trail = Trail {
            emitting: true,
            width: 0.2,
            lifetime: 3.0,
            fade_time: 1.0,
            color: [2.0, 0.5, 0.25, 0.5],
        };
        groove.set_trail(ctx, &trail).unwrap();
        for x in [2.5, 3.0, 3.5] {
            add(ctx, x);
        }
        let mesh = SplineMesh {
            visible: false,
            width: 2.0,
            color: [0.0, 1.0, 0.0, 0.75],
        };
        road.set_spline_mesh(ctx, &mesh).unwrap();
        show(ctx);
    }
}

/// Отказы SDK: вызов возвращает ошибку и ничего не меняет.
struct RejectProbe;

impl Script for RejectProbe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let find = |ctx: &Context<'_>, id: &str| ctx.find(id).unwrap();
        let (groove, blade) = (find(ctx, "groove"), find(ctx, "blade"));
        let (road, bare) = (find(ctx, "road"), find(ctx, "bare"));
        let zero = rve_sdk::Vec3::ZERO;
        let up = rve_sdk::Vec3::new(0.0, 1.0, 0.0);
        let broken = rve_sdk::Vec3::new(f32::NAN, 0.0, 0.0);
        let rejected = Err(RibbonError::Rejected);
        let trail = groove.trail(ctx).unwrap().unwrap();
        let mesh = road.spline_mesh(ctx).unwrap().unwrap();
        for bad in [
            Trail {
                width: 0.0,
                ..trail
            },
            Trail {
                lifetime: f32::INFINITY,
                ..trail
            },
            Trail {
                lifetime: 1.0,
                ..trail
            },
            Trail {
                color: [1.0, 1.0, 1.0, 2.0],
                ..trail
            },
        ] {
            assert_eq!(groove.set_trail(ctx, &bad), rejected);
        }
        for bad in [
            SplineMesh {
                width: f32::NAN,
                ..mesh
            },
            SplineMesh {
                color: [-1.0, 1.0, 1.0, 1.0],
                ..mesh
            },
        ] {
            assert_eq!(road.set_spline_mesh(ctx, &bad), rejected);
        }
        assert_eq!(groove.add_trail_point(ctx, broken, up), rejected);
        assert_eq!(groove.add_trail_point(ctx, zero, zero), rejected);
        assert_eq!(blade.add_trail_point(ctx, zero, up), rejected);
        assert_eq!(bare.add_trail_point(ctx, zero, up), rejected);
        assert_eq!(bare.break_trail(ctx), rejected);
        assert_eq!(bare.set_trail(ctx, &trail), rejected);
        assert_eq!(bare.set_spline_mesh(ctx, &mesh), rejected);
        assert_eq!(bare.trail(ctx), Ok(None));
        assert_eq!(bare.spline_mesh(ctx), Ok(None));
        assert_eq!(groove.trail(ctx), Ok(Some(trail)));
        assert_eq!(road.spline_mesh(ctx), Ok(Some(mesh)));
        blade.break_trail(ctx).unwrap();
        ctx.log_info("done");
    }
}

fn parity(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(ParityProbe))
}

fn reject(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(RejectProbe))
}

#[test]
fn lua_and_rust_drive_the_same_trail_and_ribbon() {
    let (mut lua_world, mut lua_host) = load_lua(PARITY);
    let lua = messages(&mut lua_world, &mut lua_host);
    let (mut rust_world, mut rust_host) = load_rust("Parity");
    assert_eq!(lua, messages(&mut rust_world, &mut rust_host));
    assert_eq!(
        lua,
        [
            "true 0.050 8.000 2.000 1.00/1.00/1.00/1.00",
            "true 1.000 1.00/1.00/1.00/1.00",
            "true 0.200 3.000 1.000 2.00/0.50/0.25/0.50",
            "false 2.000 0.00/1.00/0.00/0.75",
        ]
    );
    // Порядок сохранён: очистка до точек, разрыв и выключение делят след, точка 50 пропущена.
    assert_eq!(sections(&lua_world, "groove"), [2, 2, 3]);
    let lua_points = points(&lua_world, "groove");
    assert_eq!(lua_points, points(&rust_world, "groove"));
    assert_eq!(lua_points[0].normal, glam::Vec3::Y);
    assert_eq!(lua_points[6].edges[0].to_meters()[0], 3.5);
}

#[test]
fn rust_calls_reject_invalid_input_without_changes() {
    let (mut world, mut host) = load_rust("Reject");
    assert_eq!(messages(&mut world, &mut host), ["done"]);
    assert!(points(&world, "groove").is_empty());
}

#[test]
fn lua_errors_name_the_problem_and_change_nothing() {
    let (mut world, mut host) = load_lua(
        r#"
  local groove, blade = rve.find("groove"), rve.find("blade")
  local road, bare = rve.find("road"), rve.find("bare")
  local zero, up = {x=0, y=0, z=0}, {x=0, y=1, z=0}
  local cases = {
    {"no trail_renderer", function() bare:set_trail({}) end},
    {"no trail_renderer", function() bare:trail_clear() end},
    {"no spline_mesh", function() bare:set_spline_mesh({}) end},
    {"unknown field \"source\"", function() groove:set_trail({source = "blade"}) end},
    {"unknown field \"material\"", function() road:set_spline_mesh({material = "/a.rvemat"}) end},
    {"must be a boolean", function() groove:set_trail({emitting = 1}) end},
    {"color needs r, g, b and a", function() groove:set_trail({color = {r=1, g=1, b=1}}) end},
    {"trail_renderer.fade_time", function() groove:set_trail({lifetime = 1}) end},
    {"spline_mesh.width", function() road:set_spline_mesh({width = -1}) end},
    {"position vector", function() groove:trail_add_point() end},
    {"normal vector", function() groove:trail_add_point(zero) end},
    {"normal must be finite and non-zero", function() groove:trail_add_point(zero, zero) end},
    {"finite", function() groove:trail_add_point({x=0/0, y=0, z=0}, up) end},
    {"source = \"points\"", function() blade:trail_add_point(zero, up) end},
  }
  for index, case in ipairs(cases) do
    local ok, message = pcall(case[2])
    assert(not ok, "accepted " .. index)
    assert(tostring(message):find(case[1], 1, true), index .. ": " .. tostring(message))
  end
  assert(bare:get_trail() == nil and bare:get_spline_mesh() == nil)
  groove:set_active(false)
  local ok, message = pcall(function() groove:trail_add_point(zero, up) end)
  assert(not ok and tostring(message):find("active object", 1, true))
  rve.log("done")
"#,
    );
    assert_eq!(messages(&mut world, &mut host), ["done"]);
    assert!(points(&world, "groove").is_empty());
}

#[test]
fn a_failed_callback_rolls_back_settings_and_commands() {
    let (mut world, mut host) = load_lua(
        r#"
  local groove = rve.find("groove")
  if not self.done then
    self.done = true
    groove:trail_add_point({x=0, y=0, z=0}, {x=0, y=1, z=0})
    groove:trail_add_point({x=1, y=0, z=0}, {x=0, y=1, z=0})
  else
    groove:trail_add_point({x=2, y=0, z=0}, {x=0, y=1, z=0})
    groove:trail_clear()
    groove:set_trail({emitting = false, width = 1})
    rve.find("road"):set_spline_mesh({visible = false})
    error("stop")
  end
"#,
    );
    assert!(messages(&mut world, &mut host).is_empty());
    let before = points(&world, "groove");
    assert_eq!(before.len(), 2);
    let events = run(&mut world, &mut host);
    assert!(events.iter().any(|(_, message)| message.contains("stop")));
    assert_eq!(points(&world, "groove"), before);
    let settings = |id: &str| world.object_by_id(id).unwrap();
    assert!(settings("groove").trail_renderer.as_ref().unwrap().emitting);
    assert!(settings("road").spline_mesh.as_ref().unwrap().visible);
}

#[test]
fn one_call_queues_a_bounded_number_of_commands() {
    let (mut world, mut host) = load_lua(
        r#"
  local groove = rve.find("groove")
  for index = 1, 256 do
    groove:trail_add_point({x=index * 0.02, y=0, z=0}, {x=0, y=1, z=0})
  end
  local ok, message = pcall(function() groove:trail_break() end)
  assert(not ok and tostring(message):find("limit 256", 1, true))
  rve.log("done")
"#,
    );
    assert_eq!(messages(&mut world, &mut host), ["done"]);
    assert_eq!(points(&world, "groove").len(), 256);
}

#[test]
fn precise_trail_and_pending_spline_use_the_committed_frame() {
    let (mut world, mut host) = load_lua(
        r#"
 local road=rve.find("road")
 local zero={x=0,y=0,z=0}
 assert(road:set_world_position64(zero))
 road:spline_set_point(2,{position={x=0.02,y=0,z=0}})
 local p=road:spline_sample64(0.5).position
 assert(math.abs(p.x-10000000.02)<0.00002)
 assert(math.abs(road:spline_sample_distance64(0.01).position.x-p.x)<0.000001)
 rve.find("groove"):trail_add_point64(p,{x=0,y=1,z=0})
 road:spline_remove_point(2)
 assert(math.abs(road:spline_sample64(0.5).position.x-10000000.01)<0.00002)
 rve.log("ok")
"#,
    );
    world
        .set_exact_local_position(
            world.handle("road").unwrap(),
            engine_scene::WorldPosition::from_meters([10_000_000.01, 0., 0.]).unwrap(),
        )
        .unwrap();
    assert_eq!(messages(&mut world, &mut host), ["ok"]);
    assert!((points(&world, "groove")[0].edges[0].to_meters()[0] - 10_000_000.02).abs() < 0.00004);
}
