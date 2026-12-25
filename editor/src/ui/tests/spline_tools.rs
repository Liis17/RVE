//! Режим Edit Points сплайна в панели Scene.

use super::*;
use crate::scene_edit::{Component, default_spline};
use crate::ui::scene_view::spline_tools::{self, Part};
use engine_scene::{SplineComponent, SplineKind, SplinePoint};

/// Сплайн в объекте с повёрнутым и неравномерно масштабированным родителем.
fn harness(spline: SplineComponent) -> (Harness, String) {
    let mut h = Harness::new();
    let scene = h.scene_mut();
    let parent = scene.create_object(&NewObject::Empty, None).unwrap();
    let mut transform = scene.object(&parent).unwrap().transform;
    transform.rotation = [0.0, 90.0, 0.0];
    transform.scale = [2.0, 1.0, 0.5];
    scene.set_transform(&parent, transform, None).unwrap();
    let id = scene
        .create_object(&NewObject::Empty, Some(&parent))
        .unwrap();
    scene.set_component(&id, Component::Spline(spline)).unwrap();
    scene.select(Some(&id));
    h.panel(Vec::new(), scene_view::show);
    spline_tools::toggle(&mut h.state);
    assert!(spline_tools::active(&mut h.state));
    (h, id)
}

fn spline(h: &Harness, id: &str) -> SplineComponent {
    h.scene().object(id).unwrap().spline.clone().unwrap()
}

fn selected(h: &Harness) -> Option<(usize, Part)> {
    h.state.spline_edit.as_ref().unwrap().selected
}

fn matrix(h: &mut Harness, id: &str) -> glam::Mat4 {
    let world = h.state.world_mut().unwrap();
    let handle = world.object_by_id(id).unwrap().handle;
    world.world_matrix(handle).unwrap()
}

fn on_screen(h: &Harness, point: Vec3) -> Pos2 {
    let [width, height] = h.state.scene_view.size;
    let rect = h.state.scene_view.rect.unwrap();
    let matrix = h.state.camera.camera().view_projection(width, height);
    let [u, v] = project_point(matrix, point).unwrap();
    rect.min + vec2(u * rect.width(), v * rect.height())
}

fn point_on_screen(h: &mut Harness, id: &str, local: [f32; 3]) -> Pos2 {
    let world = matrix(h, id).transform_point3(Vec3::from_array(local));
    on_screen(h, world)
}

/// Берёт мировую ось Y гизмо у точки `local` и тянет её на экранное смещение вверх.
fn drag_up(h: &mut Harness, id: &str, local: [f32; 3], modifiers: Modifiers) {
    let origin = matrix(h, id).transform_point3(Vec3::from_array(local));
    let length = origin.distance(h.state.camera.eye()) * 0.18;
    let from = on_screen(h, origin + Vec3::Y * length * 0.8);
    let to = from - vec2(0.0, 60.0);
    h.panel(
        vec![
            Event::ModifiersChanged(modifiers),
            Event::PointerMoved(from),
        ],
        scene_view::show,
    );
    h.panel(
        vec![button(from, PointerButton::Primary, true)],
        scene_view::show,
    );
    for step in 1..=4 {
        let at = from + (to - from) * (step as f32 / 4.0);
        h.panel(vec![Event::PointerMoved(at)], scene_view::show);
    }
    h.panel(
        vec![button(to, PointerButton::Primary, false)],
        scene_view::show,
    );
    h.panel(
        vec![Event::ModifiersChanged(Modifiers::NONE)],
        scene_view::show,
    );
}

fn close(left: [f32; 3], right: [f32; 3]) -> bool {
    Vec3::from_array(left).distance(Vec3::from_array(right)) < 1e-4
}

