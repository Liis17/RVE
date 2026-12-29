use super::*;
use crate::navigation::{NavFailure, Navigation};
use crate::npc::{NpcCommand, NpcResult, NpcState, NpcStatus};
use engine_nav::{
    NavConfig, NavFile, NavGraph, NavHeader, NavMap, NavMapOptions, NavRead, NavReader,
    TileGeometry, TileSource, bake_tiles, triangle_tiles,
};
use engine_scene::{SceneDocument, World, WorldPosition};
use glam::{DVec2, DVec3, Quat, Vec3};
use rve_sdk::navigation::{NavError, NavPathStatus};
use rve_sdk::{Context, Params, Script};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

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

struct Floor(Vec<[DVec3; 3]>, NavConfig);

impl TileSource for Floor {
    fn tiles(&self) -> Vec<[i64; 2]> {
        let tiles = |triangle| triangle_tiles(triangle, self.1, 16).unwrap();
        self.0.iter().flat_map(tiles).collect()
    }

    fn collect(&self, _: DVec2, _: DVec2, output: &mut TileGeometry) {
        output.surfaces.extend(&self.0);
    }
}

/// Файл сетки, плитки которого читаются только после `open`.
#[derive(Default)]
struct Gate {
    bytes: Vec<u8>,
    /// Конец плиток: заголовок и индекс читаются сразу.
    index: u64,
    state: Mutex<(bool, Vec<Waker>)>,
    reads: AtomicUsize,
}

impl Gate {
    fn open(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        state.1.drain(..).for_each(Waker::wake);
    }
}

struct Reader(Arc<Gate>);

impl NavReader for Reader {
    fn read(&self, range: Range<u64>) -> NavRead {
        let gate = self.0.clone();
        let tile = range.start >= NavHeader::SIZE as u64 && range.start < gate.index;
        gate.reads.fetch_add(usize::from(tile), Ordering::Relaxed);
        Box::pin(std::future::poll_fn(move |context| {
            let mut state = gate.state.lock().unwrap();
            if tile && !state.0 {
                state.1.push(context.waker().clone());
                return Poll::Pending;
            }
            Poll::Ready(Ok(
                gate.bytes[range.start as usize..range.end as usize].to_vec()
            ))
        }))
    }
}

/// Г-образный пол: от старта (1, 1) до цели (9, 9) прямого пути нет.
fn corner_file() -> Vec<u8> {
    corner_file_at(DVec3::ZERO)
}

