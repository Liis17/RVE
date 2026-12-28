//! Сплайны в скриптах: один сценарий на Lua и Rust, откат, состояние внутри вызова и ошибки.

use super::*;
use engine_scene::{SceneDocument, SplineKind, World};
use rve_sdk::{Context, Params, Script, Spline, SplineError, SplinePoint, SplineSample};
use std::collections::BTreeMap;

const SCENE: &str = r#"
[[assets]]
path = "/driver.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "parent"
[objects.transform]
position = [1.0, 2.0, 3.0]
rotation = [10.0, 40.0, 0.0]
scale = [3.0, 0.5, 1.0]
[[objects]]
id = "path"
parent = "parent"
[objects.spline]
[[objects.spline.points]]
position = [0.0, 0.0, 0.0]
[[objects.spline.points]]
position = [1.0, 0.0, 0.5]
[[objects.spline.points]]
position = [2.0, 4.0, 0.0]
[[objects]]
id = "bare"
[[objects]]
id = "driver"
"#;

const LUA_SCRIPT: &str = "[[objects.lite_scripts]]\npath = \"/driver.lua\"\n";

fn load_lua(body: &str) -> (World, ScriptHost) {
    let source =
        format!("local Script = {{}}\nfunction Script:on_update()\n{body}\nend\nreturn Script\n");
    let document = SceneDocument::parse("test.rvescene", &format!("{SCENE}{LUA_SCRIPT}")).unwrap();
    let world = World::from_document(&document).unwrap();
    let sources = BTreeMap::from([("driver.lua".to_owned(), source)]);
    let host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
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

const PARITY: &str = r#"
  local path = rve.find("path")
  local function show(label, sample)
    rve.log(string.format("%s %.5f/%.5f/%.5f %.5f/%.5f/%.5f %.5f %.5f", label,
      sample.position.x, sample.position.y, sample.position.z,
      sample.tangent.x, sample.tangent.y, sample.tangent.z, sample.t, sample.distance))
  end
  local function probe(label)
    rve.log(string.format("%s length %.5f", label, path:spline_length()))
    for _, value in ipairs({-0.5, 0, 0.3, 1, 1.25}) do
      show(label, path:spline_sample(value))
      show(label, path:spline_sample_distance(value * 4))
    end
  end
  probe("scene")
  path:spline_insert_point({position = {x=3, y=1, z=1}})
  path:spline_insert_point({position = {x=0.5, y=1, z=0}, in_tangent = {x=0, y=-1, z=0}}, 2)
  path:spline_set_point(1, {position = {x=-1, y=0, z=0}, out_tangent = {x=0, y=2, z=0}})
  path:spline_remove_point(3)
  probe("edited")
  local spline = path:get_spline()
  rve.log(spline.kind .. " " .. tostring(spline.closed) .. " " .. #spline.points)
  spline.kind = "bezier"
  spline.closed = true
  path:set_spline(spline)
  probe("bezier")
"#;

struct ParityProbe;

impl Script for ParityProbe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let path = ctx.find("path").unwrap();
        let v = rve_sdk::Vec3::new;
        let show = |ctx: &mut Context<'_>, label: &str, sample: SplineSample| {
            let (p, d) = (sample.position, sample.tangent);
            ctx.log_info(format!(
                "{label} {:.5}/{:.5}/{:.5} {:.5}/{:.5}/{:.5} {:.5} {:.5}",
                p.x, p.y, p.z, d.x, d.y, d.z, sample.t, sample.distance
            ));
        };
        let probe = |ctx: &mut Context<'_>, label: &str| {
            let length = path.spline_length(ctx).unwrap().unwrap();
            ctx.log_info(format!("{label} length {length:.5}"));
            for value in [-0.5, 0.0, 0.3, 1.0, 1.25] {
                let sample = path.sample_spline(ctx, value).unwrap().unwrap();
                show(ctx, label, sample);
                let sample = path.sample_spline_distance(ctx, value * 4.0);
                show(ctx, label, sample.unwrap().unwrap());
            }
        };
        probe(ctx, "scene");
        let last = SplinePoint::new(v(3.0, 1.0, 1.0));
        path.insert_spline_point(ctx, 3, last).unwrap();
        let mut inserted = SplinePoint::new(v(0.5, 1.0, 0.0));
        inserted.in_tangent = v(0.0, -1.0, 0.0);
        path.insert_spline_point(ctx, 1, inserted).unwrap();
        let mut first = SplinePoint::new(v(-1.0, 0.0, 0.0));
        first.out_tangent = v(0.0, 2.0, 0.0);
        path.set_spline_point(ctx, 0, first).unwrap();
        path.remove_spline_point(ctx, 2).unwrap();
        probe(ctx, "edited");
        let mut spline = path.spline(ctx).unwrap().unwrap();
        assert_eq!(spline.points[0], first);
        assert_eq!(spline.points[1], inserted);
        assert_eq!(spline.kind, rve_sdk::SplineKind::CatmullRom);
        ctx.log_info(format!(
            "catmull_rom {} {}",
            spline.closed,
            spline.points.len()
        ));
        spline.kind = rve_sdk::SplineKind::Bezier;
        spline.closed = true;
        path.set_spline(ctx, &spline).unwrap();
        assert_eq!(path.spline(ctx), Ok(Some(spline)));
        probe(ctx, "bezier");
    }
}

