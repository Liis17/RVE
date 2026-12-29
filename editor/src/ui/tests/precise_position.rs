//! Ввод Position в Inspector: точные метры, неизменные оси и сохранение через настоящие поля egui.
use super::*;
use engine_scene::{ScenePosition, WorldPosition};

fn meters(value: [f64; 3]) -> ScenePosition {
    WorldPosition::from_meters(value).unwrap().into()
}

fn harness_at(position: ScenePosition) -> (Harness, String) {
    let mut h = Harness::new();
    let scene = h.scene_mut();
    let id = scene.create_object(&NewObject::Empty, None).unwrap();
    let mut transform = scene.object(&id).unwrap().transform;
    transform.position = position;
    scene.set_transform(&id, transform, None).unwrap();
    scene.select(Some(id.as_str()));
    (h, id)
}

fn position(h: &Harness, id: &str) -> ScenePosition {
    h.scene().object(id).unwrap().transform.position
}

/// Текст и центр поля оси в строке Position.
fn field(h: &mut Harness, axis: usize) -> (String, Pos2) {
    row_field(h, "Position", axis)
}

fn row_field(h: &mut Harness, label: &str, axis: usize) -> (String, Pos2) {
    inspector_frame(h, Vec::new());
    let texts = inspector_frame(h, Vec::new());
    let row = texts.iter().position(|(text, _)| text == label).unwrap();
    // За подписью строки идут буквы осей, за каждой — число и необязательный суффикс.
    let letter = row
        + texts[row..]
            .iter()
            .position(|(text, _)| text == ["X", "Y", "Z"][axis])
            .unwrap();
    texts[letter + 1].clone()
}

fn focus(h: &mut Harness, at: Pos2) {
    inspector_frame(h, vec![Event::PointerMoved(at)]);
    inspector_frame(h, vec![button(at, PointerButton::Primary, true)]);
    inspector_frame(h, vec![button(at, PointerButton::Primary, false)]);
    inspector_frame(h, Vec::new());
}

/// Печатает по символу, как человек: значение применяется на каждом нажатии.
fn type_axis(h: &mut Harness, axis: usize, text: &str) {
    let (_, at) = field(h, axis);
    focus(h, at);
    for character in text.chars() {
        inspector_frame(h, vec![Event::Text(character.to_string())]);
    }
    inspector_frame(h, vec![key(egui::Key::Enter)]);
    inspector_frame(h, Vec::new());
}

#[test]
fn typed_meters_become_canonical_parts_without_an_f32_step() {
    for (text, value, needs_parts) in [
        ("100.1", 100.1, false),
        ("2000.25", 2000.25, false),
        ("600.1", 600.1, true),
        ("1000.01", 1000.01, true),
        ("1234.56", 1234.56, true),
        ("10000000.01", 10_000_000.01, true),
        ("-10000000.01", -10_000_000.01, true),
    ] {
        let (mut h, id) = harness_at(ScenePosition::ZERO);
        type_axis(&mut h, 0, text);
        let typed = position(&h, &id);
        assert_eq!(typed, meters([value, 0.0, 0.0]), "{text}");
        assert_eq!(typed.needs_parts(), needs_parts, "{text}");
        let shown = field(&mut h, 0).0;
        assert_eq!(shown.parse::<f64>().unwrap(), value, "{text}: {shown}");
        assert!(h.scene_mut().undo());
        assert_eq!(
            position(&h, &id),
            ScenePosition::ZERO,
            "{text}: один шаг истории"
        );
    }
}

#[test]
fn a_whole_number_replaces_the_fraction_with_the_same_f32() {
    let precise = meters([10_000_000.01, 600.1, -1234.56]);
    let (mut h, id) = harness_at(precise);
    assert_eq!(precise.to_array()[0], 10_000_000.0);
    type_axis(&mut h, 0, "10000000");
    let typed = position(&h, &id);
    // Соседние оси сохраняют части, которых в f32 нет.
    assert_eq!(typed, meters([10_000_000.0, 600.1, -1234.56]));
    assert_ne!(typed, precise);
    assert!(h.scene_mut().undo());
    assert_eq!(position(&h, &id), precise);
    assert!(h.scene_mut().redo());
    assert_eq!(position(&h, &id), typed);
}

