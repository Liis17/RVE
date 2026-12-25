use super::*;
use engine_nav::{NavConfig, NavGraph, Triangle, bake_navmesh};
use engine_scene::{SceneDocument, World};
use glam::Vec3;
use rve_sdk::navigation::{NavError, NavPathStatus};
use rve_sdk::{Context, Params, Script};
use std::collections::BTreeMap;

const LUA: &str = r#"
local function query(from_x, to_x)
  local path, reason = rve.nav.find_path({x=from_x, y=0, z=1}, {x=to_x, y=0, z=9})
  if not path then return "failed " .. reason end
  local text = path.status
  for _, point in ipairs(path.points) do
    text = text .. string.format(" %.3f/%.3f/%.3f", point.x, point.y, point.z)
  end
  return text
end
local created = query(1, 9)
local Script = {}
function Script:on_start()
  rve.log("lua created " .. created)
  for _, goal in ipairs({9, 30}) do rve.log("lua " .. query(1, goal)) end
  rve.log("lua " .. query(-20, 9))
  assert(not pcall(rve.nav.find_path, {x=0/0, y=0, z=0}, {x=0, y=0, z=0}))
  assert(not pcall(rve.nav.find_path, {x=0, y=0, z=0}))
end
function Script:on_destroy()
  rve.log("lua destroy " .. query(1, 9))
end
return Script
"#;

struct NavProbe;

fn query(ctx: &Context<'_>, from_x: f32, to_x: f32) -> String {
    let from = rve_sdk::Vec3::new(from_x, 0.0, 1.0);
    let to = rve_sdk::Vec3::new(to_x, 0.0, 9.0);
    match ctx.navigation().find_path(from, to) {
        Ok(path) => {
            let mut text = match path.status {
                NavPathStatus::Complete => "complete".to_owned(),
                NavPathStatus::Partial => "partial".to_owned(),
            };
            for point in path.points {
                text += &format!(" {:.3}/{:.3}/{:.3}", point.x, point.y, point.z);
            }
            text
        }
        Err(NavError::Unavailable) => "failed unavailable".to_owned(),
        Err(NavError::StartOffMesh) => "failed start_off_mesh".to_owned(),
        Err(error) => format!("failed {error:?}"),
    }
}

impl Script for NavProbe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        for (from, to) in [(1.0, 9.0), (1.0, 30.0), (-20.0, 9.0)] {
            let text = query(ctx, from, to);
            ctx.log_info(format!("rust {text}"));
        }
        let origin = rve_sdk::Vec3::ZERO;
        let invalid = rve_sdk::Vec3::new(f32::NAN, 0.0, 0.0);
        assert_eq!(
            ctx.navigation().find_path(origin, invalid),
            Err(NavError::InvalidPoint)
        );
        assert_eq!(
            ctx.navigation().find_path(invalid, origin),
            Err(NavError::InvalidPoint)
        );
    }
}

fn nav_probe(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(NavProbe))
}

/// Г-образный пол: от старта (1, 1) до цели (9, 9) прямого пути нет.
fn corner_graph() -> Arc<NavGraph> {
    let rectangle = |x0: f32, x1: f32, z0: f32, z1: f32| {
        let corner = |x, z| Vec3::new(x, 0.0, z);
        [
            Triangle::new(corner(x0, z0), corner(x1, z1), corner(x1, z0)),
            Triangle::new(corner(x0, z0), corner(x0, z1), corner(x1, z1)),
        ]
    };
    let triangles = [
        rectangle(0.0, 10.0, 0.0, 2.0),
        rectangle(8.0, 10.0, 0.0, 10.0),
    ]
    .concat();
    let config = NavConfig {
        agent_radius: 0.0,
        ..NavConfig::default()
    };
    Arc::new(NavGraph::new(
        bake_navmesh(&triangles, &[], config).unwrap(),
    ))
}

