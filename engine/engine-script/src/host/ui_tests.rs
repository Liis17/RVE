use super::ScriptHost;
use crate::lifecycle::{PrefabCatalog, PrefabKind, PrefabSpec};
use crate::ui::owner_key;
use crate::{ScriptEventLevel, ScriptLoadOptions, ScriptTime};
use engine_files::VirtualPath;
use engine_gui::document::UiDocument;
use engine_gui::events::{UiEvent, UiEventKind, UiValue};
use engine_gui::input::UiInput;
use engine_gui::system::{UiCanvasHandle, UiElementHandle};
use engine_scene::{PrefabTemplate, SceneDocument, SpawnOptions, World};
use epaint::Vec2;
use std::collections::BTreeMap;
use std::sync::Arc;

const MENU: &str = r#"
[[elements]]
id = "label"
text = { string = "Hi" }

[[elements]]
id = "volume"
slider = { min = 0.0, max = 10.0, value = 2.0 }

[[elements]]
id = "mode"
dropdown = { options = ["a", "b"], selected = 0 }

[[elements]]
id = "go"
button = {}
"#;

const PREFAB: &str = "prefabs/popup.rveprefab";
const PREFAB_TEXT: &str = "[[assets]]\npath = \"/ui/menu.rveui\"\n[[assets]]\npath = \"/popup.lua\"\n\
[[objects]]\nid = \"root\"\n[objects.ui_canvas]\ndocument = \"/ui/menu.rveui\"\n\
[[objects.lite_scripts]]\npath = \"/popup.lua\"\n";

const POPUP_LUA: &str = r#"
local Popup = {}
function Popup:on_start()
  self.extra = rve.ui.open("ui/menu.rveui")
end
return Popup
"#;

fn scene(objects: &str, scripts: &[&str]) -> World {
    let mut source = String::from("[[assets]]\npath = \"/ui/menu.rveui\"\n");
    for script in scripts {
        source.push_str(&format!("[[assets]]\npath = \"/{script}\"\n"));
    }
    source.push_str(objects);
    source.push_str("\n[[objects]]\nid = \"__test_camera\"\n[objects.camera]\n\n");
    World::from_document(&SceneDocument::parse("test.rvescene", &source).unwrap()).unwrap()
}

/// Объект сцены с канвасом `menu.rveui` и одним lite-скриптом.
fn canvas_object(id: &str, script: &str) -> String {
    format!(
        "[[objects]]\nid = \"{id}\"\n[objects.ui_canvas]\ndocument = \"/ui/menu.rveui\"\n\
         [[objects.lite_scripts]]\npath = \"/{script}\"\n"
    )
}

fn sources(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(path, source)| ((*path).to_owned(), (*source).to_owned()))
        .collect()
}

fn load(world: &World, entries: &[(&str, &str)]) -> ScriptHost {
    let mut host = ScriptHost::load(world, "scene", &sources(entries), None).unwrap();
    register_menu(&mut host);
    host
}

fn register_menu(host: &mut ScriptHost) {
    host.register_ui_document(
        VirtualPath::parse("ui/menu.rveui").unwrap(),
        Arc::new(UiDocument::parse("ui/menu.rveui", MENU).unwrap()),
    );
}

fn messages(host: &mut ScriptHost) -> Vec<String> {
    host.drain_events()
        .into_iter()
        .map(|event| event.message)
        .collect()
}

fn component(host: &ScriptHost, world: &World, id: &str) -> UiCanvasHandle {
    let object = world.handle(id).unwrap();
    *host
        .ui
        .borrow()
        .component_canvases
        .get(&owner_key(object))
        .unwrap()
}

fn element(host: &ScriptHost, canvas: UiCanvasHandle, id: &str) -> UiElementHandle {
    host.ui().find(canvas, id).unwrap()
}

/// Все живые канвасы; индексы и поколения перебираются, потому что публичного списка нет.
fn open_canvases(host: &ScriptHost) -> Vec<UiCanvasHandle> {
    let ui = host.ui();
    (0..64)
        .flat_map(|index| (0..4).map(move |generation| UiCanvasHandle::from_raw(index, generation)))
        .filter(|canvas| ui.layer(*canvas).is_ok())
        .collect()
}