#[test]
fn editing_one_axis_keeps_the_extreme_sectors_of_the_others() {
    let edge = WorldPosition::from_parts([i32::MAX, 0, i32::MIN], [512f32.next_down(), 1.0, 0.01])
        .unwrap();
    let (mut h, id) = harness_at(edge.into());
    type_axis(&mut h, 1, "7.5");
    let expected =
        WorldPosition::from_parts([i32::MAX, 0, i32::MIN], [512f32.next_down(), 7.5, 0.01])
            .unwrap();
    assert_eq!(position(&h, &id).exact(), Some(expected));
}

#[test]
fn leaving_an_untouched_or_invalid_field_does_not_change_the_position() {
    for start in [
        // Значение старого файла показывается как 600.10, но остаётся исходным f32.
        ScenePosition::from([600.1, 0.123_456_7, 0.0]),
        meters([10_000_000.01, 0.0, 0.0]),
    ] {
        let (mut h, id) = harness_at(start);
        let revision = h.scene().revision();
        for axis in 0..3 {
            let (_, at) = field(&mut h, axis);
            focus(&mut h, at);
            inspector_frame(&mut h, vec![key(egui::Key::Tab)]);
            inspector_frame(&mut h, Vec::new());
            focus(&mut h, pos2(900.0, 700.0));
        }
        assert_eq!(position(&h, &id), start);
        assert_eq!(h.scene().revision(), revision);
    }

    let start = meters([10_000_000.01, 0.0, 0.0]);
    let (mut h, id) = harness_at(start);
    for (text, expected) in [
        ("nan", start),
        ("metres", start),
        ("1e300", start),
        ("25.5", meters([25.5, 0.0, 0.0])),
    ] {
        let (_, at) = field(&mut h, 0);
        focus(&mut h, at);
        // Вставка целиком: промежуточных валидных значений нет.
        inspector_frame(&mut h, vec![Event::Paste(text.to_owned())]);
        inspector_frame(&mut h, vec![key(egui::Key::Enter)]);
        inspector_frame(&mut h, Vec::new());
        assert_eq!(position(&h, &id), expected, "{text}");
    }
}

#[test]
fn rotation_edits_keep_the_precise_position() {
    let start = meters([10_000_003.01, 0.0, 600.1]);
    let (mut h, id) = harness_at(start);
    let (_, at) = row_field(&mut h, "Rotation", 1);
    focus(&mut h, at);
    inspector_frame(&mut h, vec![Event::Paste("45".to_owned())]);
    inspector_frame(&mut h, vec![key(egui::Key::Enter)]);
    let transform = h.scene().object(&id).unwrap().transform;
    assert_eq!(transform.rotation, [0.0, 45.0, 0.0]);
    assert_eq!(transform.position, start);
}

#[test]
fn precision_is_reported_once_per_opened_scene() {
    let warnings = |h: &mut Harness| {
        h.state.warn_scene_precision();
        h.state
            .log
            .entries()
            .filter(|entry| entry.level == crate::console::LogLevel::Warn)
            .count()
    };
    let (mut h, id) = harness_at([600.1, 0.0, 0.0].into());
    assert_eq!(warnings(&mut h), 0, "обычная сцена");
    type_axis(&mut h, 0, "600.1");
    assert_eq!(warnings(&mut h), 1);
    type_axis(&mut h, 1, "1234.56");
    assert!(h.scene_mut().undo());
    assert_eq!(warnings(&mut h), 1, "правки не повторяют предупреждение");

    let text = h.scene().document().to_toml().unwrap();
    assert!(text.contains("position_parts"), "{text}");
    let path = VirtualPath::parse("far.rvescene").unwrap();
    h.state.scene = Some(EditorScene::parse(path, &text, crate::scene_edit::no_prefabs()).unwrap());
    assert_eq!(position(&h, &id), meters([600.1, 0.0, 0.0]));
    assert_eq!(warnings(&mut h), 2, "открытие сцены с точными позициями");
    assert_eq!(warnings(&mut h), 2);
}