fn world(script: &str, objects: &str) -> World {
    let source = format!(
        "[[assets]]\npath='/{script}'\n[[objects]]\nid='camera'\n[objects.camera]\n\
         [[objects]]\nid='lua'\n[[objects.lite_scripts]]\npath='/{script}'\n{objects}"
    );
    World::from_document(&SceneDocument::parse("nav.rvescene", &source).unwrap()).unwrap()
}

fn sources() -> BTreeMap<String, String> {
    ["nav.lua", "next.lua"]
        .map(|path| (path.to_owned(), LUA.to_owned()))
        .into()
}

fn messages(host: &mut ScriptHost, prefix: &str) -> Vec<String> {
    host.drain_events()
        .into_iter()
        .map(|event| {
            assert_ne!(event.level, ScriptEventLevel::Error, "{}", event.message);
            event.message
        })
        .filter_map(|message| message.strip_prefix(prefix).map(str::to_owned))
        .collect()
}

#[test]
fn lua_and_rust_queries_return_the_same_paths_and_failures() {
    let module = rve_sdk::script_module! { "NavProbe" => nav_probe };
    // SAFETY: the SDK macro returns an immutable process-lifetime table.
    let library = unsafe { crate::ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let mut world = world(
        "nav.lua",
        "[[objects]]\nid='rust'\n[[objects.heavy_scripts]]\nname='NavProbe'\n",
    );
    let run = |world: &mut World, graph: Option<Arc<NavGraph>>, prefix: &str| {
        let mut host = ScriptHost::load(world, "nav", &sources(), Some(&library)).unwrap();
        host.set_navigation(graph);
        host.start(world, ScriptTime::default());
        messages(&mut host, prefix)
    };

    let graph = corner_graph();
    let lua = run(&mut world.clone(), Some(graph.clone()), "lua ");
    let rust = run(&mut world.clone(), Some(graph), "rust ");
    assert_eq!(lua[0], "created failed unavailable");
    assert_eq!(lua[1..], rust[..]);
    assert!(lua[1].starts_with("complete 1.000/0.000/1.000 "), "{lua:?}");
    assert!(lua[1].ends_with(" 9.000/0.000/9.000"), "{lua:?}");
    assert!(lua[1].split(' ').count() > 3, "{lua:?}");
    assert!(lua[2].starts_with("partial "), "{lua:?}");
    assert_eq!(lua[3], "failed start_off_mesh");

    let without_mesh = run(&mut world, None, "rust ");
    assert_eq!(without_mesh, ["failed unavailable"; 3]);
}

#[test]
fn scene_switch_shows_the_old_mesh_to_on_destroy_and_the_new_one_to_on_start() {
    let mut current = world("nav.lua", "");
    let mut host = ScriptHost::load(&current, "old", &sources(), None).unwrap();
    host.set_navigation(Some(corner_graph()));
    host.start(&mut current, ScriptTime::default());
    messages(&mut host, "");

    let unregistered = world(
        "nav.lua",
        "[[objects]]\nid='bad'\n[[objects.heavy_scripts]]\nname='Missing'\n",
    );
    host.replace_scene(
        &mut current,
        unregistered,
        &sources(),
        "bad",
        ScriptTime::default(),
    )
    .unwrap_err();

    host.replace_scene(
        &mut current,
        // Класс этого скрипта компилируется при замене, пока действует прежняя сетка.
        world("next.lua", ""),
        &sources(),
        "next",
        ScriptTime::default(),
    )
    .unwrap();
    let destroyed = messages(&mut host, "lua destroy ");
    assert_eq!(destroyed.len(), 1);
    assert!(destroyed[0].starts_with("complete "), "{destroyed:?}");

    host.set_navigation(None);
    host.update(&mut current, 1.0 / 60.0, ScriptTime::default());
    let started = messages(&mut host, "lua ");
    assert_eq!(started[0], "created failed unavailable");
    assert_eq!(started[1..], ["failed unavailable"; 3]);
}