/// Отказы SDK: вызов возвращает ошибку и ничего не меняет.
struct RejectProbe;

impl Script for RejectProbe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let path = ctx.find("path").unwrap();
        let bare = ctx.find("bare").unwrap();
        let before = path.spline(ctx).unwrap().unwrap();
        let point = SplinePoint::default();
        let broken = SplinePoint::new(rve_sdk::Vec3::new(f32::NAN, 0.0, 0.0));
        let rejected = Err(SplineError::Rejected);
        assert_eq!(path.insert_spline_point(ctx, 4, point), rejected);
        assert_eq!(path.insert_spline_point(ctx, 0, broken), rejected);
        assert_eq!(path.set_spline_point(ctx, 3, point), rejected);
        assert_eq!(path.remove_spline_point(ctx, 3), rejected);
        assert_eq!(bare.insert_spline_point(ctx, 0, point), rejected);
        let long = Spline {
            points: vec![point; 1025],
            ..Spline::default()
        };
        assert_eq!(path.set_spline(ctx, &long), rejected);
        assert_eq!(
            path.sample_spline(ctx, f32::NAN),
            Err(SplineError::Rejected)
        );
        assert_eq!(
            path.sample_spline_distance(ctx, f32::INFINITY),
            Err(SplineError::Rejected)
        );
        assert_eq!(path.spline(ctx), Ok(Some(before)));
        assert_eq!(bare.spline(ctx), Ok(None));
        assert_eq!(bare.spline_length(ctx), Ok(None));
        assert_eq!(bare.sample_spline(ctx, 0.0), Ok(None));
        bare.remove_spline(ctx).unwrap();
        bare.set_spline(ctx, &Spline::default()).unwrap();
        assert_eq!(bare.spline(ctx), Ok(Some(Spline::default())));
        assert_eq!(bare.sample_spline_distance(ctx, 0.0), Ok(None));
        ctx.log_info("done");
    }
}

fn parity(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(ParityProbe))
}

fn reject(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(RejectProbe))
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

#[test]
fn lua_and_rust_read_and_edit_the_same_curve() {
    let (mut lua_world, mut lua_host) = load_lua(PARITY);
    let lua = messages(&mut lua_world, &mut lua_host);
    let (mut rust_world, mut rust_host) = load_rust("Parity");
    let rust = messages(&mut rust_world, &mut rust_host);
    assert_eq!(lua.len(), 34);
    assert_eq!(lua, rust);

    let path = lua_world.handle("path").unwrap();
    let spline = lua_world.spline(path).unwrap();
    assert_eq!(spline.kind, SplineKind::Bezier);
    assert!(spline.closed);
    assert_eq!(spline.points.len(), 4);
    assert_eq!(rust_world.spline(path), Some(spline));
}