#[test]
fn dragging_a_point_under_a_transformed_parent_is_one_undo_step() {
    let (mut h, id) = harness(default_spline());
    let transform = h.scene().object(&id).unwrap().transform;
    let at = point_on_screen(&mut h, &id, [1.0, 0.0, 0.0]);
    h.click(at, scene_view::show);
    assert_eq!(selected(&h), Some((1, Part::Point)));

    drag_up(&mut h, &id, [1.0, 0.0, 0.0], Modifiers::NONE);
    let moved = spline(&h, &id);
    let [x, y, z] = moved.points[1].position;
    assert!(y > 0.1 && (x - 1.0).abs() < 1e-4 && z.abs() < 1e-4);
    assert_eq!(moved.points[0], default_spline().points[0]);
    assert_eq!(h.scene().object(&id).unwrap().transform, transform);
    assert_eq!(h.scene().selection(), Some(id.as_str()));
    assert_eq!(selected(&h), Some((1, Part::Point)));

    assert!(h.scene_mut().undo());
    assert_eq!(spline(&h, &id), default_spline());

    // Привязка считает шаг в мировых метрах.
    h.state.snap.enabled = true;
    h.panel(Vec::new(), scene_view::show);
    drag_up(&mut h, &id, [1.0, 0.0, 0.0], Modifiers::NONE);
    let y = spline(&h, &id).points[1].position[1];
    assert!(
        y >= 0.5 && ((y / 0.5).round() * 0.5 - y).abs() < 1e-4,
        "{y}"
    );
}

#[test]
fn clicking_an_arrow_keeps_the_point_and_a_miss_clears_it() {
    let (mut h, id) = harness(default_spline());
    let at = point_on_screen(&mut h, &id, [1.0, 0.0, 0.0]);
    h.click(at, scene_view::show);
    let origin = matrix(&mut h, &id).transform_point3(Vec3::X);
    let length = origin.distance(h.state.camera.eye()) * 0.18;
    let arrow = on_screen(&h, origin + Vec3::Y * length * 0.8);
    h.click(arrow, scene_view::show);
    assert_eq!(selected(&h), Some((1, Part::Point)));
    h.click(pos2(30.0, 60.0), scene_view::show);
    assert_eq!(selected(&h), None);
}

#[test]
fn a_terrain_tool_replaces_point_mode() {
    let mut h = terrain_brush_harness();
    let id = h.scene().selection().unwrap().to_owned();
    h.scene_mut()
        .set_component(&id, Component::Spline(default_spline()))
        .unwrap();
    spline_tools::toggle(&mut h.state);
    h.labels(Vec::new(), scene_view::show);
    assert!(h.state.spline_edit.is_some());
    let labels = h.labels(Vec::new(), scene_view::show);
    let (_, rect) = labels
        .iter()
        .find(|(text, _)| text == "Edit Chunks")
        .unwrap();
    h.click(rect.center(), scene_view::show);
    assert!(h.state.terrain_chunk_editing);
    assert!(h.state.spline_edit.is_none());
    spline_tools::toggle(&mut h.state);
    assert!(!h.state.terrain_chunk_editing);
    assert!(h.state.spline_edit.is_some());
}

#[test]
fn a_world_axis_drag_accounts_for_parent_rotation_and_scale() {
    let (mut h, id) = harness(default_spline());
    h.state.space = crate::viewport::gizmo::GizmoSpace::Global;
    h.state.snap.enabled = true;
    let at = point_on_screen(&mut h, &id, [1.0, 0.0, 0.0]);
    h.click(at, scene_view::show);
    let world = matrix(&mut h, &id);
    let origin = world.transform_point3(Vec3::X);
    let length = origin.distance(h.state.camera.eye()) * 0.18;
    // Локальная X после поворота на 90° смотрит вдоль мировой −Z и растянута вдвое.
    let from = on_screen(&h, origin + Vec3::Z * length * 0.8);
    let to = on_screen(&h, origin + Vec3::Z * (length * 0.8 + 1.0));
    h.drag(from, to, PointerButton::Primary, scene_view::show);
    let point = spline(&h, &id).points[1].position;
    let moved = world.transform_point3(Vec3::from_array(point)) - origin;
    assert!(moved.distance(Vec3::Z) < 1e-3, "{moved}");
    assert!(close(point, [0.5, 0.0, 0.0]), "{point:?}");
}