const LUA_CASE_SCENE_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_start()
  local canvas = rve.ui.canvas(self.object)
  rve.log_info("visible " .. tostring(canvas:visible()))
  canvas:find("label"):set_text("Hello")
  canvas:find("volume"):set_value(7)
  canvas:find("mode"):set_value(2)
  canvas:set_layer(5)
  rve.log_info("label " .. canvas:find("label"):get_text())
  rve.log_info("missing " .. tostring(canvas:find("nope")))
end
return Menu
"#;

#[test]
fn lua_ui_round_trip_reads_pending_writes_and_applies_them_at_commit() {
    let mut world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host = load(&world, &[("menu.lua", LUA_CASE_SCENE_SCRIPT)]);
    host.start(&mut world, ScriptTime::default());

    let events = messages(&mut host);
    assert!(events.contains(&"visible true".to_owned()), "{events:?}");
    assert!(events.contains(&"label Hello".to_owned()), "{events:?}");
    assert!(events.contains(&"missing nil".to_owned()), "{events:?}");

    let canvas = component(&host, &world, "menu");
    let label = element(&host, canvas, "label");
    assert_eq!(host.ui().text(label), Ok("Hello".to_owned()));
    let volume = element(&host, canvas, "volume");
    assert_eq!(host.ui().value(volume), Ok(Some(UiValue::Number(7.0))));
    let mode = element(&host, canvas, "mode");
    assert_eq!(host.ui().value(mode), Ok(Some(UiValue::Index(1))));
    assert_eq!(host.ui().layer(canvas), Ok(5));
}

const FAILING_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_update(dt)
  rve.ui.canvas(self.object):find("label"):set_text("changed")
  self.extra = rve.ui.open("ui/menu.rveui")
  error("callback failed")
end
return Menu
"#;

#[test]
fn failed_callback_rolls_back_ui_writes_and_script_opened_canvases() {
    let mut world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host = load(&world, &[("menu.lua", FAILING_SCRIPT)]);
    host.update(&mut world, 0.1, ScriptTime::default());

    let events = host.drain_events();
    assert!(events.iter().any(|event| {
        event.level == ScriptEventLevel::Error && event.message.contains("callback failed")
    }));
    let canvas = component(&host, &world, "menu");
    assert_eq!(
        host.ui().text(element(&host, canvas, "label")),
        Ok("Hi".to_owned())
    );
    assert_eq!(open_canvases(&host), vec![canvas]);
}

const CLOSE_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_update(dt)
  if self.canvas == nil then
    self.canvas = rve.ui.canvas(self.object)
    rve.ui.close(self.canvas)
    local ok = pcall(function() return self.canvas:visible() end)
    rve.log_info(ok and "readable in call" or "stale in call")
    return
  end
  local ok = pcall(function() return self.canvas:visible() end)
  rve.log_info(ok and "still open" or "closed after commit")
end
return Menu
"#;

#[test]
fn close_is_stale_inside_the_call_and_applied_at_commit() {
    let mut world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host = load(&world, &[("menu.lua", CLOSE_SCRIPT)]);
    host.start(&mut world, ScriptTime::default());
    let canvas = component(&host, &world, "menu");

    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(messages(&mut host).contains(&"stale in call".to_owned()));
    assert!(host.ui().layer(canvas).is_err());

    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(messages(&mut host).contains(&"closed after commit".to_owned()));
}

const UNREGISTERED_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_start()
  local ok, err = pcall(rve.ui.open, "ui/missing.rveui")
  rve.log_info(ok and "opened" or err)
  local canvas = rve.ui.canvas(self.object)
  local ok2, err2 = pcall(function() canvas:find("volume"):set_text("x") end)
  rve.log_info(ok2 and "written" or err2)
end
return Menu
"#;

#[test]
fn lua_ui_reports_unregistered_documents_and_unsupported_properties() {
    let mut world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host = load(&world, &[("menu.lua", UNREGISTERED_SCRIPT)]);
    host.start(&mut world, ScriptTime::default());
    let events = messages(&mut host);
    assert!(
        events
            .iter()
            .any(|event| event.contains("не зарегистрирован")),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| event.contains("не поддерживает свойство text")),
        "{events:?}"
    );
}

const LISTENER_SCRIPT: &str = r#"
local Listener = {}
function Listener:on_ui_event(event)
  rve.log_info("ui " .. self.object.id .. " " .. event.id .. " " .. event.kind .. " " .. tostring(event.value))
end
return Listener
"#;

