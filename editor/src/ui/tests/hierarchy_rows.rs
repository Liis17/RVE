//! Hierarchy на больших сценах: строятся только видимые строки, поведение прежнее.
use super::*;
use egui::FullOutput;
use std::fmt::Write;

/// `count` объектов `obj0…` с именами `Object 0…`; `parent` возвращает номер родителя.
fn harness(count: usize, parent: impl Fn(usize) -> Option<usize>) -> Harness {
    let mut text = String::new();
    for index in 0..count {
        writeln!(
            text,
            "[[objects]]\nid = \"obj{index}\"\nname = \"Object {index}\""
        )
        .unwrap();
        if let Some(parent) = parent(index) {
            writeln!(text, "parent = \"obj{parent}\"").unwrap();
        }
    }
    // Сцене нужна хотя бы одна камера.
    text.push_str("[[objects]]\nid = \"camera\"\nname = \"Camera\"\n[objects.camera]\n");
    let mut h = Harness::new();
    h.ctx = editor_context();
    h.state.scene = Some(EditorScene::recover(None, &text).unwrap());
    frame(&mut h, 400.0, vec![]);
    h
}

fn frame(h: &mut Harness, height: f32, events: Vec<Event>) -> FullOutput {
    let mut input = h.input(events);
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, height)));
    let mut out = h.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| hierarchy::show(ui, &mut h.state));
    });
    out.textures_delta.clear();
    out
}

fn labels(h: &mut Harness) -> Vec<(String, Pos2)> {
    texts(&frame(h, 400.0, vec![]).shapes)
}

fn is_painted(h: &mut Harness, label: &str) -> bool {
    labels(h).iter().any(|(text, _)| text == label)
}

/// Прокрутка колесом с курсором у левого края списка, вне контекстного меню.
fn scroll(h: &mut Harness, delta: egui::Vec2) {
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    };
    frame(h, 400.0, vec![Event::PointerMoved(pos2(5.0, 380.0))]);
    frame(h, 400.0, vec![wheel]);
    // Колесо сглаживается несколько кадров.
    for _ in 0..20 {
        frame(h, 400.0, vec![]);
    }
}

fn click(h: &mut Harness, label: &str, modifiers: Modifiers) {
    let at = position_of(&labels(h), label);
    let press = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    let changed = Event::ModifiersChanged(modifiers);
    frame(h, 400.0, vec![changed, Event::PointerMoved(at)]);
    frame(h, 400.0, vec![press(true)]);
    frame(h, 400.0, vec![press(false)]);
    frame(h, 400.0, vec![Event::ModifiersChanged(Modifiers::NONE)]);
}

/// Число построенных строк, включая построенные за экраном.
fn built_rows(count: usize, height: f32) -> usize {
    let mut h = harness(count, |_| None);
    h.ctx.enable_accesskit();
    let out = frame(&mut h, height, vec![]);
    let update = out.platform_output.accesskit_update.unwrap();
    update
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Object "))
        })
        .count()
}

#[test]
fn built_rows_depend_on_the_window_height_not_on_the_scene_size() {
    let small = built_rows(100, 400.0);
    assert!((10..=18).contains(&small), "{small}");
    assert_eq!(built_rows(3_000, 400.0), small);
    assert!(built_rows(3_000, 800.0) > small);
}

#[test]
fn shift_range_includes_rows_that_are_off_screen() {
    let mut h = harness(1_000, |_| None);
    click(&mut h, "Object 1", Modifiers::NONE);
    scroll(&mut h, vec2(0.0, -2_400.0));
    assert!(!is_painted(&mut h, "Object 1"));
    click(&mut h, "Object 105", Modifiers::SHIFT);
    let expected = (1..=105).map(|i| format!("obj{i}")).collect::<Vec<_>>();
    assert_eq!(h.scene().selected_ids(), expected);
    click(&mut h, "Object 104", Modifiers::CTRL);
    assert_eq!(h.scene().selected_ids().len(), 104);
    // Опорной стала строка 104; диапазон вверх заканчивается нажатой строкой.
    scroll(&mut h, vec2(0.0, 2_400.0));
    click(&mut h, "Object 3", Modifiers::SHIFT);
    assert_eq!(h.scene().selected_ids().len(), 102);
    assert_eq!(h.scene().selection(), Some("obj3"));
}