#[test]
fn linked_handles_turn_together_and_shift_breaks_the_link() {
    let mut start = default_spline();
    start.convert_kind(SplineKind::Bezier);
    start.points[1].in_tangent = [-0.6, 0.0, 0.0];
    start.points[1].out_tangent = [1.2, 0.0, 0.0];
    let end = [2.2, 0.0, 0.0];
    for (modifiers, linked) in [(Modifiers::NONE, true), (Modifiers::SHIFT, false)] {
        let (mut h, id) = harness(start.clone());
        let at = point_on_screen(&mut h, &id, end);
        h.click(at, scene_view::show);
        assert_eq!(selected(&h), Some((1, Part::Out)));
        drag_up(&mut h, &id, end, modifiers);
        let SplinePoint {
            position,
            in_tangent,
            out_tangent,
        } = spline(&h, &id).points[1];
        assert_eq!(position, start.points[1].position);
        assert!(out_tangent[1] > 0.1);
        if linked {
            let expected = Vec3::from_array(out_tangent).normalize() * -0.6;
            assert!(close(in_tangent, expected.to_array()), "{in_tangent:?}");
        } else {
            assert_eq!(in_tangent, start.points[1].in_tangent);
        }
        assert!(h.scene_mut().undo());
        assert_eq!(spline(&h, &id), start);
    }
}

#[test]
fn shift_click_inserts_a_point_and_delete_removes_it_instead_of_the_object() {
    let mut start = default_spline();
    start.convert_kind(SplineKind::Bezier);
    start.points[0].out_tangent = [0.5, 1.5, 0.0];
    let (mut h, id) = harness(start.clone());
    let world = matrix(&mut h, &id);
    let before = start.sample(world, 0.4).unwrap().unwrap().position;
    let at = on_screen(&h, before);
    h.click_with(at, Modifiers::SHIFT, scene_view::show);
    h.panel(
        vec![Event::ModifiersChanged(Modifiers::NONE)],
        scene_view::show,
    );
    let inserted = spline(&h, &id);
    assert_eq!(inserted.points.len(), 3);
    assert_eq!(selected(&h), Some((1, Part::Point)));
    let position = world.transform_point3(Vec3::from_array(inserted.points[1].position));
    assert!(position.distance(before) < 0.05);
    let length = |spline: &SplineComponent| spline.length(world).unwrap().unwrap();
    assert!((length(&inserted) - length(&start)).abs() < 1e-3);

    let objects = h.scene().document().objects.len();
    h.press(egui::Key::Delete, Modifiers::NONE);
    assert_eq!(spline(&h, &id).points.len(), 2);
    assert_eq!(selected(&h), None);
    // Без выбранной точки Delete тоже не трогает объект.
    h.press(egui::Key::Delete, Modifiers::NONE);
    assert_eq!(h.scene().document().objects.len(), objects);
    assert_eq!(spline(&h, &id).points.len(), 2);

    // Undo возвращает точку, а выбор не переходит на чужой индекс.
    let at = point_on_screen(&mut h, &id, start.points[1].position);
    h.click(at, scene_view::show);
    assert_eq!(selected(&h), Some((1, Part::Point)));
    toolbar::undo(&mut h.state);
    h.panel(Vec::new(), scene_view::show);
    assert_eq!(spline(&h, &id), inserted);
    assert_eq!(selected(&h), None);
}