#[test]
fn ui_events_reach_only_instances_of_the_canvas_owner() {
    let objects = format!(
        "{}{}",
        canvas_object("menu", "listener.lua"),
        "[[objects]]\nid = \"other\"\n[[objects.lite_scripts]]\npath = \"/listener.lua\"\n"
    );
    let mut world = scene(&objects, &["listener.lua"]);
    let mut host = load(&world, &[("listener.lua", LISTENER_SCRIPT)]);
    host.start(&mut world, ScriptTime::default());
    let canvas = component(&host, &world, "menu");
    let go = element(&host, canvas, "go");
    let volume = element(&host, canvas, "volume");

    host.queue_ui_events([
        UiEvent {
            canvas,
            element: go,
            kind: UiEventKind::Click,
            value: None,
        },
        UiEvent {
            canvas,
            element: volume,
            kind: UiEventKind::ValueChanged,
            value: Some(UiValue::Number(4.0)),
        },
    ]);
    host.update(&mut world, 0.1, ScriptTime::default());
    let events = messages(&mut host);
    assert!(
        events.contains(&"ui menu go click nil".to_owned()),
        "{events:?}"
    );
    assert!(
        events.contains(&"ui menu volume value_changed 4.0".to_owned()),
        "{events:?}"
    );
    assert!(
        events.iter().all(|event| !event.contains("ui other")),
        "{events:?}"
    );

    host.ui_mut().close(canvas).unwrap();
    host.queue_ui_events([UiEvent {
        canvas,
        element: go,
        kind: UiEventKind::Click,
        value: None,
    }]);
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(
        messages(&mut host)
            .iter()
            .all(|event| !event.starts_with("ui "))
    );
}

#[test]
fn ui_events_are_delivered_only_while_the_canvas_owner_is_running() {
    let mut world = scene(&canvas_object("menu", "listener.lua"), &["listener.lua"]);
    let mut host = load(&world, &[("listener.lua", LISTENER_SCRIPT)]);
    host.start(&mut world, ScriptTime::default());
    let owner = world.handle("menu").unwrap();
    let canvas = component(&host, &world, "menu");
    let go = element(&host, canvas, "go");
    let event = || UiEvent {
        canvas,
        element: go,
        kind: UiEventKind::Click,
        value: None,
    };

    world.set_active(owner, false).unwrap();
    host.update(&mut world, 0.1, ScriptTime::default());
    host.queue_ui_events([event()]);
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(
        messages(&mut host)
            .iter()
            .all(|message| !message.starts_with("ui ")),
        "an inactive canvas owner does not receive queued UI events"
    );

    world.set_active(owner, true).unwrap();
    host.queue_ui_events([event()]);
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(messages(&mut host).contains(&"ui menu go click nil".to_owned()));
}

#[test]
fn scene_canvases_open_before_on_start_with_component_visibility_and_layer() {
    let objects = "[[objects]]\nid = \"hud\"\n[objects.ui_canvas]\ndocument = \"/ui/menu.rveui\"\n\
         visible = false\nlayer = 9\n[[objects.lite_scripts]]\npath = \"/hud.lua\"\n\
         [[objects]]\nid = \"bad\"\n[objects.ui_canvas]\ndocument = \"/ui/missing.rveui\"\n";
    let source_assets = "[[assets]]\npath = \"/ui/missing.rveui\"\n";
    let mut world = scene(&format!("{source_assets}{objects}"), &["hud.lua"]);
    let mut host = load(
        &world,
        &[(
            "hud.lua",
            r#"
local Hud = {}
function Hud:on_start()
  local canvas = rve.ui.canvas(self.object)
  rve.log_info("start " .. tostring(canvas:visible()) .. " " .. canvas:layer())
end
return Hud
"#,
        )],
    );
    host.start(&mut world, ScriptTime::default());
    let events = messages(&mut host);
    assert!(events.contains(&"start false 9".to_owned()), "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| event.contains("не зарегистрирован")),
        "{events:?}"
    );
    let canvas = component(&host, &world, "hud");
    assert_eq!(host.ui().canvas_visible(canvas), Ok(false));
    assert_eq!(host.ui().layer(canvas), Ok(9));
    assert!(world.handle("bad").is_some());
    assert_eq!(open_canvases(&host), vec![canvas]);
}