#[test]
fn collapsing_a_node_removes_its_rows_from_the_list_and_the_range() {
    let mut h = harness(6, |i| (i == 2 || i == 3).then(|| i - 1));
    let at = position_of(&labels(&mut h), "Object 1");
    let left = position_of(&labels(&mut h), "Object 0").x;
    // Дети сдвинуты вправо на отступ.
    assert!(position_of(&labels(&mut h), "Object 3").x > left + 20.0);
    let arrow = pos2(9.0, at.y);
    for event in [
        Event::PointerMoved(arrow),
        button(arrow, PointerButton::Primary, true),
        button(arrow, PointerButton::Primary, false),
    ] {
        frame(&mut h, 400.0, vec![event]);
    }
    assert!(!is_painted(&mut h, "Object 2"));
    assert!(!is_painted(&mut h, "Object 3"));
    click(&mut h, "Object 0", Modifiers::NONE);
    click(&mut h, "Object 4", Modifiers::SHIFT);
    assert_eq!(h.scene().selected_ids(), ["obj0", "obj1", "obj4"]);
}

#[test]
fn rename_scrolls_to_its_row_and_keeps_typing_after_the_row_leaves_the_screen() {
    let mut h = harness(1_000, |_| None);
    h.state
        .begin_hierarchy_rename("obj500".to_owned(), "Object 500".to_owned());
    for _ in 0..20 {
        frame(&mut h, 400.0, vec![]);
    }
    assert!(is_painted(&mut h, "Object 500"));
    scroll(&mut h, vec2(0.0, 4_800.0));
    assert!(!is_painted(&mut h, "Object 500"));
    frame(&mut h, 400.0, vec![Event::Text("!".to_owned())]);
    assert_eq!(
        h.state.hierarchy_rename,
        Some(("obj500".to_owned(), "Object 500!".to_owned()))
    );
    frame(&mut h, 400.0, vec![key(egui::Key::Enter)]);
    frame(&mut h, 400.0, vec![]);
    assert_eq!(h.state.hierarchy_rename, None);
    let name = h.scene().object("obj500").unwrap().name.clone();
    assert_eq!(name.as_deref(), Some("Object 500!"));
}

#[test]
fn dragged_row_can_leave_the_screen_before_the_drop() {
    let mut h = harness(100, |_| None);
    let rows = labels(&mut h);
    let from = position_of(&rows, "Object 10");
    let to = position_of(&rows, "Object 0");
    for event in [
        Event::PointerMoved(from),
        button(from, PointerButton::Primary, true),
        Event::PointerMoved(from - vec2(0.0, 40.0)),
    ] {
        frame(&mut h, 400.0, vec![event]);
    }
    // Панель стала ниже: перетаскиваемая строка за экраном и больше не строится.
    frame(&mut h, 150.0, vec![Event::PointerMoved(to)]);
    frame(&mut h, 150.0, vec![]);
    frame(
        &mut h,
        150.0,
        vec![button(to, PointerButton::Primary, false)],
    );
    let parent = h.scene().object("obj10").unwrap().parent.clone();
    assert_eq!(parent.as_deref(), Some("obj0"));
}

#[test]
fn context_menu_stays_open_when_its_row_is_scrolled_away() {
    let mut h = harness(1_000, |_| None);
    let at = position_of(&labels(&mut h), "Object 1");
    for event in [
        Event::PointerMoved(at),
        button(at, PointerButton::Secondary, true),
        button(at, PointerButton::Secondary, false),
    ] {
        frame(&mut h, 400.0, vec![event]);
    }
    assert!(is_painted(&mut h, "Duplicate"));
    scroll(&mut h, vec2(0.0, -4_800.0));
    let labels = labels(&mut h);
    assert!(!labels.iter().any(|(text, _)| text == "Object 1"));
    let delete = position_of(&labels, "Delete");
    for event in [
        Event::PointerMoved(delete),
        button(delete, PointerButton::Primary, true),
        button(delete, PointerButton::Primary, false),
    ] {
        frame(&mut h, 400.0, vec![event]);
    }
    assert!(h.scene().object("obj1").is_none());
}

#[test]
fn horizontal_scroll_does_not_jump_when_the_widest_row_leaves_the_screen() {
    let mut h = harness(1_000, |_| None);
    let long = "Very long object name ".repeat(6);
    h.scene_mut()
        .edit_object("obj2", None, |object| {
            object.name = Some(long);
            Ok(())
        })
        .unwrap();
    let start = position_of(&labels(&mut h), "Object 1").x;
    scroll(&mut h, vec2(-40.0, 0.0));
    let scrolled = position_of(&labels(&mut h), "Object 1").x;
    assert!((start - scrolled - 40.0).abs() < 1.0, "{start} {scrolled}");
    scroll(&mut h, vec2(0.0, -120.0));
    let before = position_of(&labels(&mut h), "Object 10").x;
    scroll(&mut h, vec2(0.0, -120.0));
    assert_eq!(position_of(&labels(&mut h), "Object 11").x, before);
}