fn corner_file_at(offset: DVec3) -> Vec<u8> {
    let rectangle = |x0: f64, x1: f64, z0: f64, z1: f64| {
        let corner = |x, z| offset + DVec3::new(x, 0.0, z);
        [
            [corner(x0, z0), corner(x1, z1), corner(x1, z0)],
            [corner(x0, z0), corner(x0, z1), corner(x1, z1)],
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
    let mut file = Cursor::new(Vec::new());
    bake_tiles(
        &Floor(triangles, config),
        config,
        [0; 32],
        &mut file,
        &|| false,
    )
    .unwrap();
    file.into_inner()
}

/// Та же сетка целиком в метрах `f32`.
fn corner_graph() -> Arc<NavGraph> {
    let mut input = Cursor::new(corner_file());
    let file = NavFile::read(&mut input).unwrap();
    let mesh = file.read_mesh(&mut input, DVec3::ZERO).unwrap();
    Arc::new(NavGraph::new(mesh))
}

/// Сетка целиком в памяти: запрос отвечает сразу.
fn corner_map() -> Arc<NavMap> {
    let (gate, map) = streamed_map(NavMapOptions::default(), true);
    assert!(gate.reads.load(Ordering::Relaxed) > 0 && !map.is_streaming());
    map
}

fn streamed_map(options: NavMapOptions, open: bool) -> (Arc<Gate>, Arc<NavMap>) {
    map_from_file(options, open, corner_file())
}

fn map_from_file(options: NavMapOptions, open: bool, bytes: Vec<u8>) -> (Arc<Gate>, Arc<NavMap>) {
    let header = NavHeader::parse(&bytes[..NavHeader::SIZE]).unwrap();
    let gate = Arc::new(Gate {
        index: header.index_range().start,
        bytes,
        state: Mutex::new((open, Vec::new())),
        reads: AtomicUsize::new(0),
    });
    let map = NavMap::open(Arc::new(Reader(gate.clone())), header, options).unwrap();
    (gate, Arc::new(map))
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
    let run = |world: &mut World, graph: Option<Arc<NavMap>>, prefix: &str| {
        let mut host = ScriptHost::load(world, "nav", &sources(), Some(&library)).unwrap();
        host.set_navigation_map(graph);
        host.start(world, ScriptTime::default());
        messages(&mut host, prefix)
    };

    let graph = corner_map();
    let lua = run(&mut world.clone(), Some(graph.clone()), "lua ");
    let rust = run(&mut world.clone(), Some(graph), "rust ");
    assert_eq!(lua[0], "created failed unavailable");
    assert_eq!(lua[1..], rust[..]);
    assert!(lua[1].starts_with("complete 1.000/0.000/1.000 "), "{lua:?}");
    assert!(lua[1].ends_with(" 9.000/0.000/9.000"), "{lua:?}");
    assert!(lua[1].split(' ').count() > 3, "{lua:?}");
    assert!(lua[2].starts_with("partial "), "{lua:?}");
    assert_eq!(lua[3], "failed start_off_mesh");

    // Прежний способ с целой сеткой в памяти даёт те же ответы.
    let graph = corner_graph();
    for (prefix, expected) in [("lua ", &lua), ("rust ", &rust)] {
        let mut world = world.clone();
        let mut host = ScriptHost::load(&world, "nav", &sources(), Some(&library)).unwrap();
        host.set_navigation(Some(graph.clone()));
        host.start(&mut world, ScriptTime::default());
        assert_eq!(&messages(&mut host, prefix), expected);
    }

    let without_mesh = run(&mut world, None, "rust ");
    assert_eq!(without_mesh, ["failed unavailable"; 3]);
}

#[test]
fn scene_switch_shows_the_old_mesh_to_on_destroy_and_the_new_one_to_on_start() {
    let mut current = world("nav.lua", "");
    let mut host = ScriptHost::load(&current, "old", &sources(), None).unwrap();
    host.set_navigation_map(Some(corner_map()));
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

    host.set_navigation_map(None);
    host.update(&mut current, 1.0 / 60.0, ScriptTime::default());
    let started = messages(&mut host, "lua ");
    assert_eq!(started[0], "created failed unavailable");
    assert_eq!(started[1..], ["failed unavailable"; 3]);
}

const WALKER: &str = r#"
local Script = {}
function Script:on_update()
  local path, reason = rve.nav.find_path({x=1, y=0, z=1}, {x=9, y=0, z=9})
  rve.log("walk " .. (path and path.status or reason))
end
function Script:on_destroy()
  local path, reason = rve.nav.find_path({x=1, y=0, z=1}, {x=9, y=0, z=9})
  rve.log("walk destroy " .. (path and path.status or reason))
end
return Script
"#;

const STREAMED: NavMapOptions = NavMapOptions {
    cache_bytes: 1 << 20,
    preload: false,
};

fn npc_scene() -> (World, ObjectHandle, ObjectHandle) {
    let world = world(
        "nav.lua",
        r#"
[[objects]]
id="guard"
[objects.transform]
position=[1.0,0.9,1.0]
[objects.character_controller]
[objects.npc_controller]
[[objects]]
id="target"
[objects.transform]
position=[1.1,0.9,1.0]
[objects.character_controller]
"#,
    );
    let guard = world.handle("guard").unwrap();
    let target = world.handle("target").unwrap();
    (world, guard, target)
}

#[test]
fn npc_chase_keeps_precise_positions_and_direction_on_a_far_map() {
    let (mut world, guard, target) = npc_scene();
    let offset = DVec3::new(1e7, 0., -1e7);
    let position =
        |x, z| WorldPosition::from_meters((offset + DVec3::new(x, 0.9, z)).to_array()).unwrap();
    world
        .set_exact_root_pose(guard, position(1.125, 0.875), Quat::IDENTITY)
        .unwrap();
    world
        .set_exact_root_pose(target, position(3.375, 1.375), Quat::IDENTITY)
        .unwrap();
    let (_, map) = map_from_file(NavMapOptions::default(), true, corner_file_at(offset));
    let nav = Navigation::Map(map);
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    state.replace(NpcCommand::Chase(target)).unwrap();
    let step = state.tick(&world, &physics, Some(&nav), guard, 0.1);
    // При округлении обеих позиций до f32 разность по Z стала бы нулём.
    assert!((step.direction - Vec3::new(2.25, 0., 0.5).normalize_or_zero()).length() < 0.0001);
    world
        .set_exact_root_pose(guard, position(3.25, 1.375), Quat::IDENTITY)
        .unwrap();
    assert_eq!(
        state.tick(&world, &physics, Some(&nav), guard, 0.1).event,
        Some(NpcResult::Arrived)
    );
}

#[test]
fn npc_chase_polls_one_request_while_both_objects_move_and_skips_stale_arrival() {
    let (mut world, guard, target) = npc_scene();
    let (gate, map) = streamed_map(STREAMED, false);
    let nav = Navigation::Map(map.clone());
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    state.replace(NpcCommand::Chase(target)).unwrap();
    let tick = |s: &mut NpcState, w: &World| s.tick(w, &physics, Some(&nav), guard, 0.5);
    for i in 0..5 {
        let x = i as f32;
        world
            .set_root_pose(guard, Vec3::new(1.0 + x * 0.05, 0.9, 1.), Quat::IDENTITY)
            .unwrap();
        world
            .set_root_pose(target, Vec3::new(1.1 + x, 0.9, 1.), Quat::IDENTITY)
            .unwrap();
        let step = tick(&mut state, &world);
        assert_eq!((step.direction, step.event), (Vec3::ZERO, None));
        assert_eq!(state.status(), NpcStatus::Waiting);
    }
    assert_eq!(map.stats().pending, 1);
    gate.open();
    let deadline = Instant::now() + Duration::from_secs(20);
    while map.stats().pending > 0 {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(tick(&mut state, &world).event, None);
    assert_eq!(tick(&mut state, &world).direction, Vec3::X);
}

#[test]
fn npc_chase_rechecks_reach_after_a_small_move_during_loading() {
    let (mut world, guard, target) = npc_scene();
    let (gate, map) = streamed_map(STREAMED, false);
    let nav = Navigation::Map(map);
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    state.replace(NpcCommand::Chase(target)).unwrap();
    let tick = |s: &mut NpcState, w: &World| s.tick(w, &physics, Some(&nav), guard, 0.05);
    let place = |w: &mut World, x| {
        w.set_root_pose(target, Vec3::new(x, 0.9, 1.), Quat::IDENTITY)
            .unwrap();
    };
    // Радиус двух капсул с допуском 0,9 м. Смещение меньше порога перепланирования.
    place(&mut world, 1.88);
    assert_eq!(tick(&mut state, &world).event, None);
    assert_eq!(state.status(), NpcStatus::Waiting);
    place(&mut world, 1.94);
    gate.open();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let step = tick(&mut state, &world);
        assert_eq!(step.event, None);
        assert_ne!(state.status(), NpcStatus::InReach);
        if step.direction == Vec3::X {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    world
        .set_root_pose(guard, Vec3::new(1.08, 0.9, 1.), Quat::IDENTITY)
        .unwrap();
    assert_eq!(tick(&mut state, &world).event, Some(NpcResult::Arrived));
    assert_eq!(tick(&mut state, &world).event, None);
}

#[test]
fn npc_fails_on_permanent_tile_read_error() {
    let (world, guard, target) = npc_scene();
    let mut bytes = corner_file();
    bytes[NavHeader::SIZE] ^= 1;
    let (_, map) = map_from_file(STREAMED, true, bytes);
    let nav = Navigation::Map(map);
    let physics = PhysicsScriptState::default();
    let mut state = NpcState::default();
    state.replace(NpcCommand::Chase(target)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let step = state.tick(&world, &physics, Some(&nav), guard, 0.1);
        if let Some(event) = step.event {
            assert_eq!(event, NpcResult::Failed(NavFailure::Unavailable));
            break;
        }
        assert_eq!(state.status(), NpcStatus::Waiting);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn walk_until(host: &mut ScriptHost, world: &mut World, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        host.update(world, 1.0 / 60.0, ScriptTime::default());
        let answers = messages(host, "walk ");
        if answers.iter().any(|answer| answer == expected) {
            return;
        }
        assert_eq!(answers, ["unavailable"]);
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn scripts_keep_running_while_a_tile_is_read_and_share_one_search() {
    let mut world = world("nav.lua", "[[objects.lite_scripts]]\npath='/nav.lua'\n");
    let sources = [("nav.lua".to_owned(), WALKER.to_owned())].into();
    let mut host = ScriptHost::load(&world, "nav", &sources, None).unwrap();
    let (gate, map) = streamed_map(STREAMED, false);
    host.set_navigation_map(Some(map.clone()));
    host.start(&mut world, ScriptTime::default());
    // Чтение стоит, а кадры идут: оба скрипта каждый раз получают отказ без ожидания.
    for _ in 0..50 {
        host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
        assert_eq!(messages(&mut host, "walk "), ["unavailable"; 2]);
    }
    assert_eq!(map.stats().pending, 1);
    gate.open();
    let deadline = Instant::now() + Duration::from_secs(20);
    while map.stats().pending > 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let expansions = map.stats().expansions;
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(messages(&mut host, "walk "), ["complete"; 2]);
    assert_eq!(map.stats().expansions, expansions);
    assert_eq!(gate.reads.load(Ordering::Relaxed), 1);
}

#[test]
fn a_rejected_switch_keeps_the_pending_search_and_a_successful_one_drops_it() {
    let sources: BTreeMap<_, _> = [("nav.lua".to_owned(), WALKER.to_owned())].into();
    let mut current = world("nav.lua", "");
    let mut host = ScriptHost::load(&current, "same", &sources, None).unwrap();
    let (gate, map) = streamed_map(STREAMED, false);
    host.set_navigation_map(Some(map.clone()));
    host.start(&mut current, ScriptTime::default());
    host.update(&mut current, 1.0 / 60.0, ScriptTime::default());
    assert_eq!(messages(&mut host, "walk "), ["unavailable"]);

    let broken = world(
        "nav.lua",
        "[[objects]]\nid='bad'\n[[objects.heavy_scripts]]\nname='Missing'\n",
    );
    let time = ScriptTime::default();
    host.replace_scene(&mut current, broken, &sources, "same", time)
        .unwrap_err();
    assert_eq!(map.stats().pending, 1);
    gate.open();
    walk_until(&mut host, &mut current, "complete");

    // Та же сцена открывается заново: прежний поиск не успел и не отвечает новой загрузке.
    let (old_gate, old) = streamed_map(STREAMED, false);
    host.set_navigation_map(Some(old.clone()));
    host.update(&mut current, 1.0 / 60.0, time);
    assert_eq!(messages(&mut host, "walk "), ["unavailable"]);
    host.replace_scene(&mut current, world("nav.lua", ""), &sources, "same", time)
        .unwrap();
    assert_eq!(messages(&mut host, "walk "), ["destroy unavailable"]);
    let (new_gate, new) = streamed_map(STREAMED, false);
    host.set_navigation_map(Some(new.clone()));
    let released = Arc::downgrade(&old);
    drop(old);
    assert!(released.upgrade().is_none());
    old_gate.open();
    host.update(&mut current, 1.0 / 60.0, time);
    assert_eq!(messages(&mut host, "walk "), ["unavailable"]);
    new_gate.open();
    walk_until(&mut host, &mut current, "complete");
}

struct FarNav;
impl Script for FarNav {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let from = [10_000_001.01, 0., -9_999_998.99];
        let to = [10_000_009.01, 0., -9_999_990.99];
        let result = ctx.navigation().find_path64(from, to);
        match result {
            Ok(path) => {
                assert_eq!(path.status, NavPathStatus::Complete);
                assert!(path.points.len() > 2);
                for (a, b) in [(&path.points[0], from), (path.points.last().unwrap(), to)] {
                    assert!(
                        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.00004),
                        "{a:?} {b:?}"
                    );
                }
                ctx.log_info("nav64 rust");
            }
            Err(NavError::Unavailable) => ctx.log_info("nav64 unavailable"),
            Err(e) => panic!("{e:?}"),
        }
    }
}

#[test]
fn far_nav64_keeps_all_world_points_and_never_promotes_a_float_graph() {
    fn factory(_: &Params) -> Result<Box<dyn Script>, String> {
        Ok(Box::new(FarNav))
    }
    let module = rve_sdk::script_module! {"FarNav"=>factory};
    // SAFETY: the SDK module table lives for the entire test process.
    let library = unsafe { crate::ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let script = r#"
local S={}
function S:on_start()
 local path,reason=rve.nav.find_path64({x=10000001.01,y=0,z=-9999998.99},{x=10000009.01,y=0,z=-9999990.99})
 if not path then rve.log("nav64 "..reason) return end
 assert(path.status=="complete" and #path.points>2)
 assert(math.abs(path.points[1].x-10000001.01)<0.00004)
 assert(math.abs(path.points[#path.points].z+9999990.99)<0.00004)
 rve.log("nav64 lua")
end
return S
"#;
    for tiled in [false, true] {
        let mut world = world(
            "nav.lua",
            "[[objects]]\nid='rust'\n[[objects.heavy_scripts]]\nname='FarNav'\n",
        );
        let mut host = ScriptHost::load(
            &world,
            "nav",
            &BTreeMap::from([("nav.lua".to_owned(), script.to_owned())]),
            Some(&library),
        )
        .unwrap();
        if tiled {
            let bytes = corner_file_at(DVec3::new(1e7, 0., -1e7));
            host.set_navigation_map(Some(map_from_file(NavMapOptions::default(), true, bytes).1));
        } else {
            host.set_navigation(Some(corner_graph()));
        }
        host.start(&mut world, ScriptTime::default());
        let mut events = messages(&mut host, "nav64 ");
        events.sort();
        assert_eq!(
            events,
            if tiled {
                ["lua", "rust"]
            } else {
                ["unavailable"; 2]
            }
        );
    }
}

#[test]
fn nav64_retries_streamed_points_and_rejects_small_buffers_without_writing() {
    let mut world = world("nav.lua", "");
    let walker = r#"
local S={}
function S:on_update()
 local path,reason=rve.nav.find_path64({x=10000001.01,y=0,z=-9999998.99},{x=10000009.01,y=0,z=-9999990.99})
 if path then
  assert(math.abs(path.points[1].x-10000001.01)<0.00004)
  assert(math.abs(path.points[#path.points].z+9999990.99)<0.00004)
 end
 rve.log("walk "..(path and path.status or reason))
end
return S"#;
    let mut host = ScriptHost::load(
        &world,
        "nav",
        &BTreeMap::from([("nav.lua".to_owned(), walker.to_owned())]),
        None,
    )
    .unwrap();
    let (gate, map) = map_from_file(STREAMED, false, corner_file_at(DVec3::new(1e7, 0., -1e7)));
    host.set_navigation_map(Some(map.clone()));
    host.update(&mut world, 1. / 60., ScriptTime::default());
    assert_eq!(messages(&mut host, "walk "), ["unavailable"]);
    assert_eq!(map.stats().pending, 1);
    gate.open();
    walk_until(&mut host, &mut world, "complete");

    let mut call = crate::abi_host::AbiCallContext::new(
        0,
        &mut host.transaction,
        &EventQueue::default(),
        "nav",
    );
    let abi = call.host(ScriptTime::default());
    let query = abi.nav_find_path64.unwrap();
    let from = [10_000_001.01, 0., -9_999_998.99];
    let to = [10_000_009.01, 0., -9_999_990.99];
    let mut out = [[9.; 3]; 256];
    let mut count = 77;
    // SAFETY: both input points and the full output buffer live through both synchronous calls.
    unsafe {
        assert_eq!(
            query(abi.ctx, &from, &to, out.as_mut_ptr(), 1, &mut count),
            rve_sdk::abi::RVE_NAV_PATH_TOO_LONG
        );
        assert_eq!(count, 77);
        assert_eq!(out, [[9.; 3]; 256]);
        assert_eq!(
            query(abi.ctx, &from, &to, out.as_mut_ptr(), 256, &mut count),
            rve_sdk::abi::RVE_NAV_COMPLETE
        );
    }
    assert!(count > 2);
    assert!((out[count as usize - 1][2] - to[2]).abs() < 0.00004);
}