/// Мир без объектов сцены и хост с зарегистрированным префабом `popup`; старт уже выполнен.
fn popup_host() -> (World, ScriptHost) {
    let mut world = scene("", &[]);
    let mut catalog = PrefabCatalog::default();
    catalog.insert(
        PREFAB,
        PrefabSpec {
            kind: PrefabKind::Fast,
            max_instances: None,
        },
    );
    let mut host = ScriptHost::load_with_options(
        &world,
        "scene",
        &sources(&[("popup.lua", POPUP_LUA)]),
        None,
        ScriptLoadOptions {
            prefabs: catalog,
            ..ScriptLoadOptions::default()
        },
    )
    .unwrap();
    register_menu(&mut host);
    let mut read = |_: &VirtualPath| -> Result<String, String> { Ok(PREFAB_TEXT.to_owned()) };
    let template =
        Arc::new(PrefabTemplate::load(&VirtualPath::parse(PREFAB).unwrap(), &mut read).unwrap());
    host.register_prefab(
        &world,
        PREFAB,
        template,
        &sources(&[("popup.lua", POPUP_LUA)]),
    )
    .unwrap();
    host.start(&mut world, ScriptTime::default());
    (world, host)
}

fn spawn(host: &mut ScriptHost, world: &mut World, id: &str) -> engine_scene::ObjectHandle {
    host.spawn_external(
        world,
        PREFAB,
        SpawnOptions {
            id: Some(id.to_owned()),
            ..SpawnOptions::default()
        },
    )
    .unwrap()
}

#[test]
fn spawned_object_canvas_opens_and_despawn_closes_it_with_script_opened_canvases() {
    let (mut world, mut host) = popup_host();
    let popup = spawn(&mut host, &mut world, "popup");
    // on_start спавненного объекта выполняется в следующем update.
    host.update(&mut world, 0.1, ScriptTime::default());
    let owner = owner_key(popup);
    let owned: Vec<_> = open_canvases(&host)
        .into_iter()
        .filter(|canvas| host.ui().owner(*canvas) == Ok(owner))
        .collect();
    assert_eq!(owned.len(), 2, "component canvas and script-opened canvas");

    assert!(host.despawn_external(&mut world, popup));
    assert!(open_canvases(&host).is_empty());
    for canvas in owned {
        assert!(host.ui().layer(canvas).is_err());
    }
}

#[test]
fn reverted_spawn_closes_its_canvases_and_reused_slot_does_not_see_them() {
    let (mut world, mut host) = popup_host();
    let first = spawn(&mut host, &mut world, "first");
    let old_canvas = component(&host, &world, "first");
    assert!(host.ui().layer(old_canvas).is_ok());

    host.revert_spawn(&mut world, first, "test rollback");
    assert!(host.ui().layer(old_canvas).is_err());
    assert!(open_canvases(&host).is_empty());

    let second = spawn(&mut host, &mut world, "second");
    let new_canvas = component(&host, &world, "second");
    assert_ne!(new_canvas, old_canvas);
    assert!(host.ui().layer(old_canvas).is_err());
    assert_eq!(host.ui().owner(new_canvas), Ok(owner_key(second)));
    assert_ne!(owner_key(first), owner_key(second));
}

const FORM: &str = r#"
[[assets]]
path = "/ui/icon.png"

[[elements]]
id = "name"
input_field = { text = "a" }

[[elements]]
id = "mode"
dropdown = { options = ["a", "b"] }

[[elements]]
id = "go"
button = {}
"#;

const FORM_SCRIPT: &str = r#"
local Form = {}
function Form:on_update(dt)
  local canvas = rve.ui.canvas(self.object)
  canvas:find("name"):set_text("zzz")
  canvas:find("mode"):set_value(2)
  canvas:find("go"):set_image("/ui/icon.png")
  error("callback failed")
end
return Form
"#;

