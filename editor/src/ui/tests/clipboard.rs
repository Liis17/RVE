//! Cut, Copy и Paste объектов: горячие клавиши и меню Edit с подменным буфером обмена.

use super::*;
use crate::clipboard::{self as commands, TextClipboard};
use crate::state::Action;
use engine_scene::SceneDocument;

#[derive(Default)]
struct FakeClipboard {
    text: String,
    broken: bool,
}

impl TextClipboard for FakeClipboard {
    fn text(&mut self) -> Result<String, String> {
        Ok(self.text.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        if self.broken {
            return Err("clipboard is busy".to_owned());
        }
        self.text = text.to_owned();
        Ok(())
    }
}

/// Выполняет команды из очереди, как `EditorApp::run_actions`; возвращает их число.
fn run_queued(harness: &mut Harness, clipboard: &mut FakeClipboard) -> usize {
    let actions = std::mem::take(&mut harness.state.actions);
    for action in &actions {
        let Action::Clipboard(command) = action else {
            panic!("unexpected action {action:?}");
        };
        commands::run(&mut harness.state, *command, clipboard);
    }
    actions.len()
}

fn hotkey(harness: &mut Harness, clipboard: &mut FakeClipboard, event: Event) -> usize {
    harness.shortcuts(vec![event], Modifiers::NONE);
    run_queued(harness, clipboard)
}

fn objects(document: &SceneDocument) -> String {
    format!("{:?} {:?}", document.objects, document.instances)
}

fn paste() -> Event {
    Event::Paste("text of the event is not used".to_owned())
}

fn parent_and_child(harness: &mut Harness) -> (String, String) {
    let scene = harness.scene_mut();
    let parent = scene.create_object(&NewObject::Empty, None).unwrap();
    let child = scene
        .create_object(&NewObject::Empty, Some(&parent))
        .unwrap();
    scene.select(Some(&child));
    scene.add_to_selection(&parent);
    (parent, child)
}

#[test]
fn copy_keeps_objects_and_paste_inserts_them() {
    let mut harness = Harness::new();
    let mut clipboard = FakeClipboard::default();
    harness.scene_mut().select(Some("camera"));
    hotkey(&mut harness, &mut clipboard, Event::Copy);
    assert_eq!(harness.scene().document().objects.len(), 2);

    hotkey(&mut harness, &mut clipboard, paste());
    let scene = harness.scene();
    assert_eq!(scene.document().objects.len(), 3);
    let pasted = scene.selection().unwrap();
    assert_ne!(pasted, "camera");
    assert!(scene.object(pasted).unwrap().camera.is_some());

    // Чужой текст объектов не создаёт и ошибкой не считается.
    clipboard.text = "hello".to_owned();
    hotkey(&mut harness, &mut clipboard, paste());
    assert_eq!(harness.scene().document().objects.len(), 3);
    assert_eq!(harness.state.log.entries().count(), 0);
}

#[test]
fn cut_removes_the_subtree_as_one_undo_step_and_can_be_pasted_back() {
    let mut harness = Harness::new();
    let mut clipboard = FakeClipboard::default();
    let (parent, child) = parent_and_child(&mut harness);
    let before = harness.scene().document().clone();

    hotkey(&mut harness, &mut clipboard, Event::Cut);
    assert!(harness.scene().object(&parent).is_none());
    assert!(harness.scene().object(&child).is_none());
    assert!(harness.scene_mut().undo());
    assert_eq!(objects(harness.scene().document()), objects(&before));
    assert!(harness.scene_mut().redo());

    hotkey(&mut harness, &mut clipboard, paste());
    let scene = harness.scene();
    assert_eq!(scene.document().objects.len(), before.objects.len());
    assert_eq!(scene.selected_ids(), [parent.as_str()]);
    assert_eq!(
        scene.object(&child).unwrap().parent.as_deref(),
        Some(parent.as_str())
    );
}

#[test]
fn cut_deletes_nothing_when_the_clipboard_rejects_the_copy() {
    let mut harness = Harness::new();
    let mut clipboard = FakeClipboard {
        broken: true,
        ..FakeClipboard::default()
    };
    parent_and_child(&mut harness);
    let before = harness.scene().document().clone();
    hotkey(&mut harness, &mut clipboard, Event::Cut);
    assert_eq!(objects(harness.scene().document()), objects(&before));
    assert_eq!(harness.state.log.entries().count(), 1);
}

#[test]
fn cut_refuses_a_subtree_with_a_prefab_instance_that_the_copy_would_lose() {
    let mut harness = Harness::new();
    let mut clipboard = FakeClipboard::default();
    let scene = harness.scene_mut();
    scene
        .set_prefab_loader(std::rc::Rc::new(|path| {
            SceneDocument::parse_prefab(
                format!("/{}", path.as_str()),
                "[[objects]]\nid = \"box\"\n",
            )
        }))
        .unwrap();
    let parent = scene.create_object(&NewObject::Empty, None).unwrap();
    let prefab = VirtualPath::parse("/box.rveprefab").unwrap();
    scene
        .create_object(&NewObject::Prefab(prefab, [0.0; 3].into()), Some(&parent))
        .unwrap();
    scene.select(Some(&parent));
    let before = scene.document().clone();
    hotkey(&mut harness, &mut clipboard, Event::Cut);
    assert_eq!(objects(harness.scene().document()), objects(&before));
    assert!(clipboard.text.is_empty());
    assert_eq!(harness.state.log.entries().count(), 1);
}

#[test]
fn play_blocks_cut_and_paste_but_not_copy() {
    let mut harness = Harness::new();
    let mut clipboard = FakeClipboard::default();
    harness.scene_mut().select(Some("camera"));
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    hotkey(&mut harness, &mut clipboard, Event::Cut);
    assert!(clipboard.text.is_empty());
    hotkey(&mut harness, &mut clipboard, Event::Copy);
    assert!(!clipboard.text.is_empty());
    hotkey(&mut harness, &mut clipboard, paste());
    assert_eq!(objects(harness.scene().document()), objects(&document));
    harness.state.clipboard_has_objects = true;
    assert!(!commands::can_cut(&harness.state));
    assert!(commands::can_copy(&harness.state));
    assert!(!commands::can_paste(&harness.state));
}

#[test]
fn text_field_takes_clipboard_events_instead_of_the_scene() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    let id = egui::Id::new("focused_text");
    let mut text = "abc".to_owned();
    let mut copied = Vec::new();
    for events in [
        Vec::new(),
        vec![key_with(egui::Key::A, Modifiers::COMMAND)],
        vec![Event::Copy],
        vec![Event::Cut],
        vec![Event::Paste("new".to_owned())],
    ] {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| {
            toolbar::handle_shortcuts(ui.ctx(), state);
            ui.add(egui::TextEdit::singleline(&mut text).id(id));
            ui.ctx().memory_mut(|memory| memory.request_focus(id));
        });
        output.textures_delta.clear();
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(copy) = command {
                copied.push(copy.clone());
            }
        }
        assert!(harness.state.actions.is_empty());
    }
    assert_eq!(copied, ["abc", "abc"]);
    assert_eq!(text, "new");
}