#[test]
fn rust_calls_reject_invalid_input_without_changes() {
    let (mut world, mut host) = load_rust("Reject");
    assert_eq!(messages(&mut world, &mut host), ["done"]);
    let bare = world.handle("bare").unwrap();
    assert!(world.spline(bare).unwrap().points.is_empty());
}

#[test]
fn lua_errors_name_the_problem_and_change_nothing() {
    let (mut world, mut host) = load_lua(
        r#"
  local path, bare = rve.find("path"), rve.find("bare")
  local point = {position = {x=0, y=0, z=0}}
  local many = {}
  for index = 1, 1025 do many[index] = point end
  local cases = {
    {"out of range", function() path:spline_insert_point(point, 5) end},
    {"out of range", function() path:spline_set_point(4, point) end},
    {"out of range", function() path:spline_remove_point(4) end},
    {"integer index from 1", function() path:spline_remove_point(0) end},
    {"integer index from 1", function() path:spline_remove_point(1.5) end},
    {"integer index from 1", function() path:spline_remove_point() end},
    {"expects a point table", function() path:spline_insert_point(3) end},
    {"needs a position", function() path:spline_insert_point({}) end},
    {"unknown field \"x\"", function() path:spline_insert_point({x=1}) end},
    {"finite", function() path:spline_set_point(1, {position = {x=0/0, y=0, z=0}}) end},
    {"no spline", function() bare:spline_insert_point(point) end},
    {"expects a table", function() path:set_spline(3) end},
    {"kind must be", function() path:set_spline({kind = "nurbs"}) end},
    {"must be a boolean", function() path:set_spline({closed = 1}) end},
    {"must be a list", function() path:set_spline({points = 1}) end},
    {"points[2]", function() path:set_spline({points = {point, 5}}) end},
    {"points[2]", function() path:set_spline({points = {point, {position = {x=1}}}}) end},
    {"more than 1024", function() path:set_spline({points = many}) end},
    {"expects a number", function() path:spline_sample("start") end},
    {"must be finite", function() path:spline_sample(0/0) end},
    {"must be finite", function() path:spline_sample_distance(math.huge) end},
  }
  for index, case in ipairs(cases) do
    local ok, message = pcall(case[2])
    assert(not ok, "accepted " .. index)
    assert(tostring(message):find(case[1], 1, true), index .. ": " .. tostring(message))
  end
  assert(#path:get_spline().points == 3)
  assert(bare:get_spline() == nil)
  assert(bare:spline_length() == nil)
  assert(bare:spline_sample(0) == nil)
  assert(bare:remove_spline())
  rve.log("done")
"#,
    );
    assert_eq!(messages(&mut world, &mut host), ["done"]);
}

#[test]
fn a_failed_callback_rolls_back_every_spline_edit() {
    let (mut world, mut host) = load_lua(
        r#"
  local path, bare = rve.find("path"), rve.find("bare")
  path:spline_remove_point(1)
  path:set_spline({kind = "linear"})
  bare:set_spline({points = {{position = {x=1, y=2, z=3}}}})
  error("stop")
"#,
    );
    let before = world.spline(world.handle("path").unwrap()).cloned();
    let events = run(&mut world, &mut host);
    assert!(events.iter().any(|(_, message)| message.contains("stop")));
    assert_eq!(world.spline(world.handle("path").unwrap()).cloned(), before);
    assert!(world.spline(world.handle("bare").unwrap()).is_none());
}

#[test]
fn edits_in_one_call_accumulate_and_the_matrix_waits_for_the_commit() {
    let (mut world, mut host) = load_lua(
        r#"
  local path, bare = rve.find("path"), rve.find("bare")
  if not self.done then
    self.done = true
    assert(bare:set_spline({kind = "linear"}))
    assert(#bare:get_spline().points == 0)
    assert(bare:spline_sample(0) == nil)
    for x = 0, 2 do assert(bare:spline_insert_point({position = {x=x, y=0, z=0}})) end
    assert(math.abs(bare:spline_length() - 2) < 1e-6)
    assert(bare:set_parent(path))
    assert(path:remove_spline())
    assert(path:get_spline() == nil)
    bare:set_world_position({x=10, y=0, z=0})
    assert(math.abs(bare:spline_sample(0).position.x) < 1e-6)
  else
    assert(path:get_spline() == nil)
    rve.log(string.format("%.3f", bare:spline_sample(0).position.x))
  end
"#,
    );
    assert!(messages(&mut world, &mut host).is_empty());
    let bare = world.handle("bare").unwrap();
    assert_eq!(world.spline(bare).unwrap().points.len(), 3);
    assert_eq!(world.object(bare).unwrap().parent, world.handle("path"));
    assert_eq!(messages(&mut world, &mut host), ["10.000"]);
}

#[test]
fn a_non_finite_world_curve_is_a_call_error() {
    let (mut world, mut host) = load_lua(
        r#"
  local path = rve.find("path")
  path:set_spline({points = {{position = {x=3e38, y=0, z=0}}, {position = {x=-3e38, y=0, z=0}}}})
  for _, name in ipairs({"spline_length", "spline_sample", "spline_sample_distance"}) do
    local ok, message = pcall(function() return path[name](path, 0) end)
    assert(not ok and tostring(message):find("finite world position", 1, true))
  end
  rve.log("done")
"#,
    );
    assert_eq!(messages(&mut world, &mut host), ["done"]);
}

#[test]
fn spawned_and_dead_objects_have_no_spline_access() {
    let (mut world, mut host) = load_lua(
        r#"
  if not self.bare then
    self.bare = rve.find("bare")
    rve.destroy(self.bare)
  else
    assert(self.bare:get_spline() == nil)
    assert(self.bare:set_spline({}) == false)
    assert(self.bare:spline_insert_point({position = {x=0, y=0, z=0}}) == false)
    assert(self.bare:spline_length() == nil)
    rve.log("done")
  end
"#,
    );
    messages(&mut world, &mut host);
    assert!(
        messages(&mut world, &mut host)
            .iter()
            .any(|message| message == "done")
    );
}

/// Примеры публичной документации выполняются как есть.
#[test]
fn documented_lua_examples_run() {
    let page = include_str!("../../../../engine-docs/scripting/lua/splines.md");
    let examples = page
        .split("```lua")
        .skip(1)
        .map(|block| block.split("```").next().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(examples.len(), 2);
    for (index, source) in examples.into_iter().enumerate() {
        let scene = format!("{SCENE}{LUA_SCRIPT}").replace("id = \"path\"", "id = \"loop\"");
        let document = SceneDocument::parse("test.rvescene", &scene).unwrap();
        let mut world = World::from_document(&document).unwrap();
        let sources = BTreeMap::from([("driver.lua".to_owned(), source)]);
        let mut host = ScriptHost::load(&world, "scene", &sources, None).unwrap();
        let mut log = messages(&mut world, &mut host);
        for _ in 0..30 {
            log.extend(messages(&mut world, &mut host));
        }
        let object = |id: &str| world.object_by_id(id).unwrap();
        if index == 0 {
            let path = object("loop");
            let start = world
                .current_world_matrix(path.handle)
                .unwrap()
                .transform_point3(glam::Vec3::ZERO);
            let driver = object("driver").transform;
            assert!(driver.position.distance(start) > 0.5);
            assert_ne!(driver.rotation_deg, glam::Vec3::ZERO);
        } else {
            assert_eq!(object("driver").spline.as_ref().unwrap().points.len(), 3);
            assert_eq!(log, ["Route length: 7.0"]);
        }
    }
}