#[test]
fn point_mode_ends_on_escape_other_selection_modal_and_play() {
    let (mut h, id) = harness(default_spline());
    // Щелчок мимо точек не снимает выделение объекта.
    h.click(pos2(30.0, 60.0), scene_view::show);
    assert_eq!(h.scene().selection(), Some(id.as_str()));
    h.press(egui::Key::Escape, Modifiers::NONE);
    assert!(!spline_tools::active(&mut h.state));
    assert_eq!(h.scene().selection(), Some(id.as_str()));

    spline_tools::toggle(&mut h.state);
    h.scene_mut().select(Some("camera"));
    h.panel(Vec::new(), scene_view::show);
    assert!(h.state.spline_edit.is_none());

    // Любое модальное окно, а не только сборка и генератор.
    h.scene_mut().select(Some(&id));
    spline_tools::toggle(&mut h.state);
    for _ in 0..2 {
        h.panel(Vec::new(), |ui, state| {
            egui::Modal::new(egui::Id::new("prompt")).show(ui.ctx(), |ui| ui.label("Prompt"));
            scene_view::show(ui, state);
        });
    }
    assert!(h.state.spline_edit.is_none());
    h.panel(Vec::new(), scene_view::show);
    h.panel(Vec::new(), scene_view::show);

    spline_tools::toggle(&mut h.state);
    assert!(h.state.spline_edit.is_some());
    h.state.terrain_generate.confirmation = Some(crate::terrain_generate::Kind::Generate);
    h.panel(Vec::new(), scene_view::show);
    assert!(h.state.spline_edit.is_none());
    h.state.terrain_generate.confirmation = None;

    spline_tools::toggle(&mut h.state);
    assert!(h.state.spline_edit.is_some());
    let document = h.scene().document().clone();
    let session = crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap();
    h.state.enter_play(session);
    assert!(h.state.spline_edit.is_none());
    spline_tools::toggle(&mut h.state);
    assert!(h.state.spline_edit.is_none());
}

#[test]
fn inspector_buttons_edit_points_with_undo() {
    fn inspector_panel(ui: &mut egui::Ui, state: &mut EditorState) {
        inspector::show(ui, state);
    }
    let (mut h, id) = harness(default_spline());
    let revision = h.scene().revision();
    let press = |h: &mut Harness, name: &str| {
        h.labels(Vec::new(), inspector_panel);
        let labels = h.labels(Vec::new(), inspector_panel);
        let at = labels
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .1
            .center();
        h.click(at, inspector_panel);
    };
    press(&mut h, "Edit Points");
    assert!(h.state.spline_edit.is_none());
    assert_eq!(h.scene().revision(), revision);
    press(&mut h, "Add");
    let points = spline(&h, &id).points;
    assert_eq!(points.len(), 3);
    assert_eq!(points[2].position, [3.0, 0.0, 0.0]);
    press(&mut h, "+");
    assert_eq!(spline(&h, &id).points.len(), 4);
    press(&mut h, "×");
    assert_eq!(spline(&h, &id).points.len(), 3);
    for expected in [4, 3, 2] {
        assert!(h.scene_mut().undo());
        assert_eq!(spline(&h, &id).points.len(), expected);
    }
}

/// Замер кадра перетаскивания самого длинного сплайна:
/// `cargo test --release -p rve-editor longest_spline -- --ignored --nocapture`.
#[test]
#[ignore]
fn longest_spline_drag_frame_time() {
    let points = (0..1024)
        .map(|index| {
            let angle = index as f32 * 0.02;
            SplinePoint::new([angle.cos() * 3.0, index as f32 * 0.003, angle.sin() * 3.0])
        })
        .collect::<Vec<_>>();
    let first = points[0].position;
    let (mut h, id) = harness(SplineComponent {
        points,
        ..Default::default()
    });
    h.state.spline_edit.as_mut().unwrap().selected = Some((0, Part::Point));
    let started = std::time::Instant::now();
    drag_up(&mut h, &id, first, Modifiers::NONE);
    println!("drag frame: {:?}", started.elapsed() / 8);
    assert_ne!(spline(&h, &id).points[0].position, first);
}