fn menu_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut dock = default_layout();
    let mut output = harness
        .ctx
        .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
    output.textures_delta.clear();
    output.shapes
}

fn menu_click(harness: &mut Harness, text: &str) {
    let shapes = menu_frame(harness, Vec::new());
    let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
    menu_frame(harness, vec![Event::PointerMoved(at)]);
    menu_frame(harness, vec![button(at, PointerButton::Primary, true)]);
    menu_frame(harness, vec![button(at, PointerButton::Primary, false)]);
}

#[test]
fn edit_menu_runs_the_same_commands_and_checks_selection_and_clipboard() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut clipboard = FakeClipboard {
        text: "hello".to_owned(),
        ..FakeClipboard::default()
    };

    // Без выделения и объектов в буфере пункты неактивны; буфер проверяется при открытии.
    menu_click(&mut harness, "Edit");
    let shapes = menu_frame(&mut harness, Vec::new());
    for shortcut in ["X", "C", "V"] {
        let label = harness.ctx.format_shortcut(&egui::KeyboardShortcut::new(
            Modifiers::COMMAND,
            egui::Key::from_name(shortcut).unwrap(),
        ));
        assert!(find_text(&shapes, &label).is_some(), "{label} not shown");
    }
    assert_eq!(run_queued(&mut harness, &mut clipboard), 1);
    for item in ["Cut", "Copy", "Paste"] {
        menu_click(&mut harness, item);
        assert_eq!(run_queued(&mut harness, &mut clipboard), 0, "{item}");
        // Щелчок закрывает меню; следующее открытие снова проверяет буфер один раз.
        menu_click(&mut harness, "Edit");
        assert_eq!(run_queued(&mut harness, &mut clipboard), 1, "{item}");
    }
    menu_click(&mut harness, "Edit");

    let (parent, _) = parent_and_child(&mut harness);
    menu_click(&mut harness, "Edit");
    run_queued(&mut harness, &mut clipboard);
    menu_click(&mut harness, "Cut");
    run_queued(&mut harness, &mut clipboard);
    assert!(harness.scene().object(&parent).is_none());

    menu_click(&mut harness, "Edit");
    run_queued(&mut harness, &mut clipboard);
    menu_click(&mut harness, "Paste");
    run_queued(&mut harness, &mut clipboard);
    assert!(harness.scene().object(&parent).is_some());
}