#[test]
fn failed_callback_restores_empty_dropdown_button_image_and_input_text() {
    let objects = "[[assets]]\npath = \"/ui/form.rveui\"\n[[objects]]\nid = \"form\"\n\
        [objects.ui_canvas]\ndocument = \"/ui/form.rveui\"\n\
        [[objects.lite_scripts]]\npath = \"/form.lua\"\n";
    let mut world = scene(objects, &["form.lua"]);
    let mut host = load(&world, &[("form.lua", FORM_SCRIPT)]);
    host.register_ui_document(
        VirtualPath::parse("ui/form.rveui").unwrap(),
        Arc::new(UiDocument::parse("ui/form.rveui", FORM).unwrap()),
    );
    host.update(&mut world, 0.1, ScriptTime::default());

    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.level == ScriptEventLevel::Error)
    );
    let canvas = component(&host, &world, "form");
    assert_eq!(
        host.ui().value(element(&host, canvas, "mode")),
        Ok(None),
        "выбор dropdown без значения должен откатываться"
    );
    assert_eq!(
        host.ui().image(element(&host, canvas, "go")),
        Ok(None),
        "картинка кнопки без normal должна откатываться"
    );
    assert_eq!(
        host.ui().text(element(&host, canvas, "name")),
        Ok("a".to_owned())
    );
}

const FOCUSER_SCRIPT: &str = r#"
local Focuser = {}
function Focuser:on_update(dt)
  if not self.done then
    self.done = true
    rve.ui.canvas(self.object):find("go"):focus()
  end
end
function Focuser:on_ui_event(event)
  rve.log_info("ui " .. event.id .. " " .. event.kind)
end
return Focuser
"#;

#[test]
fn focus_in_callback_is_delivered_to_owner_on_next_update() {
    let mut world = scene(&canvas_object("menu", "focuser.lua"), &["focuser.lua"]);
    let mut host = load(&world, &[("focuser.lua", FOCUSER_SCRIPT)]);
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(
        messages(&mut host)
            .iter()
            .all(|event| !event.starts_with("ui ")),
        "событие не доставляется в том же update"
    );

    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(messages(&mut host).contains(&"ui go focus".to_owned()));
}

const CLOSER_SCRIPT: &str = r#"
local Closer = {}
function Closer:on_update(dt)
  local canvas = rve.ui.canvas(self.object)
  if not self.focused then
    self.focused = true
    canvas:find("go"):focus()
  elseif not self.closed then
    self.closed = true
    rve.ui.close(canvas)
  end
end
function Closer:on_ui_event(event)
  rve.log_info("ui " .. event.id .. " " .. event.kind)
end
return Closer
"#;

#[test]
fn close_in_callback_delivers_blur_to_owner_on_next_update() {
    let mut world = scene(&canvas_object("menu", "closer.lua"), &["closer.lua"]);
    let mut host = load(&world, &[("closer.lua", CLOSER_SCRIPT)]);
    host.update(&mut world, 0.1, ScriptTime::default());
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(
        open_canvases(&host).is_empty(),
        "канвас закрыт после commit"
    );
    assert!(messages(&mut host).contains(&"ui go focus".to_owned()));

    host.update(&mut world, 0.1, ScriptTime::default());
    let events = messages(&mut host);
    assert!(
        events.contains(&"ui go blur".to_owned()),
        "blur от закрытия доставляется владельцу: {events:?}"
    );
}

#[test]
fn demo_hud_script_updates_progress_and_status_from_ui_events() {
    let mut world = scene(&canvas_object("hud", "hud.lua"), &["hud.lua"]);
    let script = include_str!("../../../../examples/demo-game/Assets/scripts/hud.lua");
    let doc = include_str!("../../../../examples/demo-game/Assets/ui/hud.rveui");
    let mut host =
        ScriptHost::load(&world, "demo", &sources(&[("hud.lua", script)]), None).unwrap();
    host.register_ui_document(
        VirtualPath::parse("ui/menu.rveui").unwrap(),
        Arc::new(UiDocument::parse("hud", doc).unwrap()),
    );
    host.start(&mut world, ScriptTime::default());
    let canvas = component(&host, &world, "hud");
    let charge = element(&host, canvas, "charge");
    let fire = element(&host, canvas, "fire");
    host.queue_ui_events([
        UiEvent {
            canvas,
            element: charge,
            kind: UiEventKind::ValueChanged,
            value: Some(UiValue::Number(0.75)),
        },
        UiEvent {
            canvas,
            element: fire,
            kind: UiEventKind::Click,
            value: None,
        },
    ]);
    host.update(&mut world, 0.1, ScriptTime::default());
    assert_eq!(
        host.ui().value(element(&host, canvas, "progress")).unwrap(),
        Some(UiValue::Number(0.75))
    );
    assert_eq!(
        host.ui().text(element(&host, canvas, "status")).unwrap(),
        "Charge: 75%"
    );
    assert!(
        messages(&mut host)
            .iter()
            .any(|m| m == "HUD: fire button clicked")
    );
}

const LOCALIZED_MENU: &str = r#"
[[elements]]
id = "title"
text = { key = "menu.title" }
"#;

fn localization() -> engine_gui::strings::Localization {
    use engine_gui::strings::{Localization, StringTable};
    let table = |text: &str| StringTable::parse("strings.toml", text).unwrap();
    Localization::new(
        "en",
        BTreeMap::from([
            ("en".to_owned(), table("menu.title = \"Menu\"\n")),
            ("ru".to_owned(), table("menu.title = \"Меню\"\n")),
        ]),
    )
    .unwrap()
}

/// Хост со сценовым канвасом локализованного меню и таблицами строк `en`/`ru`.
fn localized_host(script: &str) -> (World, ScriptHost) {
    let world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host =
        ScriptHost::load(&world, "scene", &sources(&[("menu.lua", script)]), None).unwrap();
    host.register_ui_document(
        VirtualPath::parse("ui/menu.rveui").unwrap(),
        Arc::new(UiDocument::parse("ui/menu.rveui", LOCALIZED_MENU).unwrap()),
    );
    let ui = crate::PreparedUi {
        localization: Some(localization()),
        ..crate::PreparedUi::default()
    };
    crate::UiRegistry::default()
        .register(&mut host, &ui)
        .unwrap();
    (world, host)
}

fn title(host: &ScriptHost, world: &World) -> String {
    let canvas = component(host, world, "menu");
    host.ui().text(element(host, canvas, "title")).unwrap()
}

const LANGUAGE_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_start()
  rve.log_info("start " .. rve.ui.language())
  rve.ui.set_language("ru")
  rve.log_info("now " .. rve.ui.language() .. " " .. rve.ui.canvas(self.object):find("title"):get_text())
  local ok, message = pcall(rve.ui.set_language, "de")
  rve.log_info("unknown " .. tostring(ok) .. " " .. rve.ui.language())
  if not ok and string.find(tostring(message), "rve.ui.set_language", 1, true) then
    rve.log_info("error names the call")
  end
end
return Menu
"#;

#[test]
fn lua_switches_ui_language_and_rejects_unknown_language() {
    let (mut world, mut host) = localized_host(LANGUAGE_SCRIPT);
    host.start(&mut world, ScriptTime::default());
    let events = messages(&mut host);
    for expected in [
        "start en",
        "now ru Меню",
        "unknown false ru",
        "error names the call",
    ] {
        assert!(
            events.contains(&expected.to_owned()),
            "{expected}: {events:?}"
        );
    }
    assert_eq!(host.ui().language(), Some("ru"));
    assert_eq!(title(&host, &world), "Меню");
}

const FAILING_LANGUAGE_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_update(dt)
  rve.ui.set_language("ru")
  error("callback failed")
end
return Menu
"#;

#[test]
fn failed_callback_rolls_back_the_language_and_texts() {
    let (mut world, mut host) = localized_host(FAILING_LANGUAGE_SCRIPT);
    // Канвас, который вызов не трогал напрямую, тоже возвращается к прежнему языку.
    let other = host.ui_mut().open(
        Arc::new(UiDocument::parse("ui/menu.rveui", LOCALIZED_MENU).unwrap()),
        7,
    );
    host.update(&mut world, 0.1, ScriptTime::default());
    assert!(
        host.drain_events()
            .iter()
            .any(|event| event.message.contains("callback failed"))
    );
    assert_eq!(host.ui().language(), Some("en"));
    assert_eq!(title(&host, &world), "Menu");
    let other_title = host.ui().find(other, "title").unwrap();
    assert_eq!(host.ui().text(other_title), Ok("Menu".to_owned()));
}

const NO_TABLES_SCRIPT: &str = r#"
local Menu = {}
function Menu:on_start()
  rve.log_info("language " .. tostring(rve.ui.language()))
  local ok = pcall(rve.ui.set_language, "en")
  rve.log_info("set " .. tostring(ok))
  rve.log_info("title " .. rve.ui.canvas(self.object):find("title"):get_text())
end
return Menu
"#;

#[test]
fn without_string_tables_language_is_nil_and_keys_are_shown() {
    let mut world = scene(&canvas_object("menu", "menu.lua"), &["menu.lua"]);
    let mut host = ScriptHost::load(
        &world,
        "scene",
        &sources(&[("menu.lua", NO_TABLES_SCRIPT)]),
        None,
    )
    .unwrap();
    host.register_ui_document(
        VirtualPath::parse("ui/menu.rveui").unwrap(),
        Arc::new(UiDocument::parse("ui/menu.rveui", LOCALIZED_MENU).unwrap()),
    );
    host.start(&mut world, ScriptTime::default());
    let events = messages(&mut host);
    for expected in ["language nil", "set false", "title menu.title"] {
        assert!(
            events.contains(&expected.to_owned()),
            "{expected}: {events:?}"
        );
    }
}

const TOP_LEVEL_LANGUAGE_SCRIPT: &str = r#"
local ok = pcall(rve.ui.set_language, "ru")
rve.log_info("top-level " .. tostring(ok))
return {}
"#;

#[test]
fn language_change_is_rejected_outside_lifecycle_calls() {
    let (_world, mut host) = localized_host(TOP_LEVEL_LANGUAGE_SCRIPT);
    assert!(messages(&mut host).contains(&"top-level false".to_owned()));
    assert_eq!(host.ui().language(), Some("en"));
}

#[test]
fn later_ui_registration_without_tables_keeps_the_language() {
    let (mut world, mut host) = localized_host(LANGUAGE_SCRIPT);
    host.start(&mut world, ScriptTime::default());
    // UI сцены, загруженной позже, приходит без таблиц: язык и строки остаются.
    crate::UiRegistry::default()
        .register(&mut host, &crate::PreparedUi::default())
        .unwrap();
    assert_eq!(host.ui().language(), Some("ru"));
    assert_eq!(title(&host, &world), "Меню");
}

const PANEL_UI: &str = r#"
[[elements]]
id = "pause"
panel = { color = [10, 20, 30, 255] }
"#;

/// Скрипт меню закрывает свой канвас и просит сцену, как `menu.lua` игры.
const LEAVE_LUA: &str = r#"
local Menu = {}
function Menu:on_start()
  self.canvas = rve.ui.open("ui/panel.rveui")
end
function Menu:on_update(dt)
  rve.ui.close(self.canvas)
  rve.scene.load("next.rvescene")
end
return Menu
"#;

const HUD_LUA: &str = r#"
local Hud = {}
function Hud:on_start()
  rve.ui.open("ui/panel.rveui"):find("pause"):set_visible(false)
end
return Hud
"#;

#[test]
fn element_hidden_in_on_start_after_close_and_scene_switch_is_never_painted() {
    let object = |script: &str| {
        format!("[[objects]]\nid = \"ui\"\n[[objects.lite_scripts]]\npath = \"/{script}\"\n")
    };
    let sources = sources(&[("menu.lua", LEAVE_LUA), ("hud.lua", HUD_LUA)]);
    let mut world = scene(&object("menu.lua"), &["menu.lua"]);
    let mut host = ScriptHost::load(&world, "menu.rvescene", &sources, None).unwrap();
    host.set_enabled_scenes(&["next.rvescene".to_owned()])
        .unwrap();
    host.register_ui_document(
        VirtualPath::parse("ui/panel.rveui").unwrap(),
        Arc::new(UiDocument::parse("ui/panel.rveui", PANEL_UI).unwrap()),
    );
    // Порядок кадра игры: ввод UI, скрипты, отрисовка.
    let tick = |host: &mut ScriptHost| {
        host.ui_mut()
            .update(&UiInput::default(), 0.0, Vec2::new(640.0, 480.0));
    };
    let painted = |host: &mut ScriptHost| !host.ui_mut().paint().draw_list.vertices.is_empty();

    tick(&mut host);
    host.start(&mut world, ScriptTime::default());
    assert!(painted(&mut host), "канвас меню виден");
    tick(&mut host);
    host.update(&mut world, 0.016, ScriptTime::default());
    assert!(!painted(&mut host), "канвас меню закрыт");
    assert_eq!(host.take_scene_request().as_deref(), Some("next.rvescene"));

    let next = scene(&object("hud.lua"), &["hud.lua"]);
    host.replace_scene(
        &mut world,
        next,
        &sources,
        "next.rvescene",
        ScriptTime::default(),
    )
    .unwrap();
    for frame in 0..3 {
        tick(&mut host);
        host.update(&mut world, 0.016, ScriptTime::default());
        assert!(!painted(&mut host), "кадр {frame}: элемент скрыт");
    }
}
