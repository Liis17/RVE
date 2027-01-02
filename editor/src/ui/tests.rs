//! Интеграционные тесты интерфейса без окна и GPU: ввод подаётся событиями, как от egui-winit.

mod transform_controls;

#[path = "tests/appearance.rs"]
mod appearance_tests;
#[path = "tests/backdrop.rs"]
mod backdrop_tests;
mod clipboard;
mod dock_pins;
mod far_world;
mod hierarchy_rows;
mod material_form;
mod precise_position;
mod projector;
mod spline_tools;
mod workflow_panels;
mod workspace_panels;

use super::*;
use crate::layout::default_layout;
use crate::project::OpenProject;
use crate::scene_edit::{EditorScene, NewObject};
use crate::state::{AssetDrag, ObjectDrag, ViewCommand};
use crate::viewport::camera::{EditorCamera, View, project_point};
use crate::viewport::gizmo::GizmoTool;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use engine_assets::{Model, ModelMesh, ModelVertex};
use engine_files::VirtualPath;
use engine_scene::WorldPoint;
use glam::Vec3;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const SCREEN: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 720.0));

type Panel = fn(&mut egui::Ui, &mut EditorState);

struct Harness {
    ctx: egui::Context,
    state: EditorState,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        Self {
            ctx: egui::Context::default(),
            state,
            time: 0.0,
        }
    }

    fn scene(&self) -> &EditorScene {
        self.state.scene.as_ref().unwrap()
    }

    fn scene_mut(&mut self) -> &mut EditorScene {
        self.state.scene.as_mut().unwrap()
    }

    fn input(&mut self, events: Vec<Event>) -> RawInput {
        self.time += 0.1;
        RawInput {
            screen_rect: Some(SCREEN),
            time: Some(self.time),
            events,
            focused: true,
            ..RawInput::default()
        }
    }

    /// Один кадр только с панелью `panel` на весь экран.
    fn panel(&mut self, events: Vec<Event>, panel: Panel) {
        let input = self.input(events);
        let state = &mut self.state;
        let mut output = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| panel(ui, state));
        });
        output.textures_delta.clear();
    }

    fn click(&mut self, at: Pos2, panel: Panel) {
        self.panel(vec![Event::PointerMoved(at)], panel);
        self.panel(vec![button(at, PointerButton::Primary, true)], panel);
        self.panel(vec![button(at, PointerButton::Primary, false)], panel);
        self.panel(Vec::new(), panel);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, pointer: PointerButton, panel: Panel) {
        self.panel(vec![Event::PointerMoved(from)], panel);
        self.panel(vec![button(from, pointer, true)], panel);
        for step in 1..=4 {
            let at = from + (to - from) * (step as f32 / 4.0);
            self.panel(vec![Event::PointerMoved(at)], panel);
        }
        self.panel(vec![button(to, pointer, false)], panel);
        self.panel(Vec::new(), panel);
    }

    /// Положение точки мира на экране, когда панель Scene занимает весь экран.
    fn project(&self, point: glam::Vec3) -> Pos2 {
        let [width, height] = self.state.scene_view.size;
        let view_projection = self.state.camera.camera().view_projection(width, height);
        let [u, v] = project_point(view_projection, point).unwrap();
        pos2(u * SCREEN.width(), v * SCREEN.height())
    }
}

fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: egui::Key) -> Event {
    key_with(key, Modifiers::NONE)
}

fn key_with(key: egui::Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

impl Harness {
    /// Кадр только с обработкой горячих клавиш; модификаторы держатся весь кадр.
    fn shortcuts(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let input = self.input(events);
        let state = &mut self.state;
        let mut output = self.ctx.run_ui(input, |ui| {
            toolbar::handle_shortcuts(ui.ctx(), state);
        });
        output.textures_delta.clear();
    }

    fn press(&mut self, key: egui::Key, modifiers: Modifiers) {
        self.shortcuts(vec![key_with(key, modifiers)], modifiers);
    }
}

/// Куб с ребром 2 с центром в начале координат модели.
fn cube() -> Arc<Model> {
    let positions = [
        [-1.0, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ];
    Arc::new(Model {
        lods: Vec::new(),
        meshes: vec![ModelMesh {
            vertices: positions
                .map(|position| ModelVertex {
                    position,
                    normal: [0.0, 1.0, 0.0],
                    uv: [0.0, 0.0],
                    tangent: [0.0; 4],
                })
                .to_vec(),
            indices: vec![
                0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 3, 7, 0,
                7, 4, 1, 2, 6, 1, 6, 5,
            ],
            material: Default::default(),
            skin: None,
            tree: None,
        }],
        textures: Vec::new(),
        skeleton: None,
        animations: Vec::new(),
    })
}

/// Цель камеры Scene в координатах её вида.
fn target(camera: &EditorCamera) -> Vec3 {
    Vec3::from_array(camera.target.in_view(camera.origin()).unwrap())
}

const CUBE_POSITION: glam::Vec3 = glam::Vec3::new(3.0, 0.0, 0.0);

/// Сцена с кубом вдали от маркеров камеры и света.
fn harness_with_cube() -> (Harness, String) {
    let mut harness = Harness::new();
    let scene = harness.scene_mut();
    let model = VirtualPath::parse("/cube.fbx").unwrap();
    let id = scene
        .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
        .unwrap();
    let mut transform = scene.object(&id).unwrap().transform;
    transform.position = CUBE_POSITION.into();
    scene
        .set_transforms(&[(id.clone(), transform)], None)
        .unwrap();
    scene.select(None);
    harness.state.models.insert("cube.fbx".to_owned(), cube());
    // Первый кадр определяет размер панели.
    harness.panel(Vec::new(), scene_view::show);
    (harness, id)
}

/// Точка на оси Y гизмо куба, за которую можно взяться.
fn y_handle_grab(harness: &Harness) -> Pos2 {
    let handle = CUBE_POSITION.distance(harness.state.camera.eye()) * 0.18;
    harness.project(CUBE_POSITION + glam::Vec3::Y * handle * 0.8)
}

#[test]
fn whole_interface_builds_with_a_real_project_and_tessellates() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    let project = OpenProject::open(Path::new(dir)).unwrap();
    harness.state.asset_tree = project.assets_dir.list().unwrap();
    harness.state.project = Some(project);
    let mut dock = default_layout();
    for _ in 0..3 {
        let input = harness.input(Vec::new());
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
        output.textures_delta.clear();
        let primitives = harness
            .ctx
            .tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
        assert!(!primitives.is_empty());
    }
    assert!(harness.state.scene_view.visible);
    assert!(harness.state.scene_view.size[0] > 0);
}

#[test]
fn without_a_project_only_the_start_screen_is_available() {
    let mut harness = Harness::new();
    harness.state.scene = None;
    let mut dock = default_layout();
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
    output.textures_delta.clear();
    assert!(!harness.state.scene_view.visible);
}

#[test]
fn narrow_project_tab_keeps_its_paint_inside_the_tab_body() {
    use egui_dock::TabViewer;

    let mut harness = Harness::new();
    harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
        name: "notes.txt".into(),
        path: "notes.txt".into(),
        is_dir: false,
        children: Vec::new(),
    }];
    for width in [120.0, 240.0, 500.0, 240.0] {
        let body = Rect::from_min_size(pos2(20.0, 100.0), vec2(width, 280.0));
        for _ in 0..3 {
            let input = harness.input(Vec::new());
            let mut output = harness.ctx.run_ui(input, |ui| {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
                child.set_clip_rect(body);
                EditorTabs {
                    state: &mut harness.state,
                }
                .ui(&mut child, &mut Tab::Project);
            });
            output.textures_delta.clear();
            for shape in &output.shapes {
                let painted = shape
                    .shape
                    .visual_bounding_rect()
                    .intersect(shape.clip_rect);
                assert!(
                    painted.is_negative() || body.contains_rect(painted),
                    "paint outside tab: {painted:?}, clip: {:?}",
                    shape.clip_rect
                );
            }
        }
    }
}

#[test]
fn clicking_a_hierarchy_row_selects_the_object() {
    let mut harness = Harness::new();
    for _ in 0..2 {
        harness.panel(Vec::new(), hierarchy::show);
    }
    // Первая строка находится просмотром колонки сверху вниз.
    let mut selected = None;
    for y in (0..80).step_by(4) {
        harness.click(pos2(40.0, y as f32), hierarchy::show);
        selected = harness.scene().selection().map(str::to_owned);
        if selected.is_some() {
            break;
        }
    }
    assert_eq!(selected.as_deref(), Some("camera"));
}

#[test]
fn clicking_a_mesh_in_the_viewport_selects_it_and_empty_space_clears_selection() {
    let (mut harness, id) = harness_with_cube();
    let center = harness.project(CUBE_POSITION);
    harness.click(center, scene_view::show);
    assert_eq!(harness.scene().selection(), Some(id.as_str()));
    harness.click(pos2(30.0, 30.0), scene_view::show);
    assert_eq!(harness.scene().selection(), None);
}

#[test]
fn dragging_the_move_handle_moves_along_the_axis_as_one_undo_step() {
    let (mut harness, id) = harness_with_cube();
    harness.scene_mut().select(Some(id.as_str()));
    harness.panel(Vec::new(), scene_view::show);
    let grab = y_handle_grab(&harness);
    harness.drag(
        grab,
        grab - vec2(0.0, 60.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let position = harness
        .scene()
        .object(&id)
        .unwrap()
        .transform
        .position
        .to_array();
    assert!(position[1] > 0.1, "{position:?}");
    assert_eq!(position[0], CUBE_POSITION.x);
    assert_eq!(position[2], CUBE_POSITION.z);
    assert!(harness.state.gizmo_drag.is_none());
    let scene = harness.scene_mut();
    assert!(scene.undo());
    assert_eq!(
        scene.object(&id).unwrap().transform.position,
        CUBE_POSITION.to_array()
    );
}

/// Куб, второй объект над ним и ребёнок куба выделены; инструмент — Scale.
fn harness_with_scaled_group() -> (Harness, [String; 3], Pos2) {
    let (mut harness, cube) = harness_with_cube();
    let scene = harness.scene_mut();
    let other = scene.create_object(&NewObject::Empty, None).unwrap();
    let child = scene.create_object(&NewObject::Empty, Some(&cube)).unwrap();
    let at = |position: [f32; 3]| engine_scene::SceneTransform {
        position: position.into(),
        ..Default::default()
    };
    scene
        .set_transforms(
            &[
                (other.clone(), at([3.0, 2.0, 0.0])),
                (child.clone(), at([0.0, 0.5, 0.0])),
            ],
            None,
        )
        .unwrap();
    scene.select(Some(&other));
    scene.add_to_selection(&child);
    scene.add_to_selection(&cube);
    harness.state.tool = GizmoTool::Scale;
    harness.panel(Vec::new(), scene_view::show);
    let pivot = CUBE_POSITION + Vec3::Y;
    let handle = pivot.distance(harness.state.camera.eye()) * 0.18;
    let grab = harness.project(pivot + Vec3::Y * handle * 0.8);
    (harness, [cube, other, child], grab)
}

#[test]
fn group_scale_drag_moves_objects_from_the_center_once_and_is_one_undo_step() {
    let (mut harness, ids, grab) = harness_with_scaled_group();
    let transforms = |harness: &Harness| {
        ids.clone()
            .map(|id| harness.scene().object(&id).unwrap().transform)
    };
    let before = transforms(&harness);
    harness.drag(
        grab,
        grab - vec2(0.0, 40.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let [cube, other, child] = transforms(&harness);
    let factor = cube.scale[1];
    assert!(factor > 1.05, "{factor}");
    assert!((other.scale[1] - factor).abs() < 1e-4);
    assert!((cube.position.to_array()[1] - (1.0 - factor)).abs() < 1e-3);
    assert!((other.position.to_array()[1] - (1.0 + factor)).abs() < 1e-3);
    // Ребёнок выделенного куба меняется только вместе с ним.
    assert_eq!(child, before[2]);
    assert!(harness.scene_mut().undo());
    assert_eq!(transforms(&harness), before);
}

#[test]
fn undo_during_a_group_scale_drag_restores_positions_and_scales() {
    let (mut harness, ids, grab) = harness_with_scaled_group();
    let transforms = |harness: &Harness| {
        ids.clone()
            .map(|id| harness.scene().object(&id).unwrap().transform)
    };
    let before = transforms(&harness);
    let press = button(grab, PointerButton::Primary, true);
    let end = grab - vec2(0.0, 40.0);
    for event in [
        Event::PointerMoved(grab),
        press,
        Event::PointerMoved(grab - vec2(0.0, 20.0)),
        Event::PointerMoved(end),
    ] {
        harness.panel(vec![event], scene_view::show);
    }
    assert!(harness.state.gizmo_drag.is_some());
    assert_ne!(transforms(&harness), before);
    toolbar::undo(&mut harness.state);
    // Кнопка ещё нажата: отменённое перетаскивание не возобновляется.
    harness.panel(
        vec![Event::PointerMoved(end - vec2(0.0, 20.0))],
        scene_view::show,
    );
    harness.panel(
        vec![button(end, PointerButton::Primary, false)],
        scene_view::show,
    );
    assert_eq!(transforms(&harness), before);
}

impl Harness {
    fn click_with(&mut self, at: Pos2, modifiers: Modifiers, panel: Panel) {
        let changed = Event::ModifiersChanged(modifiers);
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.panel(vec![changed.clone(), Event::PointerMoved(at)], panel);
        self.panel(vec![changed.clone(), press(true)], panel);
        self.panel(vec![changed.clone(), press(false)], panel);
        self.panel(vec![Event::ModifiersChanged(Modifiers::NONE)], panel);
    }
}

#[test]
fn ctrl_click_builds_a_group_that_the_move_handle_drags_as_one_undo_step() {
    let (mut harness, first) = harness_with_cube();
    let second_position = Vec3::new(0.0, 0.0, 3.0);
    let scene = harness.scene_mut();
    let model = VirtualPath::parse("/cube.fbx").unwrap();
    let second = scene
        .create_object(
            &NewObject::Mesh(model, second_position.to_array().into()),
            None,
        )
        .unwrap();
    scene.select(None);
    harness.panel(Vec::new(), scene_view::show);

    let first_center = harness.project(CUBE_POSITION);
    let second_center = harness.project(second_position);
    harness.click(first_center, scene_view::show);
    harness.click_with(second_center, Modifiers::COMMAND, scene_view::show);
    assert_eq!(
        harness.scene().selected_ids(),
        [first.clone(), second.clone()]
    );
    // Ctrl-щелчок по выделенному снимает только его.
    harness.click_with(second_center, Modifiers::COMMAND, scene_view::show);
    assert_eq!(harness.scene().selected_ids(), std::slice::from_ref(&first));
    harness.click_with(second_center, Modifiers::SHIFT, scene_view::show);
    assert_eq!(
        harness.scene().selected_ids(),
        [first.clone(), second.clone()]
    );

    // Гизмо стоит в среднем положении группы.
    let center = (CUBE_POSITION + second_position) * 0.5;
    let handle = center.distance(harness.state.camera.eye()) * 0.18;
    let grab = harness.project(center + Vec3::Y * handle * 0.8);
    harness.drag(
        grab,
        grab - vec2(0.0, 60.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let y = |harness: &Harness, id: &str| {
        harness
            .scene()
            .object(id)
            .unwrap()
            .transform
            .position
            .to_array()
    };
    let (a, b) = (y(&harness, &first), y(&harness, &second));
    assert!(a[1] > 0.1, "{a:?}");
    assert!((a[1] - b[1]).abs() < 1e-5, "{a:?} {b:?}");
    assert_eq!((a[0], b[2]), (CUBE_POSITION.x, second_position.z));
    assert!(harness.scene_mut().undo());
    assert_eq!(y(&harness, &first), CUBE_POSITION.to_array());
    assert_eq!(y(&harness, &second), second_position.to_array());
}

#[test]
fn enabled_snapping_moves_the_object_in_whole_steps() {
    let (mut harness, id) = harness_with_cube();
    harness.state.snap.enabled = true;
    harness.state.snap.move_step = 0.5;
    harness.scene_mut().select(Some(id.as_str()));
    harness.panel(Vec::new(), scene_view::show);
    let grab = y_handle_grab(&harness);
    harness.drag(
        grab,
        grab - vec2(0.0, 90.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let y = harness
        .scene()
        .object(&id)
        .unwrap()
        .transform
        .position
        .to_array()[1];
    assert!(y >= 0.5, "{y}");
    assert!((y / 0.5 - (y / 0.5).round()).abs() < 1e-4, "{y}");
}

#[test]
fn dragging_the_scale_handle_changes_only_that_axis() {
    let (mut harness, id) = harness_with_cube();
    harness.state.tool = GizmoTool::Scale;
    harness.scene_mut().select(Some(id.as_str()));
    harness.panel(Vec::new(), scene_view::show);
    let grab = y_handle_grab(&harness);
    harness.drag(
        grab,
        grab - vec2(0.0, 40.0),
        PointerButton::Primary,
        scene_view::show,
    );
    let scale = harness.scene().object(&id).unwrap().transform.scale;
    assert!(scale[1] > 1.0, "{scale:?}");
    assert_eq!((scale[0], scale[2]), (1.0, 1.0));
}

#[test]
fn secondary_drag_looks_in_place_and_middle_drag_pans_without_touching_the_document() {
    let (mut harness, _) = harness_with_cube();
    let revision = harness.scene().revision();
    let start = harness.state.camera;
    let (from, to) = (pos2(200.0, 200.0), pos2(300.0, 240.0));
    harness.drag(from, to, PointerButton::Secondary, scene_view::show);
    assert_ne!(harness.state.camera.yaw, start.yaw);
    assert!(harness.state.camera.eye().distance(start.eye()) < 1e-5);
    let after_look = harness.state.camera;
    harness.drag(from, to, PointerButton::Middle, scene_view::show);
    assert_ne!(harness.state.camera.target, after_look.target);
    assert_eq!(harness.scene().revision(), revision);
}

#[test]
fn free_flight_moves_without_mouse_motion_and_keeps_the_eye_fixed_after_stopping() {
    let mut h = Harness::new();
    let start = pos2(200.0, 200.0);
    let before = h.state.camera;
    h.panel(vec![Event::PointerMoved(start)], scene_view::show);
    h.panel(
        vec![button(start, PointerButton::Secondary, true)],
        scene_view::show,
    );
    h.panel(vec![key(egui::Key::W)], scene_view::show);
    let moved = h.state.camera;
    assert!(moved.eye().distance(target(&before)) < before.distance);
    let mut release = key(egui::Key::W);
    if let Event::Key { pressed, .. } = &mut release {
        *pressed = false;
    }
    h.panel(
        vec![release, Event::PointerMoved(pos2(300.0, 250.0))],
        scene_view::show,
    );
    assert_ne!(h.state.camera.yaw, moved.yaw);
    assert!(h.state.camera.eye().distance(moved.eye()) < 1e-5);
}

#[test]
fn play_mode_blocks_selection_gizmo_and_document_edits() {
    let (mut harness, id) = harness_with_cube();
    harness.scene_mut().select(Some(&id));
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    let revision = harness.scene().revision();
    harness.state.create_object(&NewObject::Empty, None);
    harness.panel(Vec::new(), scene_view::show);
    let center = harness.project(CUBE_POSITION);
    harness.click(center, scene_view::show);
    assert_eq!(harness.scene().revision(), revision);
    assert_eq!(harness.scene().selection(), Some(id.as_str()));
    assert!(harness.state.gizmo_drag.is_none());
}

#[test]
fn tool_shortcuts_apply_unless_a_text_field_has_focus() {
    let mut harness = Harness::new();
    let input = harness.input(vec![key(egui::Key::E)]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        toolbar::handle_shortcuts(ui.ctx(), state);
    });
    output.textures_delta.clear();
    assert_eq!(harness.state.tool, GizmoTool::Rotate);

    let text_id = egui::Id::new("focused_text");
    let mut text = String::new();
    let input = harness.input(Vec::new());
    let mut output = harness.ctx.run_ui(input, |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
        ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
    });
    output.textures_delta.clear();
    let input = harness.input(vec![key(egui::Key::R)]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
        toolbar::handle_shortcuts(ui.ctx(), state);
    });
    output.textures_delta.clear();
    assert_eq!(harness.state.tool, GizmoTool::Rotate);
}

#[test]
fn tool_shortcuts_are_blocked_while_the_console_is_open() {
    let mut harness = Harness::new();
    harness.state.console_open = true;
    for key in [egui::Key::W, egui::Key::E, egui::Key::R] {
        harness.press(key, Modifiers::NONE);
        assert_eq!(harness.state.tool, GizmoTool::Move);
    }
}

#[test]
fn queued_numpad_frame_and_standard_view_apply_once_and_keep_the_target() {
    let (mut harness, id) = harness_with_cube();
    harness.scene_mut().select(Some(id.as_str()));
    harness.state.view_commands.push(ViewCommand::Frame);
    harness.shortcuts(Vec::new(), Modifiers::NONE);
    assert!((target(&harness.state.camera) - CUBE_POSITION).length() < 1e-4);
    assert!(harness.state.view_commands.is_empty());

    let distance = harness.state.camera.distance;
    harness
        .state
        .view_commands
        .push(ViewCommand::Look(View::Right));
    harness.shortcuts(Vec::new(), Modifiers::NONE);
    let camera = harness.state.camera;
    assert!((target(&camera) - CUBE_POSITION).length() < 1e-4);
    assert_eq!(camera.distance, distance);
    assert!((camera.eye() - target(&camera)).normalize().x > 0.999);
}

#[test]
fn queued_numpad_commands_are_dropped_while_typing_or_a_dialog_is_open() {
    let mut harness = Harness::new();
    let before = harness.state.camera;
    let text_id = egui::Id::new("numpad_text");
    let mut text = String::new();
    harness
        .state
        .view_commands
        .push(ViewCommand::Look(View::Top));
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
        ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
        toolbar::handle_shortcuts(ui.ctx(), state);
    });
    output.textures_delta.clear();
    assert_eq!(harness.state.camera, before);
    assert!(harness.state.view_commands.is_empty());

    harness.state.console_open = true;
    harness
        .state
        .view_commands
        .push(ViewCommand::Look(View::Top));
    harness.shortcuts(Vec::new(), Modifiers::NONE);
    assert_eq!(harness.state.camera, before);
}

#[test]
fn numpad_zero_aligns_the_scene_camera_to_the_game_camera_or_does_nothing_without_one() {
    let mut harness = Harness::new();
    let game = {
        let world = harness.state.world_mut().unwrap();
        world.camera_of(world.active_camera()).unwrap()
    };
    harness.state.view_commands.push(ViewCommand::AlignToGame);
    harness.shortcuts(Vec::new(), Modifiers::NONE);
    let camera = harness.state.camera;
    assert!((camera.eye() - game.position).length() < 1e-3);
    let forward = (game.target - game.position).normalize();
    assert!((target(&camera) - camera.eye()).normalize().dot(forward) > 0.999);

    let before = EditorCamera { yaw: 1.0, ..camera };
    harness.state.camera = before;
    harness.state.scene = None;
    harness.state.view_commands.push(ViewCommand::AlignToGame);
    harness.shortcuts(Vec::new(), Modifiers::NONE);
    assert_eq!(harness.state.camera, before);
}

/// Полный кадр интерфейса, как в приложении: `ui::show` сам сбрасывает видимость панелей.
fn full_frame(harness: &mut Harness, dock: &mut DockState<Tab>, events: Vec<Event>) {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, dock));
    output.textures_delta.clear();
}

#[test]
fn numpad_view_in_play_needs_the_scene_panel_shown_on_the_previous_frame() {
    let (mut harness, _id) = harness_with_cube();
    // Без проекта `ui::show` показывает только стартовый экран, а dock с панелями не рисуется.
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut dock = default_layout();
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    // Первые кадры раскладывают dock; панель Scene появляется в нём не сразу.
    for _ in 0..3 {
        full_frame(&mut harness, &mut dock, Vec::new());
    }
    assert!(harness.state.scene_view.visible);

    harness.state.scene_view.visible = false;
    let before = harness.state.camera;
    harness
        .state
        .view_commands
        .push(ViewCommand::Look(View::Top));
    full_frame(&mut harness, &mut dock, Vec::new());
    assert_eq!(harness.state.camera, before);
    assert!(harness.state.view_commands.is_empty());

    harness
        .state
        .view_commands
        .push(ViewCommand::Look(View::Front));
    full_frame(&mut harness, &mut dock, Vec::new());
    assert_eq!(harness.state.camera.yaw, 0.0);
    assert_eq!(harness.state.camera.pitch, 0.0);
}

/// Play с двумя видами рядом: Scene слева, Game справа.
fn play_beside_scene() -> (Harness, DockState<Tab>, String) {
    let (mut harness, id) = harness_with_cube();
    harness.scene_mut().select(Some(id.as_str()));
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut dock = DockState::new(vec![Tab::Scene]);
    dock.main_surface_mut()
        .split_right(egui_dock::NodeIndex::root(), 0.5, vec![Tab::Game]);
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    for _ in 0..3 {
        full_frame(&mut harness, &mut dock, Vec::new());
    }
    assert!(harness.state.scene_view.visible && harness.state.game_view.visible);
    (harness, dock, id)
}

#[test]
fn scene_camera_flies_in_play_without_feeding_the_game_or_the_document() {
    let (mut harness, mut dock, _) = play_beside_scene();
    let revision = harness.scene().revision();
    let game_camera = |harness: &mut Harness| {
        let world = harness.state.world_mut().unwrap();
        world.camera_of(world.active_camera()).unwrap().position
    };
    let game_before = game_camera(&mut harness);
    let start = harness.state.camera;
    let scene = harness.state.scene_view.rect.unwrap().center();
    let game = harness.state.game_view.rect.unwrap().center();

    full_frame(&mut harness, &mut dock, vec![Event::PointerMoved(scene)]);
    full_frame(
        &mut harness,
        &mut dock,
        vec![button(scene, PointerButton::Secondary, true)],
    );
    assert!(harness.state.scene_camera_flying);
    full_frame(&mut harness, &mut dock, vec![key(egui::Key::W)]);
    assert!(harness.state.camera.eye().distance(start.eye()) > 0.1);
    // Курсор ушёл на Game с зажатой ПКМ: полёт продолжается, игра движения не получает.
    full_frame(&mut harness, &mut dock, vec![Event::PointerMoved(game)]);
    assert_ne!(harness.state.camera.yaw, start.yaw);
    assert!(!harness.state.pointer_over_game());
    let input = harness.state.play.as_mut().unwrap().input_mut();
    assert_eq!(input.mouse_delta(), [0.0; 2]);
    assert_eq!(input.cursor(), [0.0; 2]);

    full_frame(
        &mut harness,
        &mut dock,
        vec![button(game, PointerButton::Secondary, false)],
    );
    full_frame(&mut harness, &mut dock, Vec::new());
    assert!(!harness.state.scene_camera_flying);
    assert!(harness.state.pointer_over_game());
    let input = harness.state.play.as_mut().unwrap().input_mut();
    assert_ne!(input.cursor(), [0.0; 2]);
    assert_eq!(game_camera(&mut harness), game_before);
    // Щелчок по Game возвращает ей фокус dock, а с ним и захват курсора.
    let focused = |dock: &mut DockState<Tab>| dock.find_active_focused().map(|(_, tab)| *tab);
    assert_eq!(focused(&mut dock), Some(Tab::Scene));
    for pressed in [true, false] {
        full_frame(
            &mut harness,
            &mut dock,
            vec![button(game, PointerButton::Primary, pressed)],
        );
    }
    assert_eq!(focused(&mut dock), Some(Tab::Game));
    assert_eq!(harness.scene().revision(), revision);
}

#[test]
fn scene_wheel_in_play_zooms_the_scene_camera_and_does_not_reach_the_game() {
    let (mut harness, mut dock, _) = play_beside_scene();
    harness.state.scroll_navigation = crate::gestures::ScrollNavigation::Mouse;
    let distance = harness.state.camera.distance;
    let scene = harness.state.scene_view.rect.unwrap().center();
    full_frame(&mut harness, &mut dock, vec![Event::PointerMoved(scene)]);
    full_frame(
        &mut harness,
        &mut dock,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }],
    );
    for _ in 0..3 {
        full_frame(&mut harness, &mut dock, Vec::new());
    }
    assert!(harness.state.camera.distance < distance);
    let input = harness.state.play.as_mut().unwrap().input_mut();
    assert_eq!(input.wheel(), [0.0; 2]);
}

#[test]
fn frame_selection_key_in_play_belongs_to_the_panel_under_the_pointer() {
    let (mut harness, mut dock, _) = play_beside_scene();
    let before = harness.state.camera;
    let scene = harness.state.scene_view.rect.unwrap().center();
    let game = harness.state.game_view.rect.unwrap().center();
    full_frame(&mut harness, &mut dock, vec![Event::PointerMoved(game)]);
    full_frame(&mut harness, &mut dock, vec![key(egui::Key::F)]);
    assert_eq!(harness.state.camera, before);

    full_frame(&mut harness, &mut dock, vec![Event::PointerMoved(scene)]);
    full_frame(&mut harness, &mut dock, vec![key(egui::Key::F)]);
    assert!((target(&harness.state.camera) - CUBE_POSITION).length() < 1e-4);
}

#[test]
fn showing_the_inspector_keeps_hdr_light_colors_and_material_overrides_unchanged() {
    let mut harness = Harness::new();
    let scene = harness.scene_mut();
    scene
        .edit_object("sun", None, |object| {
            object.directional_light.as_mut().unwrap().color = [2.5, 1.5, 0.5];
            Ok(())
        })
        .unwrap();
    let model = VirtualPath::parse("/cube.fbx").unwrap();
    let mesh = scene
        .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
        .unwrap();
    scene
        .set_material(
            &mesh,
            Some(engine_scene::document::MaterialOverride {
                base_color: Some([0.2, 0.4, 0.6]),
                metallic: Some(0.5),
                roughness: None,
                metallic_roughness_texture: None,
                normal_texture: None,
                normal_scale: Some(2.0),
                double_sided: None,
                ..engine_scene::document::MaterialOverride::default()
            }),
            None,
        )
        .unwrap();
    let before = harness.scene().document().to_toml().unwrap();
    let revision = harness.scene().revision();
    for selected in ["sun", mesh.as_str()] {
        harness.scene_mut().select(Some(selected));
        for _ in 0..2 {
            harness.panel(Vec::new(), inspector::show);
        }
    }
    assert_eq!(harness.scene().revision(), revision);
    assert_eq!(harness.scene().document().to_toml().unwrap(), before);
}

#[test]
fn changing_an_event_audio_source_to_a_clip_clears_event_parameters() {
    let mut harness = Harness::new();
    let mut audio = engine_scene::AudioSourceComponent::with_clip(
        VirtualPath::parse("/audio/hit.rvesound").unwrap(),
    );
    audio.params.insert("impact".to_owned(), 0.5);
    harness
        .scene_mut()
        .set_component("camera", crate::scene_edit::Component::AudioSource(audio))
        .unwrap();
    harness.scene_mut().select(Some("camera"));
    harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
        name: "audio".to_owned(),
        path: "audio".to_owned(),
        is_dir: true,
        children: ["hit.rvesound", "new.wav"]
            .into_iter()
            .map(|name| crate::assets_fs::AssetEntry {
                name: name.to_owned(),
                path: format!("audio/{name}"),
                is_dir: false,
                children: Vec::new(),
            })
            .collect(),
    }];

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "audio/hit.rvesound"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "audio/new.wav"));

    let audio = harness
        .scene()
        .object("camera")
        .unwrap()
        .audio_source
        .as_ref()
        .unwrap();
    assert_eq!(audio.clip.as_str(), "audio/new.wav");
    assert!(audio.params.is_empty());
}

#[test]
fn audio_source_group_rolloff_and_network_authority_selections_are_committed() {
    let mut harness = Harness::new();
    let id = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    let mut audio = engine_scene::AudioSourceComponent::with_clip(
        VirtualPath::parse("/audio/test.wav").unwrap(),
    );
    audio.group = engine_scene::AudioGroup::Effects;
    audio.rolloff = engine_scene::AudioRolloff::Inverse;
    harness
        .scene_mut()
        .set_component(&id, crate::scene_edit::Component::AudioSource(audio))
        .unwrap();
    harness
        .scene_mut()
        .set_component(
            &id,
            crate::scene_edit::Component::NetworkIdentity(
                engine_scene::NetworkIdentityComponent::default(),
            ),
        )
        .unwrap();
    harness.scene_mut().select(Some(&id));

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Effects"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Music"));
    assert_eq!(
        harness
            .scene()
            .object(&id)
            .unwrap()
            .audio_source
            .as_ref()
            .unwrap()
            .group,
        engine_scene::AudioGroup::Music
    );

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Inverse"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Linear"));
    assert_eq!(
        harness
            .scene()
            .object(&id)
            .unwrap()
            .audio_source
            .as_ref()
            .unwrap()
            .rolloff,
        engine_scene::AudioRolloff::Linear
    );

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Server"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Owner"));
    assert_eq!(
        harness
            .scene()
            .object(&id)
            .unwrap()
            .network_identity
            .unwrap()
            .authority,
        engine_scene::NetAuthority::Owner
    );
}

#[test]
fn audio_zone_inspector_commits_shape_fields_and_rule_edits() {
    let mut harness = Harness::new();
    harness
        .scene_mut()
        .set_component(
            "camera",
            crate::scene_edit::Component::AudioZone(engine_scene::AudioZoneComponent::default()),
        )
        .unwrap();
    harness.scene_mut().select(Some("camera"));
    harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
        name: "audio".to_owned(),
        path: "audio".to_owned(),
        is_dir: true,
        children: vec![crate::assets_fs::AssetEntry {
            name: "birds.rvesound".to_owned(),
            path: "audio/birds.rvesound".to_owned(),
            is_dir: false,
            children: Vec::new(),
        }],
    }];

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Box"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Sphere"));
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .audio_zone
            .as_ref()
            .unwrap()
            .shape,
        engine_scene::AudioZoneShape::Sphere { radius: 0.5 }
    );

    let frame = inspector_frame(&mut harness, Vec::new());
    let radius = row_value_position(&frame, "Radius");
    inspector_drag(&mut harness, radius, radius + vec2(20.0, 0.0));
    let zone = harness
        .scene()
        .object("camera")
        .unwrap()
        .audio_zone
        .as_ref()
        .unwrap();
    assert!(matches!(zone.shape, engine_scene::AudioZoneShape::Sphere { radius } if radius > 0.5));

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Add Rule"));
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .audio_zone
            .as_ref()
            .unwrap()
            .rules
            .len(),
        1
    );

    let frame = inspector_frame(&mut harness, Vec::new());
    let per_minute = row_value_position(&frame, "Per minute");
    inspector_drag(&mut harness, per_minute, per_minute + vec2(20.0, 0.0));
    assert!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .audio_zone
            .as_ref()
            .unwrap()
            .rules[0]
            .per_minute
            > 1.0
    );
}

#[test]
fn acoustic_shape_inspector_commits_shape_and_role_combo_selections() {
    let mut harness = Harness::new();
    harness
        .scene_mut()
        .set_component(
            "camera",
            crate::scene_edit::Component::AcousticShape(engine_scene::AcousticShapeComponent {
                group: "walls".to_owned(),
                ..Default::default()
            }),
        )
        .unwrap();
    let source = harness.scene().document().to_toml().unwrap();
    harness.state.scene = Some(
        EditorScene::parse(
            VirtualPath::parse("inspector.rvescene").unwrap(),
            &source,
            crate::scene_edit::no_prefabs(),
        )
        .unwrap(),
    );
    harness.scene_mut().select(Some("camera"));

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Box"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Sphere"));

    let shape = harness
        .scene()
        .object("camera")
        .unwrap()
        .acoustic_shape
        .as_ref()
        .unwrap();
    assert_eq!(shape.shape, engine_scene::AcousticShapeKind::Sphere);
    assert!(harness.scene().is_dirty());
    assert!(harness.scene().can_undo());

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Detail"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Proxy"));

    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .acoustic_shape
            .as_ref()
            .unwrap()
            .role,
        Some(engine_scene::AcousticShapeRole::Proxy)
    );
    assert!(harness.scene().is_dirty());
    assert!(harness.scene().can_undo());
    assert!(harness.scene_mut().undo());
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .acoustic_shape
            .as_ref()
            .unwrap()
            .role,
        None
    );
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .acoustic_shape
            .as_ref()
            .unwrap()
            .shape,
        engine_scene::AcousticShapeKind::Sphere
    );
    assert!(harness.scene_mut().undo());
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .acoustic_shape
            .as_ref()
            .unwrap()
            .shape,
        engine_scene::AcousticShapeKind::Box
    );
}

#[test]
fn showing_an_audio_source_places_pitch_and_loop_on_separate_rows() {
    let mut harness = Harness::new();
    let audio = engine_scene::AudioSourceComponent::with_clip(
        VirtualPath::parse("/audio/test.wav").unwrap(),
    );
    harness
        .scene_mut()
        .set_component("camera", crate::scene_edit::Component::AudioSource(audio))
        .unwrap();
    harness.scene_mut().select(Some("camera"));

    let frame = inspector_frame(&mut harness, Vec::new());
    assert_ne!(
        position_of(&frame, "Pitch").y,
        position_of(&frame, "Loop").y
    );
}

struct TemporaryAudioProject(std::path::PathBuf);

impl TemporaryAudioProject {
    fn with_events(harness: &mut Harness, events: &[(&str, &str)]) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = std::env::temp_dir().join(format!(
            "rve-editor-audio-ui-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&parent).unwrap();
        let root = crate::new_project::create_project("Fixture", &parent).unwrap();
        for (path, source) in events {
            let file = root.join("Assets").join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, source).unwrap();
        }
        harness.state.project = Some(OpenProject::open(&root).unwrap());
        harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
            name: "audio".to_owned(),
            path: "audio".to_owned(),
            is_dir: true,
            children: events
                .iter()
                .map(|(path, _)| crate::assets_fs::AssetEntry {
                    name: Path::new(path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    path: (*path).to_owned(),
                    is_dir: false,
                    children: Vec::new(),
                })
                .collect(),
        }];
        Self(parent)
    }
}

impl Drop for TemporaryAudioProject {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn changing_between_sound_events_discards_parameters_absent_from_the_new_event() {
    let mut harness = Harness::new();
    let _project = TemporaryAudioProject::with_events(
        &mut harness,
        &[
            (
                "audio/old.rvesound",
                "root = { clip = { path = \"/audio/hit.wav\" } }\n[parameters.impact]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n[parameters.shared]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n",
            ),
            (
                "audio/new.rvesound",
                "root = { clip = { path = \"/audio/hit.wav\" } }\n[parameters.shared]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n[parameters.new]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n",
            ),
        ],
    );
    let mut audio = engine_scene::AudioSourceComponent::with_clip(
        VirtualPath::parse("/audio/old.rvesound").unwrap(),
    );
    audio.params.insert("impact".to_owned(), 0.25);
    audio.params.insert("shared".to_owned(), 0.75);
    harness
        .scene_mut()
        .set_component("camera", crate::scene_edit::Component::AudioSource(audio))
        .unwrap();
    harness.scene_mut().select(Some("camera"));

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "audio/old.rvesound"));
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "audio/new.rvesound"));

    let audio = harness
        .scene()
        .object("camera")
        .unwrap()
        .audio_source
        .as_ref()
        .unwrap();
    assert_eq!(audio.clip.as_str(), "audio/new.rvesound");
    assert_eq!(audio.params, [("shared".to_owned(), 0.75)].into());
}

#[test]
fn showing_out_of_range_audio_event_parameter_does_not_write_an_undo_edit() {
    let mut harness = Harness::new();
    let _project = TemporaryAudioProject::with_events(
        &mut harness,
        &[(
            "audio/gain.rvesound",
            "root = { clip = { path = \"/audio/hit.wav\" } }\n[parameters.gain]\nmin = 0.0\nmax = 1.0\ndefault = 0.5\n",
        )],
    );
    let mut audio = engine_scene::AudioSourceComponent::with_clip(
        VirtualPath::parse("/audio/gain.rvesound").unwrap(),
    );
    audio.params.insert("gain".to_owned(), 2.0);
    harness
        .scene_mut()
        .set_component("camera", crate::scene_edit::Component::AudioSource(audio))
        .unwrap();
    harness.scene_mut().select(Some("camera"));

    let revision = harness.scene().revision();
    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Event parameters"));
    for _ in 0..2 {
        inspector_frame(&mut harness, Vec::new());
    }

    assert_eq!(harness.scene().revision(), revision);
    assert_eq!(
        harness
            .scene()
            .object("camera")
            .unwrap()
            .audio_source
            .as_ref()
            .unwrap()
            .params["gain"],
        2.0
    );
}

#[test]
fn sound_event_audio_sources_lock_settings_owned_by_the_event() {
    assert!(inspector::audio_source_settings_overridden_by_event(
        "audio/hit.rvesound"
    ));
    assert!(inspector::audio_source_settings_overridden_by_event(
        "audio/hit.RVESOUND"
    ));
    assert!(!inspector::audio_source_settings_overridden_by_event(
        "audio/hit.wav"
    ));
    assert!(!inspector::audio_source_settings_overridden_by_event(
        "audio/hit.ogg"
    ));
}

/// Слайдеры показывают значения с округлением, но сам показ не должен округлять и записывать
/// значения: угол конуса в радианах, размер солнца и fade in с «некруглыми» значениями.
#[test]
fn showing_slider_fields_keeps_unrounded_values_unchanged() {
    let mut harness = Harness::new();
    let scene = harness.scene_mut();
    let emitter = scene.create_object(&NewObject::Empty, None).unwrap();
    scene
        .edit_object(&emitter, None, |object| {
            object.particle_emitter = Some(engine_scene::ParticleEmitterComponent {
                shape: engine_scene::ParticleShapeComponent::Cone {
                    angle: 0.3,
                    radius: 0.1,
                },
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
    // set_component объявляет клип в [[assets]] сцены.
    scene
        .set_component(
            &emitter,
            crate::scene_edit::Component::AudioSource(engine_scene::AudioSourceComponent {
                fade_in: 0.123_456,
                spatial_blend: 0.333_333,
                ..engine_scene::AudioSourceComponent::with_clip(
                    VirtualPath::parse("/audio/hum.wav").unwrap(),
                )
            }),
        )
        .unwrap();
    let sky = scene.create_object(&NewObject::Environment, None).unwrap();
    scene
        .edit_object(&sky, None, |object| {
            let environment = object.environment.as_mut().unwrap();
            environment.procedural.as_mut().unwrap().sun_size_deg = 1.234_567;
            Ok(())
        })
        .unwrap();
    let before = harness.scene().document().to_toml().unwrap();
    let revision = harness.scene().revision();
    for selected in [emitter.as_str(), sky.as_str()] {
        harness.scene_mut().select(Some(selected));
        for _ in 0..2 {
            harness.panel(Vec::new(), inspector::show);
        }
    }
    assert_eq!(harness.scene().revision(), revision);
    assert_eq!(harness.scene().document().to_toml().unwrap(), before);
}

#[test]
fn start_screen_opens_an_existing_recent_project_and_skips_missing_ones() {
    let mut harness = Harness::new();
    harness.state.scene = None;
    let demo = std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../examples/demo-game"
    ));
    let missing = std::path::PathBuf::from("this/project/does/not/exist");
    harness.state.recent_projects = vec![missing, demo.clone()];
    harness.panel(Vec::new(), show_welcome);
    harness.state.recent_checks.wait(0);
    // Строки списка находятся просмотром центра экрана сверху вниз.
    for y in (240..720).step_by(4) {
        harness.click(pos2(640.0, y as f32), show_welcome);
        // Выше списка находится кнопка Open Project.
        harness
            .state
            .actions
            .retain(|action| *action != Action::OpenProject);
        if !harness.state.actions.is_empty() {
            break;
        }
    }
    assert_eq!(harness.state.actions, [Action::OpenProjectAt(demo.clone())]);

    // Кнопка Remove Missing — последняя строка списка.
    harness.state.actions.clear();
    for y in (240..720).step_by(4).rev() {
        harness.click(pos2(640.0, y as f32), show_welcome);
        if harness.state.recent_projects.len() == 1 {
            break;
        }
    }
    assert_eq!(harness.state.recent_projects, [demo]);
    assert!(harness.state.actions.is_empty());
}

#[test]
fn recovery_prompt_offers_restore_and_blocks_escape() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.state.recovery_prompt = Some(crate::state::RecoveryPrompt {
        scene: None,
        copies: vec![crate::state::RecoveryCopy {
            contents: String::new(),
            saved_at: std::time::SystemTime::now(),
            restore_error: None,
        }],
        errors: Vec::new(),
    });
    harness.press(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(harness.scene().selection(), Some("camera"));

    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    // Окно получает размер на втором кадре: надписи первого кадра могут отсутствовать.
    frame(&mut harness, Vec::new());
    let shapes = frame(&mut harness, Vec::new());
    let at = find_text(&shapes, "Restore").expect("Restore is shown");
    frame(&mut harness, vec![Event::PointerMoved(at)]);
    frame(&mut harness, vec![button(at, PointerButton::Primary, true)]);
    frame(
        &mut harness,
        vec![button(at, PointerButton::Primary, false)],
    );
    assert_eq!(harness.state.actions, [Action::RestoreAutosave(0)]);
}

#[test]
fn recovery_prompt_offers_a_restore_for_each_copy_and_shows_its_failure() {
    let mut harness = Harness::new();
    let copy = |contents: &str, restore_error: Option<&str>| crate::state::RecoveryCopy {
        contents: contents.to_owned(),
        saved_at: std::time::SystemTime::now(),
        restore_error: restore_error.map(str::to_owned),
    };
    harness.state.recovery_prompt = Some(crate::state::RecoveryPrompt {
        scene: None,
        copies: vec![
            copy("newest", Some("строка 1: ошибка разбора")),
            copy("older", None),
        ],
        errors: Vec::new(),
    });

    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    // Окно получает размер на втором кадре: надписи первого кадра могут отсутствовать.
    frame(&mut harness, Vec::new());
    let shapes = frame(&mut harness, Vec::new());
    assert!(find_text(&shapes, "Последняя").is_some());
    assert!(find_text(&shapes, "Предыдущая").is_some());
    assert!(find_text(&shapes, "строка 1: ошибка разбора").is_some());

    let restores = find_all_text(&shapes, "Restore");
    assert_eq!(restores.len(), 2);
    let at = restores[1];
    frame(&mut harness, vec![Event::PointerMoved(at)]);
    frame(&mut harness, vec![button(at, PointerButton::Primary, true)]);
    frame(
        &mut harness,
        vec![button(at, PointerButton::Primary, false)],
    );
    assert_eq!(harness.state.actions, [Action::RestoreAutosave(1)]);
}

#[test]
fn recovery_prompt_shows_read_errors_without_restore_and_keep_emits_keep() {
    let mut harness = Harness::new();
    let error = "/project/.rve/editor/autosave/~untitled.autosave: Is a directory (os error 21)";
    harness.state.recovery_prompt = Some(crate::state::RecoveryPrompt {
        scene: None,
        copies: Vec::new(),
        errors: vec![error.to_owned()],
    });

    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    // Окно получает размер на втором кадре: надписи первого кадра могут отсутствовать.
    frame(&mut harness, Vec::new());
    let shapes = frame(&mut harness, Vec::new());
    assert!(find_text(&shapes, error).is_some(), "read error is shown");
    assert!(find_text(&shapes, "Restore").is_none());

    let at = find_text(&shapes, "Keep").expect("Keep is shown");
    frame(&mut harness, vec![Event::PointerMoved(at)]);
    frame(&mut harness, vec![button(at, PointerButton::Primary, true)]);
    frame(
        &mut harness,
        vec![button(at, PointerButton::Primary, false)],
    );
    assert_eq!(harness.state.actions, [Action::KeepAutosave]);
}

#[test]
fn project_repair_lists_problems_offers_repair_and_then_shows_progress() {
    use crate::project_repair::{ProjectRepairDialog, RepairPhase, RepairPlan, RepairStep};
    let mut harness = Harness::new();
    harness.state.project_repair = Some(ProjectRepairDialog::new(
        "broken".into(),
        RepairPlan {
            steps: vec![RepairStep::CreateBootstrap {
                title: "Game".to_owned(),
            }],
            warnings: vec!["предупреждение восстановления".to_owned()],
        },
    ));

    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    // Окно получает размер на втором кадре: надписи первого кадра могут отсутствовать.
    frame(&mut harness, Vec::new());
    let shapes = frame(&mut harness, Vec::new());
    assert!(find_text(&shapes, "• Создать bootstrap.rves").is_some());
    assert!(find_text(&shapes, "предупреждение восстановления").is_some());
    assert!(find_text(&shapes, "Open without repair").is_some());
    let at = find_text(&shapes, "Repair").expect("Repair is shown");
    frame(&mut harness, vec![Event::PointerMoved(at)]);
    frame(&mut harness, vec![button(at, PointerButton::Primary, true)]);
    frame(
        &mut harness,
        vec![button(at, PointerButton::Primary, false)],
    );
    assert_eq!(harness.state.actions, [Action::RepairProject]);

    harness.state.project_repair.as_mut().unwrap().phase = RepairPhase::Running { done: 0 };
    let shapes = frame(&mut harness, Vec::new());
    assert!(find_text(&shapes, "Создать bootstrap.rves").is_some());
    assert!(find_text(&shapes, "Repair").is_none());
}

#[test]
fn status_bar_summarises_the_scene_and_play_frame_rate() {
    let mut harness = Harness::new();
    assert_eq!(scene_status(&harness.state, 0.02), "untitled  |  2 objects");
    harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    assert_eq!(
        scene_status(&harness.state, 0.02),
        "untitled  |  * unsaved  |  3 objects  |  50 FPS"
    );
    harness.state.play.as_mut().unwrap().set_paused(true);
    assert!(scene_status(&harness.state, 0.02).ends_with("Paused"));
    harness.state.scene = None;
    assert_eq!(scene_status(&harness.state, 0.02), "");
}

#[test]
fn ctrl_shift_z_redoes_instead_of_undoing() {
    let mut harness = Harness::new();
    let id = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness.press(egui::Key::Z, Modifiers::COMMAND);
    assert!(harness.scene().object(&id).is_none());
    harness.press(egui::Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(harness.scene().object(&id).is_some());
    assert!(!harness.scene().can_redo());
}

#[test]
fn escape_that_closes_a_text_field_keeps_the_selection() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    let text_id = egui::Id::new("search");
    let mut text = String::new();
    let mut frame = |harness: &mut Harness, events: Vec<Event>, focus: bool| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness.ctx.run_ui(input, |ui| {
            toolbar::handle_shortcuts(ui.ctx(), state);
            ui.add(egui::TextEdit::singleline(&mut text).id(text_id));
            if focus {
                ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
            }
            // Как в конце `ui::show`.
            state.text_focused_last_frame = ui.ctx().egui_wants_keyboard_input();
        });
        output.textures_delta.clear();
    };
    frame(&mut harness, Vec::new(), true);
    frame(&mut harness, Vec::new(), false);
    // egui снимает фокус по Esc до построения UI этого кадра.
    frame(&mut harness, vec![key(egui::Key::Escape)], false);
    assert_eq!(harness.scene().selection(), Some("camera"));
    // Следующий Esc вне поля снимает выделение.
    frame(&mut harness, vec![key(egui::Key::Escape)], false);
    assert_eq!(harness.scene().selection(), None);
}

#[test]
fn shortcuts_do_not_edit_the_scene_behind_a_modal() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.state.recovery_prompt = Some(crate::state::RecoveryPrompt {
        scene: None,
        copies: Vec::new(),
        errors: Vec::new(),
    });
    harness.press(egui::Key::D, Modifiers::COMMAND);
    harness.press(egui::Key::Delete, Modifiers::NONE);
    assert_eq!(harness.scene().document().objects.len(), 2);
    assert!(!harness.scene().is_dirty());
}

#[test]
fn losing_the_selection_mid_drag_starts_a_new_history_entry() {
    let (mut harness, id) = harness_with_cube();
    harness.scene_mut().select(Some(id.as_str()));
    harness.panel(Vec::new(), scene_view::show);
    let grab = y_handle_grab(&harness);
    harness.panel(vec![Event::PointerMoved(grab)], scene_view::show);
    harness.panel(
        vec![button(grab, PointerButton::Primary, true)],
        scene_view::show,
    );
    for step in 1..=3 {
        let at = grab - vec2(0.0, 20.0 * step as f32);
        harness.panel(vec![Event::PointerMoved(at)], scene_view::show);
    }
    assert!(harness.state.gizmo_drag.is_some());
    let dragged = harness.scene().object(&id).unwrap().transform;
    harness.scene_mut().select(None);
    harness.panel(Vec::new(), scene_view::show);
    assert!(harness.state.gizmo_drag.is_none());

    let key = format!("{id}/gizmo");
    let moved = engine_scene::SceneTransform {
        position: [9.0, 9.0, 9.0].into(),
        ..dragged
    };
    harness
        .scene_mut()
        .set_transforms(&[(id.clone(), moved)], Some(&key))
        .unwrap();
    assert!(harness.scene_mut().undo());
    assert_eq!(
        harness.scene().object(&id).unwrap().transform.position,
        dragged.position
    );
}

#[test]
fn ctrl_d_duplicates_the_selection() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.press(egui::Key::D, Modifiers::COMMAND);
    let scene = harness.scene();
    assert_eq!(scene.document().objects.len(), 3);
    let copy = scene.selection().unwrap();
    assert_ne!(copy, "camera");
    assert!(scene.object(copy).unwrap().camera.is_some());
}

#[test]
fn f2_starts_renaming_and_escape_clears_the_selection() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.press(egui::Key::F2, Modifiers::NONE);
    assert_eq!(
        harness.state.hierarchy_rename,
        Some(("camera".to_owned(), "Camera".to_owned()))
    );
    harness.state.hierarchy_rename = None;
    harness.press(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(harness.scene().selection(), None);
}

#[test]
fn escape_keeps_the_selection_while_a_dialog_is_open_or_playing() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.state.project_dialog = Some(project_panel::ProjectDialog::NewFolder {
        folder: String::new(),
        name: String::new(),
    });
    harness.press(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(harness.scene().selection(), Some("camera"));

    harness.state.project_dialog = None;
    let document = harness.scene().document().clone();
    harness.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    harness.press(egui::Key::Escape, Modifiers::NONE);
    harness.press(egui::Key::F2, Modifiers::NONE);
    assert_eq!(harness.scene().selection(), Some("camera"));
    assert_eq!(harness.state.hierarchy_rename, None);
}

#[test]
fn dropping_a_model_on_the_scene_places_it_on_the_floor_under_the_cursor() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("models/a.fbx", "");
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.panel(Vec::new(), scene_view::show);
    let at = pos2(640.0, 500.0);
    harness.panel(vec![Event::PointerMoved(at)], scene_view::show);
    egui::DragAndDrop::set_payload(&harness.ctx, AssetDrag("models/a.fbx".to_owned()));
    harness.panel(
        vec![button(at, PointerButton::Primary, false)],
        scene_view::show,
    );

    let id = harness.state.pending_frame.clone().unwrap();
    let position = harness
        .scene()
        .object(&id)
        .unwrap()
        .transform
        .position
        .to_array();
    assert_eq!(position[1], 0.0);
    let [width, height] = harness.state.scene_view.size;
    let view_projection = harness.state.camera.camera().view_projection(width, height);
    let [u, v] = project_point(view_projection, Vec3::from_array(position)).unwrap();
    assert!((u - 0.5).abs() < 0.02, "{u}");
    assert!(v > 0.6, "{v}");
}

#[test]
fn game_view_shows_the_image_and_takes_a_camera_from_the_scene() {
    let mut harness = Harness::new();
    harness.panel(Vec::new(), game_view::show);
    assert!(harness.state.game_view.visible);
    assert!(harness.state.game_view.size[0] > 0);
    assert_eq!(harness.state.game_camera.as_deref(), Some("camera"));

    // Камера исчезла из сцены: вкладка возвращается к первой.
    harness.state.game_camera = Some("deleted".to_owned());
    harness.panel(Vec::new(), game_view::show);
    assert_eq!(harness.state.game_camera.as_deref(), Some("camera"));

    harness.state.scene = None;
    harness.state.game_view.visible = false;
    harness.panel(Vec::new(), game_view::show);
    assert!(!harness.state.game_view.visible);
}

#[test]
fn scene_and_game_views_keep_independent_debug_modes() {
    let mut harness = Harness::new();
    harness.state.scene_view.debug_view = engine_render::DebugView::Normals;
    harness.state.game_view.debug_view = engine_render::DebugView::ShadowCascades;

    harness.panel(Vec::new(), scene_view::show);
    harness.panel(Vec::new(), game_view::show);

    assert_eq!(
        harness.state.scene_view.debug_view,
        engine_render::DebugView::Normals
    );
    assert_eq!(
        harness.state.game_view.debug_view,
        engine_render::DebugView::ShadowCascades
    );
}

/// Центр первой надписи `text` среди фигур кадра.
fn find_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<Pos2> {
    find_all_text(shapes, text).into_iter().next()
}

/// Центры всех надписей `text` среди фигур кадра, в порядке отрисовки.
fn find_all_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<Pos2> {
    fn visit(shape: &egui::Shape, text: &str, found: &mut Vec<Pos2>) {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                found.push(shape.pos + shape.galley.rect.center().to_vec2());
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, text, found);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, text, &mut found);
    }
    found
}

#[test]
fn build_player_menu_item_queues_the_action() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness
            .ctx
            .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    let mut click = |harness: &mut Harness, text: &str| {
        let shapes = frame(harness, Vec::new());
        let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
        frame(harness, vec![Event::PointerMoved(at)]);
        frame(harness, vec![button(at, PointerButton::Primary, true)]);
        frame(harness, vec![button(at, PointerButton::Primary, false)]);
    };
    click(&mut harness, "File");
    click(&mut harness, "Build Player…");
    assert_eq!(
        harness.state.actions,
        [crate::state::Action::BuildPlayer { with_server: false }]
    );
    harness.state.actions.clear();
    click(&mut harness, "File");
    click(&mut harness, "Build Player with Server…");
    assert_eq!(
        harness.state.actions,
        [crate::state::Action::BuildPlayer { with_server: true }]
    );
}

#[test]
fn player_settings_debug_and_cancel_hit_the_real_modal_without_starting_a_job() {
    let mut harness = Harness::new();
    let root = std::env::temp_dir().join(format!(
        "rve-build-dialog-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("Assets")).unwrap();
    std::fs::write(root.join("project.rveproject"),
        "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n").unwrap();
    harness.state.project = Some(OpenProject::open(&root).unwrap());
    let mut dock = default_layout();
    let new_settings = || crate::build::BuildSettings {
        folder: root.join("builds").display().to_string(),
        with_server: true,
        profile: crate::build::BuildProfile::Release,
        tool_error: None,
        debug_error: None,
        error: None,
    };
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let mut out = harness
            .ctx
            .run_ui(input, |ui| super::show(ui, &mut harness.state, &mut dock));
        out.textures_delta.clear();
        out.shapes
    };
    let mut click = |h: &mut Harness, text: &str| {
        // The first sizing pass of a fresh modal is invisible.
        frame(h, Vec::new());
        let shapes = frame(h, Vec::new());
        let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
        frame(h, vec![Event::PointerMoved(at)]);
        frame(h, vec![button(at, PointerButton::Primary, true)]);
        frame(h, vec![button(at, PointerButton::Primary, false)]);
    };
    harness.state.build_settings = Some(new_settings());
    click(&mut harness, "Debug");
    assert_eq!(
        harness.state.build_settings.as_ref().unwrap().profile,
        crate::build::BuildProfile::Debug
    );
    click(&mut harness, "Cancel");
    assert!(harness.state.build_settings.is_none() && harness.state.actions.is_empty());
    harness.state.build_settings = Some(new_settings());
    click(&mut harness, "Debug");
    click(&mut harness, "Build");
    if !cfg!(any(windows, target_os = "macos")) {
        assert!(harness.state.actions.is_empty() && harness.state.build_settings.is_some());
        std::fs::remove_dir_all(root).unwrap();
        return;
    }
    assert_eq!(
        harness.state.actions,
        [Action::BuildPlayerAt {
            output: root
                .join("builds")
                .join(&harness.state.project.as_ref().unwrap().settings.id),
            with_server: true,
            profile: crate::build::BuildProfile::Debug,
        }]
    );
    assert!(harness.state.build.is_none());
    assert!(!root.join("builds").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn new_project_menu_item_queues_the_action() {
    let mut harness = Harness::new();
    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness
            .ctx
            .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    let mut click = |harness: &mut Harness, text: &str| {
        let shapes = frame(harness, Vec::new());
        let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
        frame(harness, vec![Event::PointerMoved(at)]);
        frame(harness, vec![button(at, PointerButton::Primary, true)]);
        frame(harness, vec![button(at, PointerButton::Primary, false)]);
    };
    click(&mut harness, "File");
    click(&mut harness, "New Project…");
    assert_eq!(harness.state.actions, [crate::state::Action::NewProject]);
}

#[test]
fn stop_button_cancels_a_play_request_waiting_for_script_build() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    harness.state.pending_play = true;
    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness
            .ctx
            .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    let shapes = frame(&mut harness, Vec::new());
    let at = find_text(&shapes, "Stop").unwrap_or_else(|| panic!("Stop not shown"));
    frame(&mut harness, vec![Event::PointerMoved(at)]);
    frame(&mut harness, vec![button(at, PointerButton::Primary, true)]);
    frame(
        &mut harness,
        vec![button(at, PointerButton::Primary, false)],
    );
    assert_eq!(harness.state.actions, [crate::state::Action::Stop]);
}

/// Все надписи кадра, для поиска виджетов в тестах.
fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Pos2)> {
    fn visit(shape: &egui::Shape, out: &mut Vec<(String, Pos2)>) {
        match shape {
            egui::Shape::Text(shape) => out.push((
                shape.galley.text().to_owned(),
                shape.pos + shape.galley.rect.center().to_vec2(),
            )),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

const SPEED_SCRIPT: &str = "scripts/rotate.lua";

fn speed_schema() -> engine_scene::ParamSchema {
    engine_scene::ParamSchema::new(vec![engine_scene::ParamSpec {
        name: "speed".to_owned(),
        kind: engine_scene::ParamKind::Float,
        default: engine_scene::ParamValue::Float(30.0),
        min: Some(0.0),
        max: Some(360.0),
        label: Some("Speed".to_owned()),
    }])
    .unwrap()
}

/// Камера с lite-скриптом выбрана; схема скрипта уже в кэше.
fn harness_with_script(schema: Option<engine_scene::ParamSchema>) -> Harness {
    let mut harness = Harness::new();
    let path = VirtualPath::parse(SPEED_SCRIPT).unwrap();
    let scene = harness.scene_mut();
    scene.add_lite_script("camera", path).unwrap();
    scene.select(Some("camera"));
    harness
        .state
        .lite_schemas
        .insert(SPEED_SCRIPT.to_owned(), Ok(schema));
    harness
}

fn inspector_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| inspector::show(ui, state));
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn script_params(harness: &Harness) -> BTreeMap<String, engine_scene::ParamValue> {
    harness.scene().object("camera").unwrap().lite_scripts[0]
        .params
        .clone()
}

fn reference_schema() -> engine_scene::ParamSchema {
    engine_scene::ParamSchema::new(vec![
        engine_scene::ParamSpec {
            name: "target".to_owned(),
            kind: engine_scene::ParamKind::Object,
            default: engine_scene::ParamValue::Object(String::new()),
            min: None,
            max: None,
            label: Some("Target".to_owned()),
        },
        engine_scene::ParamSpec {
            name: "model".to_owned(),
            kind: engine_scene::ParamKind::Asset(Some(engine_scene::AssetKind::Model)),
            default: engine_scene::ParamValue::String(String::new()),
            min: None,
            max: None,
            label: Some("Model".to_owned()),
        },
    ])
    .unwrap()
}

fn reference_fields(texts: &[(String, Pos2)]) -> Vec<Pos2> {
    texts
        .iter()
        .filter(|(text, _)| text == "◉ None" || text == "▧ None")
        .map(|(_, at)| *at)
        .collect()
}

fn drop_payload<T: Clone + Send + Sync + 'static>(harness: &mut Harness, at: Pos2, payload: T) {
    inspector_frame(harness, vec![Event::PointerMoved(at)]);
    egui::DragAndDrop::set_payload(&harness.ctx, payload);
    inspector_frame(harness, vec![button(at, PointerButton::Primary, false)]);
}

#[test]
fn inspector_reference_fields_accept_object_and_asset_drops_and_register_assets() {
    let mut harness = harness_with_script(Some(reference_schema()));
    let target = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness
        .scene_mut()
        .edit_object(&target, None, |object| {
            object.name = Some("Reference Target".to_owned());
            Ok(())
        })
        .unwrap();
    harness.scene_mut().select(Some("camera"));
    harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
        name: "models".to_owned(),
        path: "models".to_owned(),
        is_dir: true,
        children: vec![crate::assets_fs::AssetEntry {
            name: "target.fbx".to_owned(),
            path: "models/target.fbx".to_owned(),
            is_dir: false,
            children: Vec::new(),
        }],
    }];

    let fields = reference_fields(&inspector_frame(&mut harness, Vec::new()));
    assert_eq!(fields.len(), 2);
    drop_payload(&mut harness, fields[0], ObjectDrag(target.clone()));
    drop_payload(
        &mut harness,
        fields[1],
        AssetDrag("models/target.fbx".to_owned()),
    );

    let params = script_params(&harness);
    assert_eq!(params["target"], engine_scene::ParamValue::Object(target));
    assert_eq!(
        params["model"],
        engine_scene::ParamValue::Asset(VirtualPath::parse("models/target.fbx").unwrap())
    );
    assert!(
        harness
            .scene()
            .document()
            .assets
            .iter()
            .any(|asset| asset.path.as_str() == "models/target.fbx")
    );
    assert_eq!(harness.state.current_folder, "models");
    assert_eq!(
        harness.state.project_selection.as_deref(),
        Some("models/target.fbx")
    );
}

#[test]
fn inspector_reference_field_rejects_wrong_payload_types() {
    let mut harness = harness_with_script(Some(reference_schema()));
    let fields = reference_fields(&inspector_frame(&mut harness, Vec::new()));
    drop_payload(
        &mut harness,
        fields[0],
        AssetDrag("models/target.fbx".to_owned()),
    );
    drop_payload(&mut harness, fields[1], ObjectDrag("camera".to_owned()));
    assert!(script_params(&harness).is_empty());
}

#[test]
fn inspector_clears_empty_reference_by_removing_its_parameter_key() {
    let mut harness = harness_with_script(Some(reference_schema()));
    let target = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness.scene_mut().select(Some("camera"));
    let fields = reference_fields(&inspector_frame(&mut harness, Vec::new()));
    drop_payload(&mut harness, fields[0], ObjectDrag(target));
    assert!(script_params(&harness).contains_key("target"));

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "✕"));

    assert!(!script_params(&harness).contains_key("target"));
}

#[test]
fn inspector_reference_picker_selects_and_id_changes_rewrite_the_reference() {
    let mut harness = harness_with_script(Some(reference_schema()));
    let target = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness
        .scene_mut()
        .edit_object(&target, None, |object| {
            object.name = Some("Picker Target".to_owned());
            Ok(())
        })
        .unwrap();
    harness.scene_mut().select(Some("camera"));
    let frame = inspector_frame(&mut harness, Vec::new());
    let fields = reference_fields(&frame);
    let picker = position_of(&frame, "⊙");
    inspector_click(&mut harness, picker);
    let menu = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&menu, "Picker Target"));
    assert_eq!(
        script_params(&harness)["target"],
        engine_scene::ParamValue::Object(target.clone())
    );
    assert_eq!(fields.len(), 2);

    harness
        .scene_mut()
        .change_id(&target, "renamed_target")
        .unwrap();
    assert_eq!(
        script_params(&harness)["target"],
        engine_scene::ParamValue::Object("renamed_target".to_owned())
    );
}

fn position_of(texts: &[(String, Pos2)], text: &str) -> Pos2 {
    texts
        .iter()
        .find(|(found, _)| found == text)
        .map(|(_, at)| *at)
        .unwrap_or_else(|| {
            panic!(
                "{text:?} not in {:?}",
                texts.iter().map(|t| &t.0).collect::<Vec<_>>()
            )
        })
}

fn last_position_of(texts: &[(String, Pos2)], text: &str) -> Pos2 {
    texts
        .iter()
        .rev()
        .find(|(found, _)| found == text)
        .map(|(_, at)| *at)
        .unwrap_or_else(|| position_of(texts, text))
}

fn inspector_click(harness: &mut Harness, at: Pos2) {
    inspector_frame(harness, vec![Event::PointerMoved(at)]);
    inspector_frame(harness, vec![button(at, PointerButton::Primary, true)]);
    inspector_frame(harness, vec![button(at, PointerButton::Primary, false)]);
    inspector_frame(harness, Vec::new());
}

fn inspector_drag(harness: &mut Harness, from: Pos2, to: Pos2) {
    inspector_frame(harness, vec![Event::PointerMoved(from)]);
    inspector_frame(harness, vec![button(from, PointerButton::Primary, true)]);
    for step in 1..=4 {
        let at = from + (to - from) * (step as f32 / 4.0);
        inspector_frame(harness, vec![Event::PointerMoved(at)]);
    }
    inspector_frame(harness, vec![button(to, PointerButton::Primary, false)]);
    inspector_frame(harness, Vec::new());
}

fn row_value_position(texts: &[(String, Pos2)], label: &str) -> Pos2 {
    let label_position = position_of(texts, label);
    texts
        .iter()
        .filter(|(_, position)| {
            position.x > label_position.x && (position.y - label_position.y).abs() < 3.0
        })
        .map(|(_, position)| *position)
        .max_by(|left, right| left.x.total_cmp(&right.x))
        .unwrap_or_else(|| panic!("no value on the {label:?} row: {texts:?}"))
}

#[test]
fn schema_field_shows_the_default_and_writes_the_key_only_after_an_edit() {
    let mut harness = harness_with_script(Some(speed_schema()));
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    position_of(&texts, "Speed");
    let value = position_of(&texts, "30");
    assert!(script_params(&harness).is_empty());
    assert!(texts.iter().all(|(text, _)| text != "Add"));

    inspector_frame(&mut harness, vec![Event::PointerMoved(value)]);
    inspector_frame(
        &mut harness,
        vec![button(value, PointerButton::Primary, true)],
    );
    for step in 1..=4 {
        inspector_frame(
            &mut harness,
            vec![Event::PointerMoved(value + vec2(10.0 * step as f32, 0.0))],
        );
    }
    inspector_frame(
        &mut harness,
        vec![button(
            value + vec2(40.0, 0.0),
            PointerButton::Primary,
            false,
        )],
    );
    let params = script_params(&harness);
    let Some(engine_scene::ParamValue::Float(speed)) = params.get("speed") else {
        panic!("{params:?}");
    };
    assert!(*speed > 30.0 && *speed <= 360.0, "{speed}");
}

#[test]
fn bounded_schema_field_is_a_slider_and_one_drag_is_one_undo_step() {
    let mut harness = harness_with_script(Some(speed_schema()));
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    let label = position_of(&texts, "Speed");
    let value = position_of(&texts, "30");
    // Полоса слайдера лежит между меткой и полем значения: нажатие на ней сразу ставит значение
    // по позиции, затем перетаскивание к правому краю полосы.
    let track = Pos2::new(label.x + (value.x - label.x) * 0.5, value.y + 4.0);
    let right = Pos2::new(value.x - 20.0, track.y);
    inspector_frame(&mut harness, vec![Event::PointerMoved(track)]);
    inspector_frame(
        &mut harness,
        vec![button(track, PointerButton::Primary, true)],
    );
    let pressed = match script_params(&harness).get("speed") {
        Some(engine_scene::ParamValue::Float(speed)) => *speed,
        other => panic!("{other:?}"),
    };
    assert!(pressed > 30.0, "{pressed}");
    inspector_frame(&mut harness, vec![Event::PointerMoved(right)]);
    inspector_frame(
        &mut harness,
        vec![button(right, PointerButton::Primary, false)],
    );
    let Some(engine_scene::ParamValue::Float(speed)) =
        script_params(&harness).get("speed").cloned()
    else {
        panic!("speed was not written");
    };
    assert!(speed > pressed && speed <= 360.0, "{pressed} -> {speed}");

    assert!(harness.scene_mut().undo());
    assert!(script_params(&harness).is_empty());
}

#[test]
fn reset_removes_the_key_and_returns_the_default() {
    let mut harness = harness_with_script(Some(speed_schema()));
    harness
        .scene_mut()
        .edit_object("camera", None, |object| {
            object.lite_scripts[0]
                .params
                .insert("speed".into(), engine_scene::ParamValue::Float(90.0));
            Ok(())
        })
        .unwrap();
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    position_of(&texts, "90");
    inspector_click(&mut harness, position_of(&texts, "↺"));
    assert!(script_params(&harness).is_empty());
    assert!(harness.scene_mut().undo());
    assert_eq!(script_params(&harness).len(), 1);
}

#[test]
fn reset_uses_schema_default_when_prefab_base_has_the_parameter() {
    let mut harness = Harness::new();
    let prefab_path = VirtualPath::parse("/prefabs/params.rveprefab").unwrap();
    let prefab = "[[assets]]\npath = \"/scripts/rotate.lua\"\n[[objects]]\nid = \"root\"\n[[objects.lite_scripts]]\npath = \"/scripts/rotate.lua\"\nparams = { speed = 90.0 }\n".to_owned();
    harness
        .scene_mut()
        .set_prefab_loader(std::rc::Rc::new(move |path| {
            engine_scene::SceneDocument::parse_prefab(format!("/{}", path.as_str()), &prefab)
        }))
        .unwrap();
    harness
        .scene_mut()
        .create_object(&NewObject::Prefab(prefab_path, [0.0; 3].into()), None)
        .unwrap();
    harness
        .state
        .lite_schemas
        .insert(SPEED_SCRIPT.to_owned(), Ok(Some(speed_schema())));

    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    position_of(&texts, "90");
    inspector_click(&mut harness, position_of(&texts, "↺"));

    let params = &harness.scene().object("params").unwrap().lite_scripts[0].params;
    assert_eq!(params["speed"], engine_scene::ParamValue::Float(30.0));
    let change = harness.scene().object_override("params").unwrap();
    assert_eq!(
        change.lite_params[0].params["speed"],
        engine_scene::ParamValue::Float(30.0)
    );
}

#[test]
fn undeclared_keys_are_marked_and_can_be_removed() {
    let mut harness = harness_with_script(Some(speed_schema()));
    harness
        .scene_mut()
        .edit_object("camera", None, |object| {
            object.lite_scripts[0]
                .params
                .insert("spin".into(), engine_scene::ParamValue::Int(1));
            Ok(())
        })
        .unwrap();
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    let marker = position_of(&texts, "⚠ spin");
    let remove = texts
        .iter()
        .filter(|(text, at)| text == "x" && (at.y - marker.y).abs() < 4.0)
        .map(|(_, at)| *at)
        .next()
        .expect("remove button on the marked row");
    inspector_click(&mut harness, remove);
    assert!(script_params(&harness).is_empty());
}

#[test]
fn without_a_schema_the_free_form_editor_stays() {
    let mut harness = harness_with_script(None);
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    position_of(&texts, "Add");
    assert!(texts.iter().all(|(text, _)| text != "Speed"));
}

fn typed_library() -> engine_script::ScriptLibrary {
    struct Empty;
    impl rve_sdk::Script for Empty {}
    fn factory(_: &rve_sdk::Params) -> Result<Box<dyn rve_sdk::Script>, String> {
        Ok(Box::new(Empty))
    }
    let module = rve_sdk::script_module! {
        "Bobber" => factory { speed: f32 = 1.4 (0.0..=10.0) "Bob speed" },
    };
    // SAFETY: the SDK macro returns an immutable process-lifetime table.
    unsafe { engine_script::ScriptLibrary::from_module(module) }.unwrap()
}

#[test]
fn rust_script_parameters_use_the_library_schema() {
    let mut harness = Harness::new();
    harness.state.library = Some(typed_library());
    let scene = harness.scene_mut();
    scene
        .edit_object("camera", None, |object| {
            object.heavy_scripts.push(engine_scene::HeavyScript {
                name: "Bobber".to_owned(),
                params: BTreeMap::new(),
                enabled: true,
            });
            Ok(())
        })
        .unwrap();
    scene.select(Some("camera"));
    inspector_frame(&mut harness, Vec::new());
    let texts = inspector_frame(&mut harness, Vec::new());
    position_of(&texts, "Bob speed");
    position_of(&texts, "1.4");
}

fn hierarchy_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| hierarchy::show(ui, state));
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

#[test]
fn hierarchy_marks_prefab_instances_and_does_not_drag_their_objects() {
    let mut harness = Harness::new();
    let prefab = "[[objects]]\nid = \"frame\"\n[[objects]]\nid = \"handle\"\nparent = \"frame\"\n";
    let loader: crate::scene_edit::PrefabLoader = std::rc::Rc::new(move |path| {
        engine_scene::SceneDocument::parse_prefab(format!("/{}", path.as_str()), prefab)
    });
    let scene = harness.scene_mut();
    scene.set_prefab_loader(loader).unwrap();
    scene
        .create_object(
            &NewObject::Prefab(
                VirtualPath::parse("/prefabs/door.rveprefab").unwrap(),
                [0.0; 3].into(),
            ),
            None,
        )
        .unwrap();
    hierarchy_frame(&mut harness, Vec::new());
    let texts = hierarchy_frame(&mut harness, Vec::new());
    position_of(&texts, "📦 door");
    let handle = position_of(&texts, "handle");
    let camera = position_of(&texts, "Camera");
    let revision = harness.scene().revision();

    hierarchy_frame(&mut harness, vec![Event::PointerMoved(handle)]);
    hierarchy_frame(
        &mut harness,
        vec![button(handle, PointerButton::Primary, true)],
    );
    for step in 1..=4 {
        let at = handle + (camera - handle) * (step as f32 / 4.0);
        hierarchy_frame(&mut harness, vec![Event::PointerMoved(at)]);
    }
    hierarchy_frame(
        &mut harness,
        vec![button(camera, PointerButton::Primary, false)],
    );
    hierarchy_frame(&mut harness, Vec::new());
    assert_eq!(harness.scene().revision(), revision);
    assert_eq!(
        harness
            .scene()
            .object("door.handle")
            .unwrap()
            .parent
            .as_deref(),
        Some("door")
    );
}

#[test]
fn speed_overlay_shows_a_centered_multiplier_then_expires() {
    let mut h = Harness::new();
    h.state.scene_camera_flying = true;
    h.panel(vec![Event::PointerMoved(SCREEN.center())], scene_view::show);
    let wheel = Event::MouseWheel {
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, -1.0),
        modifiers: Modifiers::NONE,
    };
    let labels = h.labels(vec![wheel], scene_view::show);
    let (_, bounds) = labels.iter().find(|(text, _)| text == "1.2×").unwrap();
    assert!(
        bounds
            .center()
            .distance(h.state.scene_view.rect.unwrap().center())
            < 2.0
    );
    h.time += 1.0;
    assert!(
        h.labels(vec![], scene_view::show)
            .iter()
            .any(|(text, _)| text == "1.2×")
    );
    h.time += 1.0;
    assert!(
        !h.labels(vec![], scene_view::show)
            .iter()
            .any(|(text, _)| text == "1.2×")
    );
}

#[test]
fn scene_flight_wheel_changes_speed_without_zoom_even_after_release() {
    let (mut h, mut dock, _) = play_beside_scene();
    let point = h.state.scene_view.rect.unwrap().center();
    let revision = h.scene().revision();
    let before = h.state.camera;
    full_frame(
        &mut h,
        &mut dock,
        vec![
            Event::PointerMoved(point),
            button(point, PointerButton::Secondary, true),
        ],
    );
    let wheel = |y| Event::MouseWheel {
        phase: egui::TouchPhase::Move,
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, y),
        modifiers: Modifiers::NONE,
    };
    full_frame(&mut h, &mut dock, vec![wheel(1.0)]);
    assert!(h.state.camera.speed < before.speed);
    full_frame(&mut h, &mut dock, vec![wheel(1000.0)]);
    assert_eq!(
        h.state.camera.speed,
        *crate::viewport::camera::SPEED.start()
    );
    full_frame(
        &mut h,
        &mut dock,
        vec![button(point, PointerButton::Secondary, false)],
    );
    full_frame(&mut h, &mut dock, Vec::new());
    assert_eq!(h.state.camera.distance, before.distance);
    assert_eq!(h.scene().revision(), revision);
}

#[test]
fn scene_scroll_modes_and_native_gestures() {
    use crate::gestures::ScrollNavigation as Mode;
    use egui::MouseWheelUnit as Unit;
    for (mode, unit, orbit) in [
        (Mode::Auto, Unit::Point, true),
        (Mode::Auto, Unit::Line, false),
        (Mode::Mouse, Unit::Point, false),
        (Mode::Trackpad, Unit::Line, true),
    ] {
        let mut h = Harness::new();
        h.state.scroll_navigation = mode;
        h.panel(
            vec![Event::PointerMoved(pos2(640.0, 360.0))],
            scene_view::show,
        );
        let before = h.state.camera;
        h.panel(
            vec![Event::MouseWheel {
                phase: egui::TouchPhase::Move,
                unit,
                delta: vec2(20.0, 30.0),
                modifiers: Modifiers::NONE,
            }],
            scene_view::show,
        );
        if orbit {
            assert_ne!(h.state.camera.yaw, before.yaw);
            assert_eq!(h.state.camera.distance, before.distance);
        } else {
            assert_ne!(h.state.camera.distance, before.distance);
            assert_eq!(h.state.camera.yaw, before.yaw);
        }
        assert!(!h.scene().is_dirty());
    }
    let mut h = Harness::new();
    h.panel(
        vec![Event::PointerMoved(pos2(640.0, 360.0))],
        scene_view::show,
    );
    let before = h.state.camera;
    h.panel(
        vec![Event::MouseWheel {
            phase: egui::TouchPhase::Move,
            unit: Unit::Point,
            delta: vec2(20.0, 30.0),
            modifiers: Modifiers::SHIFT,
        }],
        scene_view::show,
    );
    assert_ne!(h.state.camera.target, before.target);
    assert_eq!(h.state.camera.yaw, before.yaw);
    h.panel(vec![Event::Zoom(2.0), Event::Rotate(0.3)], scene_view::show);
    assert_eq!(h.state.camera.distance, before.distance / 2.0);
    assert!((h.state.camera.yaw - (before.yaw - 0.3)).abs() < 1e-5);
}

#[test]
fn scene_navigation_menu_changes_mode() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness
            .ctx
            .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    let mut click = |harness: &mut Harness, text: &str| {
        let shapes = frame(harness, Vec::new());
        let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
        frame(harness, vec![Event::PointerMoved(at)]);
        frame(harness, vec![button(at, PointerButton::Primary, true)]);
        frame(harness, vec![button(at, PointerButton::Primary, false)]);
    };
    click(&mut harness, "Edit");
    click(&mut harness, "Scene Navigation");
    click(&mut harness, "Trackpad (orbit/pan)");
    assert_eq!(
        harness.state.scroll_navigation,
        crate::gestures::ScrollNavigation::Trackpad
    );
}

#[test]
fn alt_command_drag_pans_without_orbit_or_document_edits() {
    let mut h = Harness::new();
    let start = pos2(200.0, 200.0);
    let end = start + vec2(80.0, 35.0);
    let mods = Modifiers {
        alt: true,
        command: true,
        ..Modifiers::NONE
    };
    let before = h.state.camera;
    h.panel(vec![Event::PointerMoved(start)], scene_view::show);
    let mut press = button(start, PointerButton::Primary, true);
    if let Event::PointerButton { modifiers, .. } = &mut press {
        *modifiers = mods;
    }
    h.panel(vec![Event::ModifiersChanged(mods), press], scene_view::show);
    h.panel(vec![Event::PointerMoved(end)], scene_view::show);
    h.panel(
        vec![button(end, PointerButton::Primary, false)],
        scene_view::show,
    );
    assert_eq!(h.state.camera.yaw, before.yaw);
    assert_ne!(h.state.camera.target, before.target);
    assert!(!h.scene().is_dirty());
}

#[test]
fn smart_zoom_frames_the_scene_under_pointer_also_in_play_and_resets_when_hidden() {
    let (mut h, id) = harness_with_cube();
    h.scene_mut().select(Some(&id));
    h.state.smart_zoom = true;
    h.panel(
        vec![Event::PointerMoved(pos2(640.0, 360.0))],
        scene_view::show,
    );
    assert!((target(&h.state.camera) - CUBE_POSITION).length() < 1e-5);
    let document = h.scene().document().clone();
    h.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    h.state.camera.target = WorldPoint::from_meters([99.0; 3]);
    h.panel(Vec::new(), scene_view::show);
    assert!((target(&h.state.camera) - CUBE_POSITION).length() < 1e-5);
    h.state.play = None;
    // Full UI without a project has no Scene panel, but still consumes the flag.
    let mut dock = default_layout();
    let input = h.input(Vec::new());
    let mut output = h.ctx.run_ui(input, |ui| show(ui, &mut h.state, &mut dock));
    output.textures_delta.clear();
    assert!(!h.state.smart_zoom);
}

#[test]
fn project_tile_label_is_centered_under_its_tile() {
    let mut harness = Harness::new();
    harness.state.asset_tree = vec![crate::assets_fs::AssetEntry {
        name: "notes.txt".to_owned(),
        path: "notes.txt".to_owned(),
        is_dir: false,
        children: Vec::new(),
    }];
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| project_panel::show(ui, state));
    });
    output.textures_delta.clear();
    // Заглушка типа рисуется по центру плитки, как и подпись под ней.
    let texts = texts(&output.shapes);
    let placeholder = position_of(&texts, "FILE");
    let label = position_of(&texts, "notes.txt");
    assert!(
        (placeholder.x - label.x).abs() < 0.5,
        "{label:?} не по центру плитки {placeholder:?}"
    );
}

#[test]
fn new_object_name_is_selected_once_even_under_a_hierarchy_filter() {
    let mut h = Harness::new();
    h.state.hierarchy_filter = "camera".to_owned();
    h.state.create_object(&NewObject::Empty, Some("camera"));
    let id = h.scene().selection().unwrap().to_owned();
    h.panel(Vec::new(), hierarchy::show);
    for part in ["Новый", " объект"] {
        h.panel(vec![Event::Text(part.to_owned())], hierarchy::show);
    }
    h.panel(vec![key(egui::Key::Enter)], hierarchy::show);
    assert_eq!(
        h.scene().object(&id).unwrap().display_name(),
        "Новый объект"
    );
    assert!(h.state.hierarchy_rename.is_none());
}

#[test]
fn leaving_a_new_object_name_untouched_keeps_the_default_without_an_edit() {
    let mut h = Harness::new();
    h.state.create_object(&NewObject::PointLight, None);
    let id = h.scene().selection().unwrap().to_owned();
    let revision = h.scene().revision();
    h.panel(Vec::new(), hierarchy::show);
    assert!(h.state.hierarchy_rename.is_some());
    h.click(pos2(600.0, 600.0), hierarchy::show);
    assert!(h.state.hierarchy_rename.is_none());
    assert_eq!(h.scene().object(&id).unwrap().display_name(), "Point Light");
    assert_eq!(h.scene().revision(), revision);
}

#[test]
fn new_project_entries_replace_the_default_name_only_on_first_input() {
    use project_panel::ProjectDialog;
    let mut h = Harness::new();
    let panel: Panel = |ui, state| project_panel::show_dialog(ui.ctx(), state);
    for dialog in [
        ProjectDialog::NewMaterial {
            folder: String::new(),
            name: "New Material".into(),
        },
        ProjectDialog::NewFolder {
            folder: String::new(),
            name: "Папка".into(),
        },
    ] {
        h.state.project_dialog = Some(dialog);
        h.panel(Vec::new(), panel);
        for part in ["Тест", " 2"] {
            h.panel(vec![Event::Text(part.to_owned())], panel);
        }
        match h.state.project_dialog.as_ref().unwrap() {
            ProjectDialog::NewMaterial { name, .. } | ProjectDialog::NewFolder { name, .. } => {
                assert_eq!(name, "Тест 2")
            }
            _ => unreachable!(),
        }
        h.panel(vec![key(egui::Key::Escape)], panel);
        h.panel(Vec::new(), panel);
    }
}

#[test]
fn clicking_elsewhere_commits_the_hierarchy_rename_once() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.press(egui::Key::F2, Modifiers::NONE);
    harness.panel(Vec::new(), hierarchy::show);
    harness.panel(vec![Event::Text("Z".to_owned())], hierarchy::show);
    assert_eq!(
        harness.state.hierarchy_rename,
        Some(("camera".to_owned(), "CameraZ".to_owned()))
    );
    // Щелчок мимо строк уводит фокус из поля: переименование завершается.
    harness.click(pos2(600.0, 600.0), hierarchy::show);
    assert_eq!(harness.state.hierarchy_rename, None);
    assert_eq!(
        harness.scene().object("camera").unwrap().name.as_deref(),
        Some("CameraZ")
    );
}

#[test]
fn escape_cancels_the_hierarchy_rename() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    let name = harness.scene().object("camera").unwrap().name.clone();
    harness.press(egui::Key::F2, Modifiers::NONE);
    harness.panel(Vec::new(), hierarchy::show);
    harness.panel(vec![Event::Text("Z".to_owned())], hierarchy::show);
    harness.panel(vec![key(egui::Key::Escape)], hierarchy::show);
    assert_eq!(harness.state.hierarchy_rename, None);
    assert_eq!(harness.scene().object("camera").unwrap().name, name);
}

#[test]
fn starting_play_cancels_the_hierarchy_rename_and_blocks_new_ones() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("camera"));
    harness.press(egui::Key::F2, Modifiers::NONE);
    harness.panel(Vec::new(), hierarchy::show);
    let document = harness.scene().document().clone();
    let session = crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap();
    harness.state.enter_play(session);
    assert_eq!(harness.state.hierarchy_rename, None);
    harness.press(egui::Key::F2, Modifiers::NONE);
    assert_eq!(harness.state.hierarchy_rename, None);
}

#[test]
fn double_clicking_a_hierarchy_row_selects_and_frames_it_without_renaming() {
    let (mut harness, id) = harness_with_cube();
    let label = harness
        .scene()
        .object(&id)
        .unwrap()
        .display_name()
        .to_owned();
    let texts = hierarchy_frame(&mut harness, Vec::new());
    let at = position_of(&texts, &label);
    hierarchy_frame(&mut harness, vec![Event::PointerMoved(at)]);
    // Два щелчка подряд в пределах двойного клика egui.
    for pressed in [true, false, true, false] {
        hierarchy_frame(
            &mut harness,
            vec![button(at, PointerButton::Primary, pressed)],
        );
    }
    hierarchy_frame(&mut harness, Vec::new());
    assert_eq!(harness.state.hierarchy_rename, None);
    assert_eq!(harness.scene().selection(), Some(id.as_str()));
    assert!((target(&harness.state.camera) - CUBE_POSITION).length() < 1e-4);
}

#[test]
fn context_menu_rename_starts_renaming_the_row() {
    let mut harness = Harness::new();
    hierarchy_frame(&mut harness, Vec::new());
    let texts = hierarchy_frame(&mut harness, Vec::new());
    let row = position_of(&texts, "Camera");
    hierarchy_frame(&mut harness, vec![Event::PointerMoved(row)]);
    hierarchy_frame(
        &mut harness,
        vec![button(row, PointerButton::Secondary, true)],
    );
    hierarchy_frame(
        &mut harness,
        vec![button(row, PointerButton::Secondary, false)],
    );
    let texts = hierarchy_frame(&mut harness, Vec::new());
    let rename = position_of(&texts, "Rename");
    hierarchy_frame(&mut harness, vec![Event::PointerMoved(rename)]);
    hierarchy_frame(
        &mut harness,
        vec![button(rename, PointerButton::Primary, true)],
    );
    hierarchy_frame(
        &mut harness,
        vec![button(rename, PointerButton::Primary, false)],
    );
    hierarchy_frame(&mut harness, Vec::new());
    assert_eq!(
        harness.state.hierarchy_rename,
        Some(("camera".to_owned(), "Camera".to_owned()))
    );
}

#[test]
fn folder_tree_labels_render_without_an_icon_cache() {
    let mut harness = Harness::new();
    let folder =
        |name: &str, children: Vec<crate::assets_fs::AssetEntry>| crate::assets_fs::AssetEntry {
            name: name.to_owned(),
            path: name.to_owned(),
            is_dir: true,
            children,
        };
    harness.state.asset_tree = vec![
        folder("Models", vec![folder("Textures", Vec::new())]),
        folder("Empty", Vec::new()),
    ];
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| project_panel::show(ui, state));
    });
    output.textures_delta.clear();
    let texts = texts(&output.shapes);
    for label in ["Assets", "Models", "Textures", "Empty"] {
        position_of(&texts, label);
    }
}

/// Кадр панели Scene Assets. Без рамки, как `Harness::panel`: иначе координаты надписей не
/// совпадут с местом, куда `Harness::click` доставляет щелчок.
fn scene_assets_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| scene_assets::show(ui, state));
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn scene_prefab_paths(harness: &Harness) -> Vec<String> {
    harness
        .scene()
        .document()
        .assets
        .iter()
        .map(|asset| asset.path.as_str().to_owned())
        .collect()
}

#[test]
fn scene_assets_remove_only_prefabs_without_an_instance() {
    let mut harness = Harness::new();
    let prefab = "[[objects]]\nid = \"frame\"\n";
    let loader: crate::scene_edit::PrefabLoader = std::rc::Rc::new(move |path| {
        engine_scene::SceneDocument::parse_prefab(format!("/{}", path.as_str()), prefab)
    });
    harness.scene_mut().set_prefab_loader(loader).unwrap();
    harness
        .scene_mut()
        .create_object(
            &NewObject::Prefab(
                VirtualPath::parse("/prefabs/door.rveprefab").unwrap(),
                [0.0; 3].into(),
            ),
            None,
        )
        .unwrap();
    harness
        .scene_mut()
        .add_scene_prefab(VirtualPath::parse("/prefabs/bullet.rveprefab").unwrap())
        .unwrap();

    let texts = scene_assets_frame(&mut harness, Vec::new());
    position_of(&texts, "/prefabs/door.rveprefab");
    position_of(&texts, "используется экземпляром");
    position_of(&texts, "нет экземпляра в сцене");
    // Строки идут в порядке ресурсов сцены: сначала дверь (есть экземпляр), затем пуля.
    let removes: Vec<Pos2> = texts
        .iter()
        .filter(|(text, _)| text == "Remove")
        .map(|(_, at)| *at)
        .collect();
    assert_eq!(removes.len(), 2);

    harness.click(removes[0], scene_assets::show);
    assert_eq!(
        scene_prefab_paths(&harness),
        ["prefabs/door.rveprefab", "prefabs/bullet.rveprefab"]
    );
    harness.click(removes[1], scene_assets::show);
    assert_eq!(scene_prefab_paths(&harness), ["prefabs/door.rveprefab"]);
    assert!(harness.scene().can_undo());
}

#[test]
fn dropping_assets_on_scene_assets_adds_only_prefabs() {
    let mut harness = Harness::new();
    let texts = scene_assets_frame(&mut harness, Vec::new());
    let zone = position_of(&texts, "Перетащите сюда .rveprefab из Project");
    scene_assets_frame(&mut harness, vec![Event::PointerMoved(zone)]);

    egui::DragAndDrop::set_payload(&harness.ctx, AssetDrag("models/a.fbx".to_owned()));
    scene_assets_frame(
        &mut harness,
        vec![button(zone, PointerButton::Primary, false)],
    );
    assert!(scene_prefab_paths(&harness).is_empty());
    assert_eq!(harness.state.log.entries().count(), 1);

    egui::DragAndDrop::set_payload(
        &harness.ctx,
        AssetDrag("prefabs/bullet.rveprefab".to_owned()),
    );
    scene_assets_frame(
        &mut harness,
        vec![button(zone, PointerButton::Primary, false)],
    );
    assert_eq!(scene_prefab_paths(&harness), ["prefabs/bullet.rveprefab"]);
}

/// Фокус в поле ресурса и уход из него без правки не меняют документ: нет undo и ревизии.
#[test]
fn leaving_an_unchanged_scene_prefab_field_adds_no_undo_step() {
    let mut harness = Harness::new();
    harness
        .scene_mut()
        .add_scene_prefab(VirtualPath::parse("/prefabs/bullet.rveprefab").unwrap())
        .unwrap();
    let revision = harness.scene().revision();

    for hint in ["archive", "без лимита"] {
        let texts = scene_assets_frame(&mut harness, Vec::new());
        let field = position_of(&texts, hint);
        harness.click(field, scene_assets::show);
        scene_assets_frame(&mut harness, vec![key(egui::Key::Enter)]);
        assert_eq!(harness.scene().revision(), revision, "{hint}");
    }
}

/// Изменённое значение фиксируется при уходе из поля одной правкой.
#[test]
fn changed_scene_prefab_archive_is_committed_when_the_field_loses_focus() {
    let mut harness = Harness::new();
    harness
        .scene_mut()
        .add_scene_prefab(VirtualPath::parse("/prefabs/bullet.rveprefab").unwrap())
        .unwrap();
    let revision = harness.scene().revision();

    let texts = scene_assets_frame(&mut harness, Vec::new());
    let field = position_of(&texts, "archive");
    harness.click(field, scene_assets::show);
    scene_assets_frame(&mut harness, vec![Event::Text("buildings".to_owned())]);
    scene_assets_frame(&mut harness, vec![key(egui::Key::Enter)]);

    assert_eq!(harness.scene().revision(), revision + 1);
    assert_eq!(
        harness.scene().document().assets[0].archive.as_deref(),
        Some("buildings")
    );
}

/// Временный проект с известным списком тяжёлых префабов: тест не зависит от examples/demo-game.
struct ProjectFixture(std::path::PathBuf);

impl ProjectFixture {
    fn new(prefabs: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rve-editor-ui-project-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("Assets")).unwrap();
        std::fs::write(
            dir.join("project.rveproject"),
            "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("prefabs.rveprefabs"), prefabs).unwrap();
        Self(dir)
    }

    fn write_asset(&self, path: &str, source: &str) {
        let file = self.0.join("Assets").join(path.trim_start_matches('/'));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
    }
}

impl Drop for ProjectFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn project_prefabs_panel_loads_the_project_list_on_first_show() {
    let fixture = ProjectFixture::new(
        "[[prefabs]]\npath = \"/prefabs/crate.rveprefab\"\n[[prefabs]]\npath = \"/prefabs/gate.rveprefab\"\nmax_instances = 2\n",
    );
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| project_prefabs::show(ui, state));
    });
    output.textures_delta.clear();
    let texts = texts(&output.shapes);
    position_of(&texts, "Add Prefab");
    position_of(&texts, "Save");
    position_of(&texts, "Reload");
    let project_root = harness.state.project.as_ref().unwrap().root.clone();
    assert_eq!(
        harness.state.project_prefabs.as_ref().unwrap().root(),
        project_root
    );
    // Панель показывает список из файла проекта в порядке записей.
    let entries = harness.state.project_prefabs.as_ref().unwrap().entries();
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert_eq!(
        paths,
        ["/prefabs/crate.rveprefab", "/prefabs/gate.rveprefab"]
    );
    assert_eq!(entries[1].max_instances, Some(2));
}

#[test]
fn inspector_shows_the_active_tag_and_layer_rows_with_their_defaults() {
    let mut harness = Harness::new();
    harness.scene_mut().select(Some("sun"));
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| inspector::show(ui, state));
    });
    output.textures_delta.clear();
    let texts = texts(&output.shapes);
    position_of(&texts, "Active");
    position_of(&texts, "Tag");
    position_of(&texts, "Untagged");
    position_of(&texts, "Layer");
    position_of(&texts, "0");
}

#[test]
fn an_inactive_parent_marks_its_whole_subtree_inactive_in_the_hierarchy() {
    let mut harness = Harness::new();
    let model = VirtualPath::parse("/cube.fbx").unwrap();
    let scene = harness.scene_mut();
    let child = scene
        .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
        .unwrap();
    scene.set_parent(&child, Some("sun")).unwrap();
    assert!(scene.inactive_in_hierarchy().is_empty());

    scene
        .edit_object("sun", None, |object| {
            object.active = false;
            Ok(())
        })
        .unwrap();
    let inactive = scene.inactive_in_hierarchy();
    assert!(inactive.contains("sun"));
    assert!(inactive.contains(&child));
    assert!(!inactive.contains("camera"));
}

#[test]
fn project_settings_tab_shows_subtabs_and_starts_clean() {
    let fixture = ProjectFixture::new("");
    std::fs::write(
        fixture.0.join("project.rveproject"),
        "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n\n[tags]\nnames = [\"Player\"]\n\n[layers]\nnames = [\"Default\", \"UI\", \"Gameplay\"]\n",
    )
    .unwrap();
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| crate::ui::project_tags::show(ui, state));
    });
    output.textures_delta.clear();
    let general_texts = texts(&output.shapes);
    position_of(&general_texts, "Save");
    position_of(&general_texts, "General");
    position_of(&general_texts, "Tags & Layers");
    position_of(&general_texts, "Physics");
    position_of(&general_texts, "Game name");
    position_of(&general_texts, "Start scene");
    let general = harness.state.project_general.as_ref().unwrap();
    assert!(!general.is_dirty());

    harness.state.project_settings_subtab = crate::state::ProjectSettingsSubtab::TagsLayers;
    let input = harness.input(Vec::new());
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| crate::ui::project_tags::show(ui, state));
    });
    output.textures_delta.clear();
    let layer_texts = texts(&output.shapes);
    position_of(&layer_texts, "Add Tag");
    position_of(&layer_texts, "Add Layer");
    position_of(&layer_texts, "Удалить");
    position_of(&layer_texts, "Очистить");
    let draft = harness.state.tags_layers.as_ref().unwrap();
    assert!(!draft.is_dirty());
    assert_eq!(draft.layers(), ["Default", "UI", "Gameplay"]);
}

fn splash_settings_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| crate::ui::project_tags::show(ui, state));
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

#[test]
fn dropping_media_on_the_splash_tab_adds_items_with_their_own_fields() {
    let fixture = ProjectFixture::new("");
    std::fs::write(
        fixture.0.join("project.rveproject"),
        "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n\n[splash]\nenabled = true\n",
    )
    .unwrap();
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    harness.state.project_settings_subtab = crate::state::ProjectSettingsSubtab::Splash;
    let texts = splash_settings_frame(&mut harness, Vec::new());
    position_of(&texts, "Show splash screens");
    position_of(&texts, "All at once");
    position_of(&texts, "Preload the start scene during splash screens");
    let zone = position_of(
        &texts,
        "Drag a PNG image or an MP4, M4V or MOV video here from Project",
    );
    splash_settings_frame(&mut harness, vec![Event::PointerMoved(zone)]);

    egui::DragAndDrop::set_payload(&harness.ctx, AssetDrag("models/a.fbx".to_owned()));
    splash_settings_frame(
        &mut harness,
        vec![button(zone, PointerButton::Primary, false)],
    );
    let draft = harness.state.project_splash.as_ref().unwrap();
    assert!(!draft.is_dirty());
    assert_eq!(harness.state.log.entries().count(), 1);

    egui::DragAndDrop::set_payload(&harness.ctx, AssetDrag("splash/intro.mp4".to_owned()));
    splash_settings_frame(
        &mut harness,
        vec![button(zone, PointerButton::Primary, false)],
    );
    assert!(harness.state.project_splash.as_ref().unwrap().is_dirty());
    let texts = splash_settings_frame(&mut harness, Vec::new());
    position_of(&texts, "/splash/intro.mp4");
    position_of(&texts, "Mute");
    position_of(&texts, "Center");
    assert!(!texts.iter().any(|(text, _)| text == "Duration"));
}

fn project_panel_frame(harness: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| project_panel::show(ui, state));
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn open_asset_fixture(harness: &mut Harness, fixture: &ProjectFixture) {
    let project = OpenProject::open(&fixture.0).unwrap();
    harness.state.asset_tree = project.assets_dir.list().unwrap();
    harness
        .state
        .materials
        .refresh_all(&project, &harness.state.asset_tree);
    harness.state.project = Some(project);
}

fn project_click_with(harness: &mut Harness, at: Pos2, modifiers: Modifiers) {
    for event in [
        Event::PointerMoved(at),
        button(at, PointerButton::Primary, true),
        button(at, PointerButton::Primary, false),
    ] {
        project_panel_frame(harness, vec![Event::ModifiersChanged(modifiers), event]);
    }
    project_panel_frame(harness, vec![Event::ModifiersChanged(Modifiers::NONE)]);
}

#[test]
fn project_mouse_selection_supports_ctrl_shift_marquee_and_blank_click() {
    let fixture = ProjectFixture::new("");
    for name in ["a.txt", "b.txt", "c.txt"] {
        fixture.write_asset(name, name);
    }
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let labels = project_panel_frame(&mut h, Vec::new());
    let a = position_of(&labels, "a.txt");
    let b = position_of(&labels, "b.txt");
    let c = position_of(&labels, "c.txt");
    project_click_with(&mut h, a, Modifiers::NONE);
    assert_eq!(h.state.project_files.paths, ["a.txt".into()].into());
    project_click_with(&mut h, c, Modifiers::CTRL);
    assert_eq!(h.state.project_files.paths.len(), 2);
    project_click_with(&mut h, a, Modifiers::CTRL);
    assert_eq!(h.state.project_files.paths, ["c.txt".into()].into());
    project_click_with(&mut h, b, Modifiers::SHIFT);
    assert_eq!(
        h.state.project_files.paths,
        ["a.txt".into(), "b.txt".into()].into()
    );
    h.drag(
        pos2(c.x + 60.0, c.y + 120.0),
        a - vec2(30.0, 55.0),
        PointerButton::Primary,
        project_panel::show,
    );
    assert_eq!(h.state.project_files.paths.len(), 3);
    h.click(pos2(900.0, 500.0), project_panel::show);
    assert!(h.state.project_files.paths.is_empty());
}

#[test]
fn project_drag_preview_follows_the_pointer_and_disappears_on_cancel() {
    for tree_source in [false, true] {
        let fixture = ProjectFixture::new("");
        fixture.write_asset("a/file.txt", "a");
        fixture.write_asset("b/file.txt", "b");
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let labels = project_panel_frame(&mut h, Vec::new());
        let a = if tree_source {
            position_of(&labels, "a")
        } else {
            last_position_of(&labels, "a")
        };
        let b = if tree_source {
            position_of(&labels, "b")
        } else {
            last_position_of(&labels, "b")
        };
        project_click_with(&mut h, a, Modifiers::NONE);
        project_click_with(&mut h, b, Modifiers::CTRL);
        project_panel_frame(&mut h, vec![Event::PointerMoved(a)]);
        project_panel_frame(&mut h, vec![button(a, PointerButton::Primary, true)]);
        let pointer = pos2(700.0, 400.0);
        for _ in 0..2 {
            project_panel_frame(&mut h, vec![Event::PointerMoved(pointer)]);
        }
        let labels = project_panel_frame(&mut h, Vec::new());
        let preview = position_of(&labels, "2 items");
        assert!(preview.x > pointer.x && preview.y > pointer.y);
        assert!(last_position_of(&labels, "a").x > pointer.x);
        let next_pointer = pointer + vec2(80.0, -100.0);
        let labels = project_panel_frame(&mut h, vec![Event::PointerMoved(next_pointer)]);
        let next_preview = position_of(&labels, "2 items");
        assert!((next_preview - preview - (next_pointer - pointer)).length() < 1.0);
        let labels = project_panel_frame(&mut h, vec![key(egui::Key::Escape)]);
        assert!(!labels.iter().any(|(text, _)| text == "2 items"));
        project_panel_frame(&mut h, vec![button(pointer, PointerButton::Primary, false)]);
        assert!(fixture.0.join("Assets/a/file.txt").is_file());
        assert!(fixture.0.join("Assets/b/file.txt").is_file());
    }
}

#[test]
fn external_drag_preview_names_the_folder_and_destination_and_clears_on_leave() {
    let fixture = ProjectFixture::new("");
    let folder = fixture.0.join("Incoming");
    std::fs::create_dir(&folder).unwrap();
    let file = fixture.0.join("incoming.txt");
    std::fs::write(&file, "text").unwrap();
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let mut dock = default_layout();
    for pointer in [pos2(450.0, 300.0), pos2(600.0, 350.0)] {
        for frame in 0..2 {
            let mut input = h.input(vec![Event::PointerMoved(pointer)]);
            input.hovered_files = vec![
                egui::HoveredFile {
                    path: Some(folder.clone()),
                    ..Default::default()
                },
                egui::HoveredFile {
                    path: Some(file.clone()),
                    ..Default::default()
                },
            ];
            let mut output = h.ctx.run_ui(input, |ui| show(ui, &mut h.state, &mut dock));
            output.textures_delta.clear();
            let labels = texts(&output.shapes);
            if frame == 1 {
                position_of(&labels, "2 items");
                let preview = position_of(&labels, "Incoming");
                assert!(preview.x > pointer.x && preview.y > pointer.y);
                position_of(&labels, "Copy into Assets");
            }
        }
    }
    let input = h.input(Vec::new());
    let mut output = h.ctx.run_ui(input, |ui| show(ui, &mut h.state, &mut dock));
    output.textures_delta.clear();
    assert!(
        !texts(&output.shapes)
            .iter()
            .any(|(text, _)| text == "Copy into Assets")
    );
}

#[test]
fn project_drags_move_the_selection_to_tree_and_grid_folders() {
    for tree_target in [true, false] {
        let fixture = ProjectFixture::new("");
        fixture.write_asset("dest/keep.txt", "keep");
        fixture.write_asset("a.txt", "a");
        fixture.write_asset("b.txt", "b");
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let labels = project_panel_frame(&mut h, Vec::new());
        let a = position_of(&labels, "a.txt");
        let b = position_of(&labels, "b.txt");
        let dest = if tree_target {
            position_of(&labels, "dest")
        } else {
            last_position_of(&labels, "dest")
        };
        project_click_with(&mut h, a, Modifiers::NONE);
        project_click_with(&mut h, b, Modifiers::CTRL);
        h.drag(a, dest, PointerButton::Primary, project_panel::show);
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("Assets/dest/a.txt")).unwrap(),
            "a"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("Assets/dest/b.txt")).unwrap(),
            "b"
        );
        assert!(!fixture.0.join("Assets/a.txt").exists());
        assert_eq!(
            h.state.project_files.paths,
            ["dest/a.txt".into(), "dest/b.txt".into()].into()
        );
    }
}

#[test]
fn project_toolbar_keeps_navigation_and_search_apart_from_file_actions() {
    let fixture = ProjectFixture::new("");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let labels = project_panel_frame(&mut h, Vec::new());
    for gone in [
        "New UI Canvas",
        "New Folder",
        "New Physics Material",
        "Create",
        "Import…",
        "Delete",
        "Show in Explorer",
        "Show in Finder",
    ] {
        assert!(!labels.iter().any(|(text, _)| text == gone), "{gone}");
    }
    let x = |label: &str| position_of(&labels, label).x;
    assert!(x("↑") < x("←") && x("←") < x("→"));
    assert!(x("→") < x("Assets") && x("Assets") < x("Search"));
}

#[test]
fn project_icon_controls_work_with_uploaded_rasters_in_a_narrow_panel() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("Sounds/hit.WAV", "test");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let tex = ["nav-up", "nav-back", "nav-forward", "audio-file"]
        .map(|name| h.state.icons.load_test_texture(&h.ctx, name));
    let labels = project_panel_frame(&mut h, Vec::new());
    project_click_with(&mut h, position_of(&labels, "Sounds"), Modifiers::NONE);
    let draw = |h: &mut Harness, events| {
        let mut input = h.input(events);
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(360.0, 280.0)));
        let output = h.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| project_panel::show(ui, &mut h.state));
        });
        h.ctx.tessellate(output.shapes, output.pixels_per_point)
    };
    let mesh_rect = |draw: &[egui::ClippedPrimitive], id| {
        draw.iter()
            .find_map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) if m.texture_id == id => {
                    Some(m.calc_bounds().intersect(p.clip_rect))
                }
                _ => None,
            })
            .filter(|rect| rect.is_positive())
            .expect("visible icon mesh")
    };
    let first = draw(&mut h, vec![]);
    let [up, back, forward, file] = tex.each_ref().map(|t| mesh_rect(&first, t.id()));
    assert!(up.right() < back.left() && back.right() < forward.left());
    assert_eq!(
        project_panel::drag_icon(&h.state.asset_tree, "Sounds/hit.WAV"),
        "audio-file"
    );
    assert!(file.width() > up.width());
    let click = |h: &mut Harness, at| {
        draw(h, vec![Event::PointerMoved(at)]);
        draw(h, vec![button(at, PointerButton::Primary, true)]);
        draw(h, vec![button(at, PointerButton::Primary, false)]);
    };
    click(&mut h, up.center());
    assert!(h.state.current_folder.is_empty());
    click(&mut h, up.center()); // disabled at Assets
    assert!(h.state.current_folder.is_empty());
    click(&mut h, back.center());
    assert_eq!(h.state.current_folder, "Sounds");
    click(&mut h, forward.center());
    assert!(h.state.current_folder.is_empty());
}

#[test]
fn project_parent_history_and_breadcrumb_update_the_grid_and_clear_search() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("Textures/Brick/wall.txt", "");
    fixture.write_asset("Scenes/demo.txt", "");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let click = |h: &mut Harness, label| {
        let labels = project_panel_frame(h, Vec::new());
        project_click_with(h, position_of(&labels, label), Modifiers::NONE);
    };
    click(&mut h, "Brick"); // tree, outside the current directory
    assert_eq!(h.state.current_folder, "Textures/Brick");
    h.state.project_filter = "demo".into();
    click(&mut h, "↑");
    assert_eq!(h.state.current_folder, "Textures");
    assert_eq!(h.state.inspected_asset.as_deref(), Some("Textures"));
    assert!(h.state.project_filter.is_empty());
    click(&mut h, "←");
    assert_eq!(h.state.current_folder, "Textures/Brick");
    position_of(&project_panel_frame(&mut h, Vec::new()), "wall.txt");
    click(&mut h, "→");
    assert_eq!(h.state.current_folder, "Textures");
    click(&mut h, "←");
    click(&mut h, "Assets"); // breadcrumb, not the identically named root tree row
    assert!(h.state.current_folder.is_empty());
    assert!(h.state.project_selection.is_none());
    click(&mut h, "→"); // unavailable: the breadcrumb forked the old history
    assert!(h.state.current_folder.is_empty());
    click(&mut h, "←");
    assert_eq!(h.state.current_folder, "Textures/Brick");
    h.state.project_replaced();
    assert!(h.state.current_folder.is_empty());
    click(&mut h, "←");
    assert!(h.state.current_folder.is_empty());
}

#[test]
fn project_search_folder_opens_outside_the_query_and_refresh_recovers_to_parent() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("Long/Needle/Inside/contents.txt", "");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.project_filter = "Needle".into();
    let at = last_position_of(&project_panel_frame(&mut h, Vec::new()), "Needle");
    // A fast native-like double-click on the result tile, not its tree row.
    for pressed in [true, false, true, false] {
        project_panel_frame(
            &mut h,
            vec![
                Event::PointerMoved(at),
                button(at, PointerButton::Primary, pressed),
            ],
        );
    }
    assert_eq!(h.state.current_folder, "Long/Needle");
    assert!(h.state.project_filter.is_empty());
    assert_eq!(h.state.project_selection.as_deref(), Some("Long/Needle"));
    std::fs::remove_dir_all(fixture.0.join("Assets/Long/Needle")).unwrap();
    let tree = h.state.project.as_ref().unwrap().assets_dir.list().unwrap();
    project_panel::replace_tree(&mut h.state, tree);
    assert_eq!(h.state.current_folder, "Long");
    assert_eq!(h.state.inspected_asset.as_deref(), Some("Long"));
}

#[test]
fn project_background_menu_creates_ui_canvas_and_offers_folder_actions() {
    let fixture = ProjectFixture::new("");
    std::fs::create_dir(fixture.0.join("Assets/ui")).unwrap();
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.current_folder = "ui".to_owned();
    let labels = project_panel_frame(&mut h, Vec::new());
    let blank = position_of(&labels, "Search") + vec2(0.0, 200.0);
    for event in [
        Event::PointerMoved(blank),
        button(blank, PointerButton::Secondary, true),
        button(blank, PointerButton::Secondary, false),
    ] {
        project_panel_frame(&mut h, vec![event]);
    }
    let labels = project_panel_frame(&mut h, Vec::new());
    position_of(&labels, "Import…");
    #[cfg(target_os = "macos")]
    position_of(&labels, "Show in Finder");
    #[cfg(not(target_os = "macos"))]
    position_of(&labels, "Show in Explorer");
    h.click(last_position_of(&labels, "Create"), project_panel::show);
    let labels = project_panel_frame(&mut h, Vec::new());
    h.click(position_of(&labels, "UI Canvas"), project_panel::show);
    h.state.current_folder.clear();
    let input = h.input(vec![key(egui::Key::Enter)]);
    let state = &mut h.state;
    let mut output = h
        .ctx
        .run_ui(input, |ui| project_panel::show_dialog(ui.ctx(), state));
    output.textures_delta.clear();
    assert!(fixture.0.join("Assets/ui/Canvas.rveui").is_file());
}

#[test]
fn project_context_delete_snapshots_all_selected_items_for_the_trash_dialog() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("a.txt", "a");
    fixture.write_asset("b.txt", "b");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let labels = project_panel_frame(&mut h, Vec::new());
    let a = position_of(&labels, "a.txt");
    project_click_with(&mut h, a, Modifiers::NONE);
    project_click_with(&mut h, position_of(&labels, "b.txt"), Modifiers::CTRL);
    for event in [
        Event::PointerMoved(a),
        button(a, PointerButton::Secondary, true),
        button(a, PointerButton::Secondary, false),
    ] {
        project_panel_frame(&mut h, vec![event]);
    }
    let labels = project_panel_frame(&mut h, Vec::new());
    h.click(last_position_of(&labels, "Delete"), project_panel::show);
    let Some(project_panel::ProjectDialog::Delete { paths, .. }) = &h.state.project_dialog else {
        panic!("no trash dialog");
    };
    assert_eq!(paths, &["a.txt", "b.txt"]);
    // The first modal frame measures its Area before it can paint the contents.
    let input = h.input(Vec::new());
    let mut output = h.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), &mut h.state)
    });
    output.textures_delta.clear();
    let input = h.input(Vec::new());
    let mut output = h.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), &mut h.state)
    });
    output.textures_delta.clear();
    assert!(
        texts(&output.shapes)
            .iter()
            .any(|(text, _)| text.contains("системную корзину"))
    );
    let input = h.input(vec![key(egui::Key::Escape)]);
    let mut output = h.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), &mut h.state)
    });
    output.textures_delta.clear();
    assert!(h.state.project_dialog.is_none());
    assert!(fixture.0.join("Assets/a.txt").exists());
    assert!(fixture.0.join("Assets/b.txt").exists());
}

#[test]
fn project_context_delete_uses_the_selection_only_when_the_clicked_item_is_selected() {
    for clicked_selected in [true, false] {
        let fixture = ProjectFixture::new("");
        for name in ["a.txt", "b.txt", "c.txt"] {
            fixture.write_asset(name, name);
        }
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let labels = project_panel_frame(&mut h, Vec::new());
        let a = position_of(&labels, "a.txt");
        let b = position_of(&labels, "b.txt");
        let clicked = if clicked_selected {
            a
        } else {
            position_of(&labels, "c.txt")
        };
        project_click_with(&mut h, a, Modifiers::NONE);
        project_click_with(&mut h, b, Modifiers::CTRL);
        for event in [
            Event::PointerMoved(clicked),
            button(clicked, PointerButton::Secondary, true),
            button(clicked, PointerButton::Secondary, false),
        ] {
            project_panel_frame(&mut h, vec![event]);
        }
        let labels = project_panel_frame(&mut h, Vec::new());
        h.click(last_position_of(&labels, "Delete"), project_panel::show);
        let Some(project_panel::ProjectDialog::Delete { paths, .. }) = &h.state.project_dialog
        else {
            panic!("no trash dialog");
        };
        let expected: Vec<String> = if clicked_selected {
            vec!["a.txt".into(), "b.txt".into()]
        } else {
            vec!["c.txt".into()]
        };
        assert_eq!(paths, &expected);
    }
}

#[test]
fn project_tree_supports_ranges_and_dragging_folders() {
    let fixture = ProjectFixture::new("");
    for name in ["a/file.txt", "b/file.txt", "c/file.txt"] {
        fixture.write_asset(name, "data");
    }
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    let labels = project_panel_frame(&mut h, Vec::new());
    let a = position_of(&labels, "a");
    let b = position_of(&labels, "b");
    let c = position_of(&labels, "c");
    project_click_with(&mut h, a, Modifiers::NONE);
    project_click_with(&mut h, b, Modifiers::SHIFT);
    assert_eq!(h.state.project_files.paths, ["a".into(), "b".into()].into());
    h.drag(a, c, PointerButton::Primary, project_panel::show);
    assert!(fixture.0.join("Assets/c/a/file.txt").is_file());
    assert!(fixture.0.join("Assets/c/b/file.txt").is_file());
    assert_eq!(h.state.current_folder, "c/b");
}

#[test]
fn clicking_material_opens_asset_inspector_and_shader_combo_lists_project_shaders() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "materials/test.rvemat",
        &engine_scene::MaterialAsset::default().to_toml().unwrap(),
    );
    fixture.write_asset(
        "shaders/surface.rveshader",
        &engine_scene::ShaderAsset::template("Surface"),
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.current_folder = "materials".to_owned();

    let assets = project_panel_frame(&mut harness, Vec::new());
    let material = position_of(&assets, "test.rvemat");
    harness.click(material, project_panel::show);
    assert_eq!(
        harness.state.inspected_asset.as_deref(),
        Some("materials/test.rvemat")
    );
    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Material");
    let shader_combo = position_of(&inspector, "Lit (built-in)");
    inspector_click(&mut harness, shader_combo);
    let choices = inspector_frame(&mut harness, Vec::new());
    position_of(&choices, "shaders/surface.rveshader");
}

#[test]
fn physics_material_selected_in_project_is_edited_in_the_inspector() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "physics/ice.rvephysmat",
        &engine_scene::PhysicsMaterialSettings::default()
            .to_toml()
            .unwrap(),
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.current_folder = "physics".to_owned();

    let assets = project_panel_frame(&mut harness, Vec::new());
    harness.click(position_of(&assets, "ice.rvephysmat"), project_panel::show);
    assert_eq!(
        harness.state.inspected_asset.as_deref(),
        Some("physics/ice.rvephysmat")
    );
    assert!(harness.state.inspected_material().is_none());
    let assets = project_panel_frame(&mut harness, Vec::new());
    assert!(!assets.iter().any(|(text, _)| text == "Static Friction"));

    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Physics Material");
    position_of(&inspector, "Static Friction");
    inspector_click(&mut harness, position_of(&inspector, "Average"));
    let choices = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, last_position_of(&choices, "Maximum"));
    let saved = std::fs::read_to_string(fixture.0.join("Assets/physics/ice.rvephysmat")).unwrap();
    let saved = engine_scene::PhysicsMaterialSettings::parse("ice", &saved).unwrap();
    assert_eq!(saved.friction_combine, engine_scene::CombineMode::Maximum);
}

#[test]
fn camera_settings_selected_in_project_are_saved_from_the_inspector() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "cameras/main.camerasettings",
        &engine_scene::CameraSettings::default().to_toml().unwrap(),
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.inspected_asset = Some("cameras/main.camerasettings".to_owned());

    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Camera Settings");
    position_of(&inspector, "Field of View");
    inspector_click(&mut harness, position_of(&inspector, "FXAA"));
    let choices = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, last_position_of(&choices, "TAA"));
    let file = fixture.0.join("Assets/cameras/main.camerasettings");
    let read = || {
        engine_scene::CameraSettings::parse("main", &std::fs::read_to_string(&file).unwrap())
            .unwrap()
            .render
            .anti_aliasing
    };
    assert_eq!(read(), engine_scene::AntiAliasing::Fxaa, "draft until Save");
    let inspector = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&inspector, "Save"));
    assert_eq!(read(), engine_scene::AntiAliasing::Taa);
}

#[test]
fn saving_an_acoustic_material_notifies_the_editor_after_write() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("materials/wall.rveacoustic", "preset = \"brick\"\n");
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.inspected_asset = Some("materials/wall.rveacoustic".to_owned());

    inspector_frame(&mut harness, Vec::new());
    let Some(edit) = harness.state.asset_edit.as_mut() else {
        panic!("acoustic material edit was not loaded");
    };
    let Ok(crate::ui::asset_inspector::AssetData::AcousticMaterial { draft, .. }) = &mut edit.data
    else {
        panic!("acoustic material draft was not loaded");
    };
    *draft = crate::ui::asset_inspector::AcousticMaterialDraft::Preset(
        engine_scene::AcousticMaterialPreset::Generic,
    );

    let frame = inspector_frame(&mut harness, Vec::new());
    inspector_click(&mut harness, position_of(&frame, "Save"));

    assert!(
        fixture
            .0
            .join("Assets/materials/wall.rveacoustic")
            .is_file()
    );
    assert!(harness.state.actions.iter().any(|action| matches!(
        action,
        crate::state::Action::AcousticMaterialSaved(path)
            if path == "materials/wall.rveacoustic"
    )));
}

#[test]
fn post_process_not_used_by_any_camera_opens_in_the_inspector() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "cameras/look.postprocess",
        &engine_scene::PostProcessSettings::default()
            .to_toml()
            .unwrap(),
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.inspected_asset = Some("cameras/look.postprocess".to_owned());

    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Post Process");
    position_of(&inspector, "Exposure");
    position_of(&inspector, "Screen Space Reflections (SSR)");
    position_of(&inspector, "Save");
}

#[test]
fn scenes_and_folders_selected_in_project_show_a_summary_in_the_inspector() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "scenes/main.rvescene",
        "[[objects]]\nid = \"cam\"\n[objects.camera]\n",
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);

    let assets = project_panel_frame(&mut harness, Vec::new());
    harness.click(last_position_of(&assets, "scenes"), project_panel::show);
    assert_eq!(harness.state.inspected_asset.as_deref(), Some("scenes"));
    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Folder");
    position_of(&inspector, "Items");

    harness.state.current_folder = "scenes".to_owned();
    let assets = project_panel_frame(&mut harness, Vec::new());
    harness.click(position_of(&assets, "main.rvescene"), project_panel::show);
    assert_eq!(
        harness.state.inspected_asset.as_deref(),
        Some("scenes/main.rvescene")
    );
    assert!(harness.state.inspected_material().is_none());
    let inspector = inspector_frame(&mut harness, Vec::new());
    position_of(&inspector, "Scene");
    inspector_click(&mut harness, position_of(&inspector, "Open"));
    assert!(harness.state.actions.iter().any(|action| matches!(
        action,
        Action::OpenScene(Some(path)) if path == "scenes/main.rvescene"
    )));
}

#[test]
fn material_property_reset_writes_the_asset_file() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "materials/test.rvemat",
        &engine_scene::MaterialAsset::default().to_toml().unwrap(),
    );
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.inspected_asset = Some("materials/test.rvemat".to_owned());

    let labels = inspector_frame(&mut harness, Vec::new());
    let reset = position_of(&labels, "↺");
    inspector_click(&mut harness, reset);
    let saved = std::fs::read_to_string(fixture.0.join("Assets/materials/test.rvemat")).unwrap();
    assert!(saved.contains("base_color"), "{saved}");
}

fn material_texture_fixture() -> (ProjectFixture, Harness) {
    let fixture = ProjectFixture::new("");
    fixture.write_asset(
        "materials/test.rvemat",
        &engine_scene::MaterialAsset::default().to_toml().unwrap(),
    );
    fixture.write_asset("textures/brick.png", "");
    fixture.write_asset("models/a.fbx", "");
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    harness.state.inspected_asset = Some("materials/test.rvemat".to_owned());
    (fixture, harness)
}

fn saved_material(fixture: &ProjectFixture) -> String {
    std::fs::read_to_string(fixture.0.join("Assets/materials/test.rvemat")).unwrap()
}

#[test]
fn dragging_lit_wetness_in_the_asset_inspector_saves_and_resets_the_value() {
    let (fixture, mut harness) = material_texture_fixture();
    let labels = inspector_frame(&mut harness, Vec::new());
    let y = position_of(&labels, "Wetness").y;
    let reset = labels
        .iter()
        .find(|(text, pos)| text == "↺" && (pos.y - y).abs() < 5.0)
        .unwrap()
        .1;
    inspector_click(&mut harness, pos2(reset.x - 78.0, y));
    let source = saved_material(&fixture);
    let asset = engine_scene::MaterialAsset::parse("test.rvemat", &source).unwrap();
    let wetness = asset
        .resolve(&engine_scene::ShaderSchema::lit())
        .lit
        .unwrap()
        .wetness;
    assert!(wetness > 0.0 && wetness < 1.0, "{source}");
    inspector_click(&mut harness, reset);
    let asset =
        engine_scene::MaterialAsset::parse("test.rvemat", &saved_material(&fixture)).unwrap();
    assert_eq!(
        asset
            .resolve(&engine_scene::ShaderSchema::lit())
            .lit
            .unwrap()
            .wetness,
        0.0
    );
}

#[test]
fn editing_ripple_strength_keeps_wetness_and_resets_the_ripple_independently() {
    let (fixture, mut harness) = material_texture_fixture();
    let path = "materials/test.rvemat";
    let mut material = engine_scene::MaterialAsset::default();
    material
        .properties
        .insert("wetness".to_owned(), toml::Value::Float(0.75));
    harness.state.materials.set_material_draft(path, material);
    let labels = inspector_frame(&mut harness, Vec::new());
    let y = position_of(&labels, "Ripple Strength").y;
    let reset = labels
        .iter()
        .find(|(text, pos)| text == "↺" && (pos.y - y).abs() < 5.0)
        .unwrap()
        .1;
    inspector_click(&mut harness, pos2(reset.x - 78.0, y));
    let values = || {
        engine_scene::MaterialAsset::parse("test.rvemat", &saved_material(&fixture))
            .unwrap()
            .resolve(&engine_scene::ShaderSchema::lit())
            .lit
            .unwrap()
    };
    let edited = values();
    assert!(
        edited.ripple_strength > 0.0 && edited.ripple_strength < 1.0,
        "{edited:?}"
    );
    assert_eq!(edited.wetness, 0.75);
    inspector_click(&mut harness, reset);
    let reset = values();
    assert_eq!(reset.ripple_strength, 0.0);
    assert_eq!(reset.wetness, 0.75);
}

#[test]
fn material_rows_align_reset_buttons_at_the_right_edge() {
    let (_fixture, mut harness) = material_texture_fixture();
    let labels = inspector_frame(&mut harness, Vec::new());
    let resets = labels
        .iter()
        .filter(|(text, _)| text == "↺")
        .map(|(_, at)| at.x)
        .collect::<Vec<_>>();
    assert!(resets.len() > 3, "{labels:?}");
    assert!(
        resets.iter().all(|x| (x - resets[0]).abs() < 0.5),
        "{resets:?}"
    );
    let label = position_of(&labels, "base color texture");
    assert!(resets[0] - label.x > 150.0, "{label:?} {resets:?}");
}

#[test]
fn material_texture_field_accepts_only_textures_dropped_from_project() {
    let (fixture, mut harness) = material_texture_fixture();
    let labels = inspector_frame(&mut harness, Vec::new());
    let field = position_of(&labels, "None");

    drop_payload(&mut harness, field, AssetDrag("models/a.fbx".to_owned()));
    inspector_frame(&mut harness, Vec::new());
    assert!(!saved_material(&fixture).contains("models/a.fbx"));

    drop_payload(
        &mut harness,
        field,
        AssetDrag("textures/brick.png".to_owned()),
    );
    inspector_frame(&mut harness, Vec::new());
    let saved = saved_material(&fixture);
    assert!(
        saved.contains("base_color_texture = \"textures/brick.png\""),
        "{saved}"
    );
}

#[test]
fn material_texture_picker_shows_a_tile_grid_and_assigns_the_clicked_texture() {
    let (fixture, mut harness) = material_texture_fixture();
    let labels = inspector_frame(&mut harness, Vec::new());
    let field = position_of(&labels, "None");
    inspector_click(&mut harness, field);
    let popup = inspector_frame(&mut harness, Vec::new());
    let tile = position_of(&popup, "brick.png");
    assert!(
        !popup.iter().any(|(text, _)| text == "a.fbx"),
        "only textures are offered: {popup:?}"
    );
    inspector_click(&mut harness, tile);
    let saved = saved_material(&fixture);
    assert!(
        saved.contains("base_color_texture = \"textures/brick.png\""),
        "{saved}"
    );
}

fn jpeg_fixture() -> (ProjectFixture, Harness) {
    let fixture = ProjectFixture::new("");
    let folder = fixture.0.join("Assets/textures");
    std::fs::create_dir_all(&folder).unwrap();
    image::RgbImage::from_pixel(2, 2, image::Rgb([90, 120, 30]))
        .save(folder.join("wall.jpg"))
        .unwrap();
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);
    (fixture, harness)
}

#[test]
fn inspector_offers_png_conversion_only_for_unsupported_image_formats() {
    let (fixture, mut harness) = jpeg_fixture();
    harness.state.inspected_asset = Some("textures/wall.jpg".to_owned());
    let labels = inspector_frame(&mut harness, Vec::new());
    position_of(&labels, "Convert to PNG");

    fixture.write_asset("textures/ok.png", "");
    harness.state.inspected_asset = Some("textures/ok.png".to_owned());
    let labels = inspector_frame(&mut harness, Vec::new());
    assert!(!labels.iter().any(|(text, _)| text == "Convert to PNG"));
}

#[test]
fn converting_an_image_replaces_the_source_with_a_png_and_selects_it() {
    let (fixture, mut harness) = jpeg_fixture();
    harness.state.inspected_asset = Some("textures/wall.jpg".to_owned());
    asset_inspector::convert_image(
        &mut harness.state,
        "textures/wall.jpg",
        "textures/wall.png",
        |file| std::fs::remove_file(file),
    );
    let assets = fixture.0.join("Assets/textures");
    assert!(!assets.join("wall.jpg").exists());
    let png = engine_assets::decode_png(&std::fs::read(assets.join("wall.png")).unwrap()).unwrap();
    assert_eq!((png.width, png.height), (2, 2));
    assert_eq!(
        harness.state.inspected_asset.as_deref(),
        Some("textures/wall.png")
    );
    assert_eq!(
        harness.state.project_selection.as_deref(),
        Some("textures/wall.png")
    );
}

#[test]
fn converting_a_jpeg_used_by_a_gltf_model_updates_its_uri() {
    let (fixture, mut harness) = jpeg_fixture();
    let gltf = "{\"asset\":{\"version\":\"2.0\"},\"images\":[{\"uri\":\"wall.jpg\",\"mimeType\":\"image/jpeg\"}]}";
    fixture.write_asset("textures/house.gltf", gltf);
    let convert = |harness: &mut Harness| {
        asset_inspector::convert_image(
            &mut harness.state,
            "textures/wall.jpg",
            "textures/wall.png",
            |file| std::fs::remove_file(file),
        );
    };
    // Файл с непонятными ссылками не даёт удалить исходник, а созданный PNG не мешает повтору.
    let folder = fixture.0.join("Assets/textures");
    fixture.write_asset("textures/broken.gltf", "{");
    convert(&mut harness);
    assert!(folder.join("wall.jpg").exists());
    assert!(!folder.join("wall.png").exists());
    std::fs::remove_file(folder.join("broken.gltf")).unwrap();

    convert(&mut harness);
    assert!(!folder.join("wall.jpg").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("house.gltf")).unwrap(),
        gltf.replace("wall.jpg", "wall.png")
            .replace("image/jpeg", "image/png")
    );
}

#[test]
fn png_of_a_failed_conversion_is_removed_only_after_a_complete_rollback() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("wall.png", "created");
    let png = fixture.0.join("Assets/wall.png");
    let error = |restored| crate::asset_refs::RetargetError {
        message: String::new(),
        restored,
    };
    asset_inspector::discard_unused_png(&error(false), &png);
    assert!(png.exists());
    asset_inspector::discard_unused_png(&error(true), &png);
    assert!(!png.exists());
}

#[test]
fn failed_image_conversion_keeps_the_source_and_the_existing_png() {
    let (fixture, mut harness) = jpeg_fixture();
    fixture.write_asset("textures/wall.png", "keep");
    asset_inspector::convert_image(
        &mut harness.state,
        "textures/wall.jpg",
        "textures/wall.png",
        |file| std::fs::remove_file(file),
    );
    let assets = fixture.0.join("Assets/textures");
    assert!(assets.join("wall.jpg").exists());
    assert_eq!(std::fs::read(assets.join("wall.png")).unwrap(), b"keep");
    assert!(
        harness
            .state
            .log
            .entries()
            .any(|entry| entry.message.contains("Не удалось конвертировать"))
    );
}

#[test]
fn create_material_context_menu_uses_the_folder_where_it_was_opened() {
    let fixture = ProjectFixture::new("");
    std::fs::create_dir_all(fixture.0.join("Assets/Materials")).unwrap();
    let mut harness = Harness::new();
    open_asset_fixture(&mut harness, &fixture);

    let labels = project_panel_frame(&mut harness, Vec::new());
    let folder = position_of(&labels, "Materials");
    project_panel_frame(&mut harness, vec![Event::PointerMoved(folder)]);
    project_panel_frame(
        &mut harness,
        vec![button(folder, PointerButton::Secondary, true)],
    );
    project_panel_frame(
        &mut harness,
        vec![button(folder, PointerButton::Secondary, false)],
    );
    let menu = project_panel_frame(&mut harness, Vec::new());
    let create = last_position_of(&menu, "Create");
    harness.click(create, project_panel::show);
    let submenu = project_panel_frame(&mut harness, Vec::new());
    let material = position_of(&submenu, "Material");
    harness.click(material, project_panel::show);
    assert_eq!(
        harness.state.project_dialog,
        Some(project_panel::ProjectDialog::NewMaterial {
            folder: "Materials".to_owned(),
            name: "New Material".to_owned(),
        })
    );

    let input = harness.input(vec![key(egui::Key::Enter)]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), state);
    });
    output.textures_delta.clear();
    assert!(
        fixture
            .0
            .join("Assets/Materials/New Material.rvemat")
            .is_file()
    );
}

/// Модель из двух частей: Mesh Renderer показывает два слота материалов.
fn two_part_model() -> Arc<Model> {
    let mut model = (*cube()).clone();
    model.meshes.push(model.meshes[0].clone());
    Arc::new(model)
}

#[test]
fn showing_a_multi_part_mesh_leaves_the_scene_untouched() {
    let mut harness = Harness::new();
    let model = VirtualPath::parse("/multi.fbx").unwrap();
    let id = harness
        .scene_mut()
        .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
        .unwrap();
    harness.scene_mut().select(Some(id.as_str()));
    harness
        .state
        .models
        .insert("multi.fbx".to_owned(), two_part_model());
    let revision = harness.scene().revision();
    let can_undo = harness.scene().can_undo();
    let dirty = harness.scene().is_dirty();
    for _ in 0..3 {
        harness.panel(Vec::new(), inspector::show);
    }
    let scene = harness.scene();
    assert_eq!(scene.revision(), revision);
    assert_eq!(scene.can_undo(), can_undo);
    assert_eq!(scene.is_dirty(), dirty);
    let mesh = scene.object(&id).unwrap().mesh_renderer.as_ref().unwrap();
    assert!(mesh.materials.is_empty(), "{:?}", mesh.materials);
}

/// Надписи кадра вместе с прямоугольниками, которые они занимают.
fn collect_labels(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
    match shape {
        egui::Shape::Text(text) => {
            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
            out.push((text.galley.text().to_owned(), rect));
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                collect_labels(shape, out);
            }
        }
        _ => {}
    }
}

impl Harness {
    /// Один кадр с `panel`; возвращает надписи, нарисованные в этом кадре.
    fn labels(&mut self, events: Vec<Event>, panel: Panel) -> Vec<(String, Rect)> {
        let input = self.input(events);
        let state = &mut self.state;
        let mut output = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| panel(ui, state));
        });
        output.textures_delta.clear();
        let mut labels = Vec::new();
        for clipped in &output.shapes {
            collect_labels(&clipped.shape, &mut labels);
        }
        labels
    }
}

fn material_preview_panel(ui: &mut egui::Ui, state: &mut EditorState) {
    crate::ui::material_preview::show(ui, state);
}

fn terrain_manifest_panel(ui: &mut egui::Ui, state: &mut EditorState) {
    crate::ui::asset_inspector::show_terrain_manifest(ui, state, "Terrain.rveterrain");
}

#[test]
fn material_preview_without_a_selected_asset_shows_a_hint_instead_of_an_old_image() {
    let mut harness = Harness::new();
    // Текстура от прежнего материала остаётся зарегистрированной, но без выбора её не показываем.
    harness.state.material_preview_texture = Some(egui::TextureId::default());
    let hint = "Select a material or shader";
    let labels = harness.labels(Vec::new(), material_preview_panel);
    assert!(labels.iter().any(|(text, _)| text == hint), "{labels:?}");
    harness.state.material_preview_asset = Some("/materials/steel.rvemat".to_owned());
    let labels = harness.labels(Vec::new(), material_preview_panel);
    assert!(labels.iter().all(|(text, _)| text != hint), "{labels:?}");
}

#[test]
fn scene_camera_button_opens_editor_controls_on_the_right() {
    let mut h = Harness::new();
    let labels = h.labels(Vec::new(), scene_view::show);
    let button = labels.iter().find(|(name, _)| name == "Camera").unwrap().1;
    assert!(button.center().x > SCREEN.center().x);
    h.click(button.center(), scene_view::show);
    let labels = h.labels(Vec::new(), scene_view::show);
    for field in ["Speed", "FOV", "Post Process", "None"] {
        assert!(labels.iter().any(|(text, _)| text == field), "{field}");
    }
}

#[test]
fn scene_overlays_toggle_independently_without_reopening_the_menu() {
    let mut h = Harness::new();
    assert!(h.state.scene_view.show_grid);
    let labels = h.labels(Vec::new(), scene_view::show);
    assert!(!labels.iter().any(|(text, _)| text == "Colliders"));
    for name in [
        "Overlays",
        "Grid",
        "Colliders",
        "Audio Zones",
        "Acoustics",
        "Splines",
    ] {
        let labels = h.labels(Vec::new(), scene_view::show);
        let (_, rect) = labels
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        h.click(rect.center(), scene_view::show);
    }
    assert!(!h.state.scene_view.show_grid);
    assert!(h.state.scene_view.show_colliders);
    assert!(h.state.scene_view.show_audio_zones);
    assert!(h.state.scene_view.show_acoustics);
    assert!(h.state.scene_view.hide_splines);
    let labels = h.labels(Vec::new(), scene_view::show);
    assert!(labels.iter().any(|(text, _)| text == "Acoustics"));
    assert!(!labels.iter().any(|(text, _)| text == "Foliage"));
}

#[test]
fn create_menu_opens_material_and_shader_items_without_a_second_create_level() {
    let mut harness = Harness::new();
    let labels = project_panel_frame(&mut harness, Vec::new());
    let root = last_position_of(&labels, "Assets");
    for event in [
        Event::PointerMoved(root),
        button(root, PointerButton::Secondary, true),
        button(root, PointerButton::Secondary, false),
    ] {
        project_panel_frame(&mut harness, vec![event]);
    }
    let labels = harness.labels(Vec::new(), project_panel::show);
    let button = labels
        .iter()
        .find(|(text, _)| text == "Create")
        .map(|(_, rect)| rect.center())
        .expect("кнопка Create в шапке");
    harness.click(button, project_panel::show);
    let labels = harness.labels(Vec::new(), project_panel::show);
    let count = |name: &str| labels.iter().filter(|(text, _)| text == name).count();
    assert_eq!(count("Create"), 1, "{labels:?}");
    assert_eq!(count("Material"), 1, "{labels:?}");
    assert_eq!(count("Shader"), 1, "{labels:?}");
    for name in [
        "Folder",
        "Scene",
        "Terrain",
        "Camera Settings",
        "Post Processing",
        "Physics Material",
    ] {
        assert_eq!(count(name), 1, "{labels:?}");
    }
    let y = |name: &str| {
        labels
            .iter()
            .find(|(text, _)| text == name)
            .unwrap()
            .1
            .center()
            .y
    };
    assert!(y("Folder") < y("Scene"));
    assert!(
        y("Scene") - y("Folder") > y("Terrain") - y("Scene"),
        "separator follows Folder"
    );
}

#[test]
fn create_context_menu_writes_new_asset_types_into_its_target_folder() {
    for (item, file) in [
        ("Folder", "New Folder"),
        ("Scene", "New Scene.rvescene"),
        ("Terrain", "New Terrain.rveterrain"),
        ("Camera Settings", "New Camera Settings.camerasettings"),
        ("Post Processing", "New Post Processing.postprocess"),
        ("Physics Material", "New Physics Material.rvephysmat"),
    ] {
        let fixture = ProjectFixture::new("");
        std::fs::create_dir(fixture.0.join("Assets/Target")).unwrap();
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let labels = project_panel_frame(&mut h, Vec::new());
        let target = position_of(&labels, "Target");
        for event in [
            Event::PointerMoved(target),
            button(target, PointerButton::Secondary, true),
            button(target, PointerButton::Secondary, false),
        ] {
            project_panel_frame(&mut h, vec![event]);
        }
        let labels = project_panel_frame(&mut h, Vec::new());
        h.click(last_position_of(&labels, "Create"), project_panel::show);
        let labels = project_panel_frame(&mut h, Vec::new());
        h.click(position_of(&labels, item), project_panel::show);
        let input = h.input(vec![key(egui::Key::Enter)]);
        let state = &mut h.state;
        let mut output = h
            .ctx
            .run_ui(input, |ui| project_panel::show_dialog(ui.ctx(), state));
        output.textures_delta.clear();
        assert!(
            fixture.0.join("Assets/Target").join(file).exists(),
            "{item}"
        );
        assert!(!fixture.0.join("Assets").join(file).exists(), "{item}");
    }
}

#[test]
fn game_object_terrain_dialog_creates_files_and_one_undoable_object() {
    let fixture = ProjectFixture::new("");
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let earlier = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness.state.project_dialog = Some(project_panel::ProjectDialog::NewTerrain {
        folder: String::new(),
        name: "Island".to_owned(),
        with_object: true,
    });

    let input = harness.input(vec![key(egui::Key::Enter)]);
    let state = &mut harness.state;
    let mut output = harness
        .ctx
        .run_ui(input, |ui| project_panel::show_dialog(ui.ctx(), state));
    output.textures_delta.clear();

    let assets = fixture.0.join("Assets");
    assert!(assets.join("Island.rveterrain").is_file());
    assert!(assets.join("Island.chunks/c_0_0.rvetchunk").is_file());
    assert!(assets.join("Island.layers/default.png").is_file());
    let scene = harness.scene();
    assert!(scene.can_undo());
    let object = scene
        .document()
        .objects
        .iter()
        .find(|object| object.terrain.is_some())
        .unwrap();
    assert!(object.is_static);
    assert!(object.parent.is_none());
    assert_eq!(object.name.as_deref(), Some("Island"));
    assert_eq!(
        harness.state.pending_frame.as_deref(),
        Some(object.id.as_str())
    );

    let mut changes = crate::asset_watch::AssetChanges::default();
    changes.paths.extend(
        [
            "Island.rveterrain",
            "Island.chunks/c_0_0.rvetchunk",
            "Island.layers/default.png",
        ]
        .into_iter()
        .map(|path| VirtualPath::parse(path).unwrap()),
    );
    changes
        .directory_paths
        .insert(VirtualPath::parse("Island.chunks").unwrap());
    changes
        .directory_paths
        .insert(VirtualPath::parse("Island.layers").unwrap());
    let root = assets.clone();
    let scene = harness.state.scene.as_mut().unwrap();
    let affected = scene.terrains_mut().inspect_changes(&changes, &root).1;
    for slot in affected {
        scene.reload_terrain_from_disk(slot, &root).unwrap();
    }
    assert!(scene.can_undo(), "asset-creation events must be suppressed");
    changes.rescan = true;
    assert!(
        scene
            .terrains_mut()
            .inspect_changes(&changes, &root)
            .1
            .is_empty()
    );

    assert!(harness.scene_mut().undo());
    assert!(
        !harness
            .scene()
            .document()
            .objects
            .iter()
            .any(|object| object.terrain.is_some())
    );
    assert!(
        harness
            .scene()
            .terrains()
            .by_path("Island.rveterrain")
            .is_none()
    );
    assert!(assets.join("Island.rveterrain").is_file());
    assert!(harness.scene().object(&earlier).is_some());
    assert!(harness.scene_mut().undo());
    assert!(harness.scene().object(&earlier).is_none());
    assert!(harness.scene_mut().redo());
}

#[test]
fn project_terrain_creation_registers_writes_before_the_asset_is_loaded() {
    let fixture = ProjectFixture::new("");
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let earlier = harness
        .scene_mut()
        .create_object(&NewObject::Empty, None)
        .unwrap();
    harness.state.project_dialog = Some(project_panel::ProjectDialog::NewTerrain {
        folder: String::new(),
        name: "Island".to_owned(),
        with_object: false,
    });

    let input = harness.input(vec![key(egui::Key::Enter)]);
    let state = &mut harness.state;
    let mut output = harness
        .ctx
        .run_ui(input, |ui| project_panel::show_dialog(ui.ctx(), state));
    output.textures_delta.clear();

    let assets = fixture.0.join("Assets");
    let scene = harness.state.scene.as_mut().unwrap();
    scene
        .terrains_mut()
        .load_path(&assets, "Island.rveterrain")
        .unwrap();
    let mut changes = crate::asset_watch::AssetChanges::default();
    changes
        .paths
        .insert(VirtualPath::parse("Island.rveterrain").unwrap());
    changes
        .paths
        .insert(VirtualPath::parse("Island.chunks/c_0_0.rvetchunk").unwrap());
    changes
        .directory_paths
        .insert(VirtualPath::parse("Island.chunks").unwrap());
    let affected = scene.terrains_mut().inspect_changes(&changes, &assets).1;
    assert!(affected.is_empty());
    assert!(scene.can_undo());
    assert!(scene.undo());
    assert!(scene.object(&earlier).is_none());
}

#[test]
fn terrain_paged_inspector_drag_commits_once_with_shared_coordinates() {
    let project = ProjectFixture::new("");
    let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
        0, "Clay", "a.png",
    )]);
    desc.chunks = crate::terrain_edit::streaming_tests::grid(9, 1);
    project.write_asset("Terrain.rveterrain", &desc.to_toml().unwrap());
    let mut h = Harness::new();
    h.state.project = Some(OpenProject::open(&project.0).unwrap());
    let panel = terrain_manifest_panel;
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    let row = labels
        .iter()
        .find(|(t, _)| t == "Height Step")
        .unwrap()
        .1
        .center();
    let at = labels
        .iter()
        .find(|(t, r)| {
            t != "Height Step" && r.center().x > row.x && (r.center().y - row.y).abs() < 3.
        })
        .unwrap_or_else(|| panic!("{labels:?}"))
        .1
        .center();
    let pages = |h: &Harness| {
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .pages()
            .unwrap()
            .clone()
    };
    let original = pages(&h);
    h.panel(vec![Event::PointerMoved(at)], panel);
    h.panel(vec![button(at, PointerButton::Primary, true)], panel);
    let end = at + vec2(30., 0.);
    for amount in [10., 20., 30.] {
        h.panel(vec![Event::PointerMoved(at + vec2(amount, 0.))], panel);
        assert!(std::sync::Arc::ptr_eq(&original, &pages(&h)));
    }
    h.panel(vec![button(end, PointerButton::Primary, false)], panel);
    let updated = pages(&h);
    assert_ne!(updated.desc().height_step, desc.height_step);
    assert!(std::sync::Arc::ptr_eq(&updated.area, &original.area));
    assert_eq!(updated.metrics().0, 0);
    assert!(h.scene_mut().undo());
    assert_eq!(pages(&h).desc(), &desc);
    assert!(!h.scene().can_undo());
}

#[test]
fn terrain_variation_combos_commit_to_history_and_persist() {
    let fixture = ProjectFixture::new("");
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let mut scene = harness.state.scene.take().unwrap();
    scene
        .create_terrain(
            VirtualPath::parse("Terrain.rveterrain").unwrap(),
            VirtualPath::parse("Terrain.layers/default.png").unwrap(),
            crate::terrain_edit::grey_albedo_png().unwrap(),
            [0.0; 3],
        )
        .unwrap();
    harness.state.scene = Some(scene);

    let label_at = |labels: &[(String, Rect)], text: &str| {
        labels
            .iter()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| panic!("{text:?} not found in {labels:?}"))
            .1
            .center()
    };
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "Layers (1)"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "0 — Default"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "Free"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "Offset"), terrain_manifest_panel);
    assert_eq!(
        harness
            .scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .layers[0]
            .variation,
        engine_terrain::TerrainTileVariation::Offset
    );
    assert!(harness.scene().can_undo());

    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "All"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "Top Only"), terrain_manifest_panel);
    assert_eq!(
        harness
            .scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .render
            .as_ref()
            .unwrap()
            .variation_projections,
        Some(engine_terrain::TerrainVariationProjections::TopOnly)
    );

    harness
        .scene_mut()
        .terrains_mut()
        .save_dirty(&fixture.0.join("Assets"))
        .unwrap();
    let source = std::fs::read_to_string(fixture.0.join("Assets/Terrain.rveterrain")).unwrap();
    let saved = engine_terrain::TerrainDesc::from_toml(&source).unwrap();
    assert_eq!(
        saved.layers[0].variation,
        engine_terrain::TerrainTileVariation::Offset
    );
    assert_eq!(
        saved.render.unwrap().variation_projections,
        Some(engine_terrain::TerrainVariationProjections::TopOnly)
    );
}

#[test]
fn terrain_texture_path_commits_only_after_typing_finishes() {
    let fixture = ProjectFixture::new("");
    let mut harness = Harness::new();
    harness.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    harness
        .scene_mut()
        .create_terrain(
            VirtualPath::parse("Terrain.rveterrain").unwrap(),
            VirtualPath::parse("Terrain.layers/default.png").unwrap(),
            crate::terrain_edit::grey_albedo_png().unwrap(),
            [0.0; 3],
        )
        .unwrap();

    let label_at = |labels: &[(String, Rect)], text: &str| {
        labels
            .iter()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| panic!("{text:?} not found in {labels:?}"))
            .1
            .center()
    };
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "Layers (1)"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    harness.click(label_at(&labels, "0 — Default"), terrain_manifest_panel);
    let labels = harness.labels(Vec::new(), terrain_manifest_panel);
    let normal_label = labels
        .iter()
        .find(|(label, _)| label == "Normal")
        .unwrap()
        .1
        .center();
    harness.click(pos2(140.0, normal_label.y), terrain_manifest_panel);

    let revision = harness
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap()
        .revision();
    harness.panel(vec![Event::Text("/T".to_owned())], terrain_manifest_panel);
    assert_eq!(
        harness
            .scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .layers[0]
            .normal,
        None
    );
    assert_eq!(
        harness
            .scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .revision(),
        revision
    );

    harness.panel(
        vec![Event::Text("errain.layers/normal.png".to_owned())],
        terrain_manifest_panel,
    );
    assert_eq!(
        harness
            .scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .revision(),
        revision
    );
    harness.panel(vec![key(egui::Key::Enter)], terrain_manifest_panel);
    let terrain = harness
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap();
    assert_eq!(
        terrain.terrain().desc().layers[0].normal.as_deref(),
        Some("/Terrain.layers/normal.png")
    );
    assert_eq!(terrain.revision(), revision + 1);
}

#[test]
fn renaming_a_folder_in_project_updates_references_in_files_and_the_open_scene() {
    let fixture =
        ProjectFixture::new("# каталог\n[[prefabs]]\npath = \"/prefabs/crate.rveprefab\"\n");
    fixture.write_asset("prefabs/crate.rveprefab", "[[objects]]\nid = \"root\"\n");
    let scene_text = "# Главная сцена\n[[assets]]\npath = \"/prefabs/crate.rveprefab\"\n\n\
                      [[instances]]\nid = \"crate\" # ящик\nprefab = \"/prefabs/crate.rveprefab\"\n\n\
                      [[objects]]\nid = \"cam\"\n[objects.camera]\n";
    fixture.write_asset("scenes/main.rvescene", scene_text);
    let mut harness = Harness::new();
    let project = OpenProject::open(&fixture.0).unwrap();
    let loader = project.prefab_loader();
    harness.state.project = Some(project);
    let mut scene = EditorScene::parse(
        VirtualPath::parse("scenes/main.rvescene").unwrap(),
        scene_text,
        loader,
    )
    .unwrap();
    scene
        .create_object(&NewObject::Empty, None)
        .expect("fixture edit adds a history entry");
    scene
        .save(
            &fixture.0.join("Assets/scenes/main.rvescene"),
            VirtualPath::parse("scenes/main.rvescene").unwrap(),
        )
        .unwrap();
    let scene_text =
        std::fs::read_to_string(fixture.0.join("Assets/scenes/main.rvescene")).unwrap();
    harness.state.scene = Some(scene);

    let references = project_panel::find_references(&mut harness.state, "prefabs");
    let mut files = references
        .files
        .iter()
        .map(|reference| (reference.source.to_string(), reference.count))
        .collect::<Vec<_>>();
    files.sort();
    assert_eq!(
        files,
        [
            ("Assets/scenes/main.rvescene".to_owned(), 2),
            ("prefabs.rveprefabs".to_owned(), 1),
        ]
    );
    assert!(references.unsaved.is_empty());
    harness.state.project_dialog = Some(project_panel::ProjectDialog::Rename {
        path: "prefabs".to_owned(),
        name: "heavy".to_owned(),
        references,
        update_references: true,
    });
    let input = harness.input(vec![key(egui::Key::Enter)]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), state);
    });
    output.textures_delta.clear();

    let read = |path: &str| std::fs::read_to_string(fixture.0.join(path)).unwrap();
    assert_eq!(
        read("Assets/scenes/main.rvescene"),
        scene_text.replace("/prefabs/", "/heavy/"),
        "комментарии и форматирование сохраняются"
    );
    assert_eq!(
        read("prefabs.rveprefabs"),
        "# каталог\n[[prefabs]]\npath = \"/heavy/crate.rveprefab\"\n"
    );
    let scene = harness.scene();
    assert!(!scene.is_dirty(), "сохранённая сцена переписана и на диске");
    assert_eq!(
        scene.document().instances[0].prefab.as_str(),
        "heavy/crate.rveprefab"
    );
    assert!(
        scene
            .view()
            .objects
            .iter()
            .any(|object| object.id == "crate")
    );
    assert!(
        harness.scene_mut().undo(),
        "сохранённая правка остаётся undoable"
    );
    assert_eq!(
        harness.scene().document().instances[0].prefab.as_str(),
        "heavy/crate.rveprefab",
        "Undo keeps the irreversible path remap"
    );
    let scene_file = fixture.0.join("Assets/scenes/main.rvescene");
    harness
        .scene_mut()
        .save(
            &scene_file,
            VirtualPath::parse("scenes/main.rvescene").unwrap(),
        )
        .unwrap();
    let saved = std::fs::read_to_string(&scene_file).unwrap();
    assert!(saved.contains("/heavy/crate.rveprefab"));
    assert!(!saved.contains("/prefabs/crate.rveprefab"));
    assert!(harness.scene_mut().redo());
    assert_eq!(
        harness.scene().document().instances[0].prefab.as_str(),
        "heavy/crate.rveprefab"
    );
    harness
        .scene_mut()
        .save(
            &scene_file,
            VirtualPath::parse("scenes/main.rvescene").unwrap(),
        )
        .unwrap();
}

const CAMERA_SCENE: &str = "[[objects]]\nid = \"cam\"\n[objects.camera]\n";

#[test]
fn deleting_a_referenced_file_lists_unsaved_references_and_rename_without_update_moves_the_scene() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("models/a.fbx", "fbx");
    fixture.write_asset("scenes/main.rvescene", CAMERA_SCENE);
    let mut harness = Harness::new();
    let project = OpenProject::open(&fixture.0).unwrap();
    let loader = project.prefab_loader();
    harness.state.project = Some(project);
    let mut scene = EditorScene::parse(
        VirtualPath::parse("scenes/main.rvescene").unwrap(),
        CAMERA_SCENE,
        loader,
    )
    .unwrap();
    scene
        .create_object(
            &NewObject::Mesh(
                VirtualPath::parse("/models/a.fbx").unwrap(),
                [0.0; 3].into(),
            ),
            None,
        )
        .unwrap();
    harness.state.scene = Some(scene);

    let references = project_panel::find_references(&mut harness.state, "models/a.fbx");
    assert!(references.files.is_empty());
    assert_eq!(references.unsaved, ["Assets/scenes/main.rvescene"]);

    // Переименование папки со сценой без обновления ссылок всё равно переносит путь сцены.
    harness.state.project_dialog = Some(project_panel::ProjectDialog::Rename {
        path: "scenes".to_owned(),
        name: "levels".to_owned(),
        references: project_panel::AssetReferences::default(),
        update_references: false,
    });
    let input = harness.input(vec![key(egui::Key::Enter)]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), state);
    });
    output.textures_delta.clear();
    assert_eq!(
        harness.scene().path().map(VirtualPath::as_str),
        Some("levels/main.rvescene")
    );
    assert!(harness.scene().is_dirty());
}

fn preferences_frame(
    harness: &mut Harness,
    preferences: &mut preferences::Preferences,
    context: &preferences::PreferencesContext,
    events: Vec<Event>,
) -> Vec<(String, Pos2)> {
    let input = harness.input(events);
    let status = crate::mcp::McpStatus::default();
    let mut output = harness.ctx.run_ui(input, |ui| {
        preferences::show(ui.ctx(), preferences, &status, context)
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn preferences_click(
    harness: &mut Harness,
    preferences: &mut preferences::Preferences,
    context: &preferences::PreferencesContext,
    at: Pos2,
) {
    for events in [
        vec![Event::PointerMoved(at)],
        vec![button(at, PointerButton::Primary, true)],
        vec![button(at, PointerButton::Primary, false)],
        Vec::new(),
    ] {
        preferences_frame(harness, preferences, context, events);
    }
}

#[test]
fn preferences_tabs_choose_the_code_editor_and_show_versions() {
    let mut harness = Harness::new();
    let mut preferences = preferences::Preferences::default();
    let context = preferences::PreferencesContext {
        project_root: None,
        cache_locked: false,
    };
    preferences.select_tab(preferences::PreferencesTab::Mcp);
    let code = crate::ide::Ide {
        name: "Visual Studio Code".into(),
        path: std::path::PathBuf::from("C:/Code/Code.exe"),
        opens_folder: true,
    };
    let zed = crate::ide::Ide {
        name: "Zed".into(),
        path: std::path::PathBuf::from("C:/Zed/Zed.exe"),
        opens_folder: true,
    };
    preferences.set_detected_ides(vec![code, zed.clone()]);
    preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    position_of(&labels, "MCP Server");

    preferences_click(
        &mut harness,
        &mut preferences,
        &context,
        position_of(&labels, "External Tools"),
    );
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    let combo = position_of(&labels, "Auto (Visual Studio Code)");
    preferences_click(&mut harness, &mut preferences, &context, combo);
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    position_of(&labels, "System default");
    preferences_click(
        &mut harness,
        &mut preferences,
        &context,
        last_position_of(&labels, "Zed"),
    );
    assert_eq!(
        preferences.take_pending_ide(),
        Some(crate::ide::IdeSetting::Program(zed))
    );

    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    preferences_click(
        &mut harness,
        &mut preferences,
        &context,
        position_of(&labels, "Cache"),
    );
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    position_of(&labels, "Open a project to see its cache.");

    preferences_click(
        &mut harness,
        &mut preferences,
        &context,
        position_of(&labels, "About"),
    );
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    position_of(&labels, "rve-sdk");
    position_of(&labels, "engine-render");
    position_of(&labels, crate::VERSION);
}

#[test]
fn preferences_cache_tab_blocks_clearing_while_the_project_is_busy() {
    let fixture = ProjectFixture::new("");
    let mut harness = Harness::new();
    let mut preferences = preferences::Preferences::default();
    preferences.select_tab(preferences::PreferencesTab::Cache);
    let context = preferences::PreferencesContext {
        project_root: Some(fixture.0.clone()),
        cache_locked: true,
    };
    preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    let labels = preferences_frame(&mut harness, &mut preferences, &context, Vec::new());
    position_of(&labels, "Rust scripts build (cargo target)");
    position_of(
        &labels,
        "Stop Play and wait for builds to finish to clear the cache.",
    );
}

#[test]
fn toolbar_tool_buttons_switch_tool_space_and_snap() {
    let mut harness = Harness::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
    harness.state.project = Some(OpenProject::open(Path::new(dir)).unwrap());
    let mut dock = default_layout();
    let mut frame = |harness: &mut Harness, events: Vec<Event>| {
        let input = harness.input(events);
        let state = &mut harness.state;
        let mut output = harness
            .ctx
            .run_ui(input, |ui| toolbar::show(ui, state, &mut dock));
        output.textures_delta.clear();
        output.shapes
    };
    let mut click = |harness: &mut Harness, text: &str| {
        let shapes = frame(harness, Vec::new());
        let at = find_text(&shapes, text).unwrap_or_else(|| panic!("{text} not shown"));
        frame(harness, vec![Event::PointerMoved(at)]);
        frame(harness, vec![button(at, PointerButton::Primary, true)]);
        frame(harness, vec![button(at, PointerButton::Primary, false)]);
    };
    click(&mut harness, "Rotate");
    assert_eq!(harness.state.tool, GizmoTool::Rotate);
    click(&mut harness, "Local");
    assert_eq!(
        harness.state.space,
        crate::viewport::gizmo::GizmoSpace::Local
    );
    let snap = harness.state.snap.enabled;
    click(&mut harness, "Snap");
    assert_eq!(harness.state.snap.enabled, !snap);
}

#[test]
fn scene_press_routes_same_frame_wasd_away_from_a_number_edit() {
    let mut harness = Harness::new();
    let mut dock = DockState::new(vec![Tab::Scene]);
    let [_, inspector] = dock.main_surface_mut().split_right(
        egui_dock::NodeIndex::root(),
        0.65,
        vec![Tab::Inspector],
    );
    let inspector_rect = Rect::from_min_size(pos2(800.0, 30.0), vec2(240.0, 300.0));
    let scene_rect = Rect::from_min_size(pos2(20.0, 50.0), vec2(650.0, 480.0));
    let mut value = 0.05_f32;
    let mut field = egui::Id::NULL;
    let mut frames = |h: &mut Harness, events: Vec<Event>| {
        let raw = h.input(events);
        let state = &mut h.state;
        let mut camera_before = target(&state.camera);
        let mut output = h.ctx.run_ui(raw, |ui| {
            state.scene_view.visible = true;
            state.scene_view.rect = Some(scene_rect);
            scene_camera_input(ui.ctx(), state, &mut dock);
            egui::Area::new(egui::Id::new("test_inspector"))
                .fixed_pos(inspector_rect.min)
                .show(ui.ctx(), |ui| {
                    let response = ui.add(
                        egui::DragValue::new(&mut value)
                            .fixed_decimals(2)
                            .update_while_editing(false),
                    );
                    field = response.id;
                });
            if state.scene_camera_flying && ui.input(|i| i.key_down(egui::Key::W)) {
                state.camera.fly(0.25, 0.0, 0.0);
            }
            camera_before = target(&state.camera) - camera_before;
        });
        output.textures_delta.clear();
        (
            value,
            field,
            camera_before,
            dock.find_active_focused().map(|(_, tab)| *tab),
        )
    };
    let (_, field, _, _) = frames(&mut harness, vec![]);
    harness.ctx.memory_mut(|memory| memory.request_focus(field));
    let _ = frames(&mut harness, vec![]);
    let _ = frames(
        &mut harness,
        vec![
            key_with(egui::Key::A, Modifiers::COMMAND),
            Event::Text("0.04".into()),
        ],
    );
    let at = scene_rect.center();
    let (value, _, motion, active) = frames(
        &mut harness,
        vec![
            Event::PointerMoved(at),
            button(at, PointerButton::Secondary, true),
            key(egui::Key::W),
            Event::Text("w".into()),
        ],
    );
    assert!((value - 0.04).abs() < 1e-6, "edited value: {value}");
    assert!(motion.length() > 0.01);
    assert_eq!(active, Some(Tab::Scene));
    assert!(harness.ctx.memory(|mem| mem.focused().is_none()));
    let _ = frames(
        &mut harness,
        vec![button(at, PointerButton::Secondary, false)],
    );
    assert!(harness.ctx.memory(|mem| mem.focused().is_none()));
    let _ = inspector;
    let stroke = focus_border_stroke(crate::settings::AppearanceSettings::default());
    assert_eq!(stroke.width, 2.0);
    assert_eq!(stroke.color, ITEM_SELECTION);
}

#[test]
fn inspector_texture_scale_reset_persists_one_slot_without_touching_the_others() {
    let fixture = ProjectFixture::new("");
    let path = "materials/tiled.rvemat";
    fixture.write_asset(
        path,
        "[texture_scales]\nbase_color_texture = 2.0\nnormal_texture = 0.5\n",
    );
    let mut harness = Harness::new();
    let project = OpenProject::open(&fixture.0).unwrap();
    let entries = project.assets_dir.list().unwrap();
    harness.state.materials.refresh_all(&project, &entries);
    harness.state.project = Some(project);
    harness.state.inspected_asset = Some(path.to_owned());
    let words = inspector_frame(&mut harness, vec![]);
    let first_scale = words
        .iter()
        .find(|(word, _)| word == "Texture Scale")
        .unwrap()
        .1;
    let reset_text_origin = words
        .iter()
        .filter(|(word, _)| word == "↺")
        .min_by(|(_, a), (_, b)| {
            (a.y - first_scale.y)
                .abs()
                .total_cmp(&(b.y - first_scale.y).abs())
        })
        .unwrap()
        .1;
    assert!((reset_text_origin.y - first_scale.y).abs() < 6.0);
    inspector_click(&mut harness, reset_text_origin);
    let reopened = OpenProject::open(&fixture.0).unwrap();
    let parsed =
        engine_scene::MaterialAsset::parse(path, &reopened.read_text(path).unwrap()).unwrap();
    assert!(!parsed.texture_scales.contains_key("base_color_texture"));
    assert_eq!(parsed.texture_scales["normal_texture"], 0.5);
    assert_eq!(
        parsed
            .resolve(&engine_scene::ShaderSchema::lit())
            .texture_scales[0],
        1.0
    );
}

#[test]
fn object_inspector_edits_one_shared_asset_without_per_object_copies() {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("materials/shared.rvemat", "[properties]\nroughness = 0.5\n");
    fixture.write_asset(
        "materials/independent.rvemat",
        "[properties]\nroughness = 0.2\n",
    );
    let mut harness = Harness::new();
    let project = OpenProject::open(&fixture.0).unwrap();
    let entries = project.assets_dir.list().unwrap();
    harness.state.materials.refresh_all(&project, &entries);
    harness.state.project = Some(project);
    let shared = VirtualPath::parse("materials/shared.rvemat").unwrap();
    let independent = VirtualPath::parse("materials/independent.rvemat").unwrap();
    let model = VirtualPath::parse("model.fbx").unwrap();
    let first = harness
        .scene_mut()
        .create_object(&NewObject::Mesh(model.clone(), [0.0; 3].into()), None)
        .unwrap();
    let second = harness
        .scene_mut()
        .create_object(&NewObject::Mesh(model.clone(), [0.0; 3].into()), None)
        .unwrap();
    let third = harness
        .scene_mut()
        .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
        .unwrap();
    for (id, path) in [
        (&first, &shared),
        (&second, &shared),
        (&third, &independent),
    ] {
        harness
            .scene_mut()
            .set_mesh_materials(id, vec![Some(path.clone())])
            .unwrap();
    }
    harness.scene_mut().select(Some(first.as_str()));
    let input = harness.input(vec![]);
    let state = &mut harness.state;
    let mut output = harness.ctx.run_ui(input, |ui| inspector::show(ui, state));
    output.textures_delta.clear();
    let title = texts(&output.shapes);
    assert!(
        title
            .iter()
            .any(|(label, _)| label.contains("Element 0") && label.contains(shared.as_str())),
        "{title:?}"
    );
    let mut edit = state
        .materials
        .material(shared.as_str())
        .unwrap()
        .effective_asset()
        .unwrap()
        .clone();
    edit.properties
        .insert("roughness".into(), toml::Value::Float(0.77));
    asset_inspector::save_material(state, shared.as_str(), edit);
    let reopen = OpenProject::open(&fixture.0).unwrap();
    let value = |project: &OpenProject, path: &VirtualPath| {
        let src = project.read_text(path.as_str()).unwrap();
        engine_scene::MaterialAsset::parse(path.as_str(), &src)
            .unwrap()
            .properties["roughness"]
            .as_float()
            .unwrap()
    };
    for id in [&first, &second, &third] {
        let object = state.scene.as_ref().unwrap().object(id).unwrap();
        let mesh = object.mesh_renderer.as_ref().unwrap();
        assert!(mesh.material.is_none());
        let path = mesh.materials[0].as_ref().unwrap();
        assert_eq!(value(&reopen, path), if id == &third { 0.2 } else { 0.77 });
    }
    asset_inspector::apply_material_history(state, shared.as_str(), false);
    assert_eq!(value(&OpenProject::open(&fixture.0).unwrap(), &shared), 0.5);
    asset_inspector::apply_material_history(state, shared.as_str(), true);
    assert_eq!(
        value(&OpenProject::open(&fixture.0).unwrap(), &shared),
        0.77
    );
}

/// Run the real Project drag source and Scene drop target in the same egui pass.
fn drag_to_scene_frame(h: &mut Harness, events: Vec<Event>) -> Vec<(String, Pos2)> {
    let input = h.input(events);
    let state = &mut h.state;
    let mut output = h.ctx.run_ui(input, |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let split = 410.0;
                let project = Rect::from_min_max(SCREEN.min, pos2(split, SCREEN.max.y));
                let scene = Rect::from_min_max(pos2(split, SCREEN.min.y), SCREEN.max);
                let mut left = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("drag_project")
                        .max_rect(project),
                );
                left.set_clip_rect(project);
                project_panel::show(&mut left, state);
                let mut right =
                    ui.new_child(egui::UiBuilder::new().id_salt("drag_scene").max_rect(scene));
                right.set_clip_rect(scene);
                scene_view::show(&mut right, state);
            });
    });
    output.textures_delta.clear();
    texts(&output.shapes)
}

fn start_project_drag(h: &mut Harness, asset: &str, at: Pos2) {
    let texts = drag_to_scene_frame(h, Vec::new());
    let source = position_of(&texts, asset);
    for event in [
        Event::PointerMoved(source),
        button(source, PointerButton::Primary, true),
        Event::PointerMoved(at),
    ] {
        drag_to_scene_frame(h, vec![event]);
    }
    drag_to_scene_frame(h, Vec::new());
}

fn project_scene_panel(h: &Harness, position: Vec3) -> Pos2 {
    let rect = h.state.scene_view.rect.unwrap();
    let [width, height] = h.state.scene_view.size;
    let [x, y] = project_point(
        h.state.camera.camera().view_projection(width, height),
        position,
    )
    .unwrap();
    rect.min + vec2(rect.width() * x, rect.height() * y)
}

fn setup_project_scene_drag() -> (ProjectFixture, Harness, String, String) {
    let fixture = ProjectFixture::new("");
    fixture.write_asset("paint.rvemat", "[properties]\nbase_color = [0.8, 0.1, 0.2]");
    fixture.write_asset(
        "cube.fbx",
        "not read by UI hit testing: CPU fixture is installed below",
    );
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.camera.set_view(View::Front);
    let path = VirtualPath::parse("/cube.fbx").unwrap();
    let a = h
        .scene_mut()
        .create_object(
            &NewObject::Mesh(path.clone(), [-2.4, 0.0, 0.0].into()),
            None,
        )
        .unwrap();
    let b = h
        .scene_mut()
        .create_object(&NewObject::Mesh(path, [2.4, 0.0, 0.0].into()), None)
        .unwrap();
    let scene_path = "main.rvescene";
    let file = fixture.0.join("Assets").join(scene_path);
    let path = VirtualPath::parse(scene_path).unwrap();
    h.scene_mut().save(&file, path.clone()).unwrap();
    let source = std::fs::read_to_string(file).unwrap();
    h.state.scene =
        Some(EditorScene::parse(path, &source, crate::scene_edit::no_prefabs()).unwrap());
    h.scene_mut().select(Some(&a));
    h.state.models.insert("cube.fbx".to_owned(), cube());
    drag_to_scene_frame(&mut h, Vec::new());
    (fixture, h, a, b)
}

#[test]
fn scene_material_drag_previews_a_then_b_without_edits_and_commits_only_on_release() {
    let (fixture, mut h, a, b) = setup_project_scene_drag();
    let revision = h.scene().revision();
    let a_at = project_scene_panel(&h, Vec3::new(-2.4, 0.0, 0.0));
    let b_at = project_scene_panel(&h, Vec3::new(2.4, 0.0, 0.0));
    let rect = h.state.scene_view.rect.unwrap();
    let empty = pos2(rect.center().x, rect.top() + 10.0);
    let asset = "paint.rvemat";
    start_project_drag(&mut h, asset, a_at);
    assert_eq!(h.state.scene_material_drag.as_ref().unwrap().object, a);
    drag_to_scene_frame(&mut h, vec![Event::PointerMoved(b_at)]);
    assert_eq!(h.state.scene_material_drag.as_ref().unwrap().object, b);
    drag_to_scene_frame(&mut h, vec![Event::PointerMoved(empty)]);
    assert!(h.state.scene_material_drag.is_none());
    drag_to_scene_frame(&mut h, vec![button(empty, PointerButton::Primary, false)]);
    assert_eq!(h.scene().revision(), revision);
    assert!(!h.scene().is_dirty() && !h.scene().can_undo());
    assert_eq!(h.scene().selection(), Some(a.as_str()));
    assert!(h.state.project_files.paths.is_empty());

    start_project_drag(&mut h, asset, b_at);
    drag_to_scene_frame(&mut h, vec![key(egui::Key::Escape)]);
    assert!(h.state.scene_material_drag.is_none());
    drag_to_scene_frame(&mut h, vec![button(b_at, PointerButton::Primary, false)]);
    assert_eq!(h.scene().revision(), revision);
    assert!(!h.scene().is_dirty() && !h.scene().can_undo());

    start_project_drag(&mut h, asset, b_at);
    drag_to_scene_frame(&mut h, vec![button(b_at, PointerButton::Primary, false)]);
    let has_assignment = |h: &Harness, id: &str| {
        h.scene()
            .object(id)
            .unwrap()
            .mesh_renderer
            .as_ref()
            .unwrap()
            .materials
            .first()
            .and_then(Option::as_ref)
            .is_some_and(|path| path.as_str() == asset)
    };
    assert!(h.state.scene_material_drag.is_none());
    assert!(!has_assignment(&h, &a) && has_assignment(&h, &b));
    assert_eq!(h.scene().revision(), revision + 1);
    assert!(h.scene().is_dirty() && h.scene().can_undo());
    assert_eq!(h.scene().selection(), Some(a.as_str()));
    assert!(h.scene_mut().undo());
    assert!(!has_assignment(&h, &b) && !h.scene().can_undo());
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("Assets").join(asset)).unwrap(),
        "[properties]\nbase_color = [0.8, 0.1, 0.2]"
    );
}

#[test]
fn scene_model_drag_places_once_at_snapped_preview_position_and_undo_removes_it() {
    let (_fixture, mut h, a, _) = setup_project_scene_drag();
    h.state.snap.enabled = true;
    h.state.snap.move_step = 0.5;
    let revision = h.scene().revision();
    let count = h.scene().document().objects.len();
    let at = project_scene_panel(&h, Vec3::new(-2.3, 0.21, 0.0));
    start_project_drag(&mut h, "cube.fbx", at);
    let preview = h.state.placement_preview.clone().unwrap();
    assert_eq!(preview.position, WorldPoint::from_meters([-2.0, 0.0, 1.0]));
    assert!(h.state.scene_material_drag.is_none());
    assert_eq!(h.scene().revision(), revision);
    assert_eq!(h.scene().selection(), Some(a.as_str()));
    drag_to_scene_frame(&mut h, vec![Event::PointerGone]);
    assert!(h.state.placement_preview.is_none() && !h.scene().is_dirty());
    drag_to_scene_frame(&mut h, vec![button(at, PointerButton::Primary, false)]);

    start_project_drag(&mut h, "cube.fbx", at);
    let preview = h.state.placement_preview.clone().unwrap();
    drag_to_scene_frame(&mut h, vec![button(at, PointerButton::Primary, false)]);
    assert!(h.state.placement_preview.is_none());
    assert_eq!(h.scene().document().objects.len(), count + 1);
    assert_eq!(h.scene().revision(), revision + 1);
    let id = h.scene().selection().unwrap();
    assert_eq!(
        h.scene().object(id).unwrap().transform.position,
        crate::viewport::placement::scene_position(preview.position)
    );
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().document().objects.len(), count);
}

#[test]
fn tree_generator_protects_edits_and_clears_the_previous_preview() {
    let fixture = ProjectFixture::new("");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.project_dialog = Some(project_panel::ProjectDialog::NewTree {
        folder: String::new(),
        name: "Oak".into(),
    });
    let input = h.input(vec![key(egui::Key::Enter)]);
    let mut output = h.ctx.run_ui(input, |ui| {
        project_panel::show_dialog(ui.ctx(), &mut h.state)
    });
    output.textures_delta.clear();
    assert!(fixture.0.join("Assets/Oak.rvetree").is_file());
    assert!(h.state.tree_editor_requested);
    h.panel(Vec::new(), super::tree_editor::show);
    fixture.write_asset("Bush.rvetree", "version = 1");
    h.state.tree_document.as_mut().unwrap().tree.style = engine_tree::TreeStyle::Ps1;
    crate::tree_edit::open(&mut h.state, "Bush.rvetree");
    assert_eq!(h.state.tree_pending_path.as_deref(), Some("Bush.rvetree"));
    assert_eq!(h.state.tree_document.as_ref().unwrap().path, "Oak.rvetree");
    h.state.tree_pending_path = None;
    crate::tree_edit::save(&mut h.state).unwrap();
    h.state.tree_preview.error = Some("old preview".into());
    crate::tree_edit::open(&mut h.state, "Bush.rvetree");
    assert_eq!(h.state.tree_document.as_ref().unwrap().path, "Bush.rvetree");
    assert!(h.state.tree_preview.error.is_none());
}

#[test]
fn new_pad_preset_dialog_creates_the_file_and_opens_it_in_the_pad_presets_window() {
    use project_panel::ProjectDialog;
    let fixture = ProjectFixture::new("");
    let mut h = Harness::new();
    open_asset_fixture(&mut h, &fixture);
    h.state.project_dialog = Some(ProjectDialog::NewPadPreset {
        folder: String::new(),
        name: "Hit".into(),
    });
    let input = h.input(vec![key(egui::Key::Enter)]);
    let state = &mut h.state;
    let mut output = h
        .ctx
        .run_ui(input, |ui| project_panel::show_dialog(ui.ctx(), state));
    output.textures_delta.clear();
    assert!(fixture.0.join("Assets/Hit.rvepadpreset").is_file());
    assert_eq!(
        h.state.pad_preset.as_ref().map(|doc| doc.path.as_str()),
        Some("Hit.rvepadpreset")
    );
    assert!(h.state.pad_preset_requested);

    // The window draws the preset and a dirty preset blocks opening another one.
    h.panel(Vec::new(), super::pad_presets::show);
    fixture.write_asset("Other.rvepadpreset", "");
    h.state.pad_preset.as_mut().unwrap().preset.name = "Changed".into();
    h.state.open_pad_preset("Other.rvepadpreset");
    assert_eq!(
        h.state.pad_preset.as_ref().unwrap().path,
        "Hit.rvepadpreset"
    );
}

#[test]
fn pad_preset_test_outside_play_holds_a_backend_session_until_the_preset_ends() {
    let mut h = Harness::new();
    let mut preset = engine_input::PadPreset::new(
        engine_input::new_guid(),
        "Hit".into(),
        rve_sdk::GamepadKind::DualSense,
    );
    preset.length = 0.05;
    h.state.test_pad_preset(std::sync::Arc::new(preset.clone()));
    assert!(h.state.pad_test_session);
    assert!(h.state.gamepads.as_ref().unwrap().preset_playing(1));

    h.state.stop_pad_preset_test();
    assert!(!h.state.pad_test_session);
    assert!(!h.state.gamepads.as_ref().unwrap().preset_playing(1));
    assert!(!h.state.tick_pad_preset_test());
}

fn terrain_brush_harness() -> Harness {
    let mut h = Harness::new();
    h.scene_mut()
        .create_terrain(
            VirtualPath::parse("Terrain.rveterrain").unwrap(),
            VirtualPath::parse("Terrain.layers/default.png").unwrap(),
            crate::terrain_edit::grey_albedo_png().unwrap(),
            [0.0; 3],
        )
        .unwrap();
    h.panel(Vec::new(), scene_view::show);
    h.panel(Vec::new(), scene_view::show);
    h
}
#[test]
fn terrain_tools_visibility_chunk_mode_and_escape() {
    let mut h = Harness::new();
    assert!(
        !h.labels(Vec::new(), scene_view::show)
            .iter()
            .any(|(t, _)| t == "Terrain Tools")
    );
    let mut h = terrain_brush_harness();
    let labels = h.labels(Vec::new(), scene_view::show);
    assert!(labels.iter().any(|(t, _)| t == "Terrain Tools"));
    let labels = h.labels(Vec::new(), scene_view::show);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Edit Chunks")
        .unwrap()
        .1
        .center();
    h.click(at, scene_view::show);
    assert!(h.state.terrain_chunk_editing);
    h.press(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(h.state.terrain_tools.tool, 0);
    assert!(!h.state.terrain_chunk_editing);
    let mut document = h.scene().document().clone();
    for object in &mut document.objects {
        if let Some(terrain) = &mut object.terrain {
            terrain.collides = false;
        }
    }
    h.state.play =
        Some(crate::play::PlaySession::start(&document, None, |_| Ok(String::new())).unwrap());
    h.state.terrain_tools.tool = 2;
    assert!(
        !h.labels(Vec::new(), scene_view::show)
            .iter()
            .any(|(t, _)| t == "Terrain Tools")
    );
    assert_eq!(h.state.terrain_tools.tool, 0);
    h.state.play = None;
    h.scene_mut().select(None);
    assert!(
        !h.labels(Vec::new(), scene_view::show)
            .iter()
            .any(|(t, _)| t == "Terrain Tools")
    );
}
#[test]
fn foliage_types_add_remove_use_history() {
    let fixture = ProjectFixture::new("");
    let mut h = terrain_brush_harness();
    h.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Foliage Types")
        .unwrap()
        .1
        .center();
    h.click(at, terrain_manifest_panel);
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Add Foliage Type")
        .unwrap()
        .1
        .center();
    h.click(at, terrain_manifest_panel);
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types
            .len(),
        1
    );
    assert!(h.scene_mut().undo());
    assert!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types
            .is_empty()
    );
    assert!(h.scene_mut().redo());
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Foliage 0")
        .unwrap()
        .1
        .center();
    h.click(at, terrain_manifest_panel);
    h.panel(
        vec![
            key_with(egui::Key::A, Modifiers::COMMAND),
            Event::Text("Grass".to_owned()),
        ],
        terrain_manifest_panel,
    );
    h.panel(vec![key(egui::Key::Enter)], terrain_manifest_panel);
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types[0]
            .name,
        "Grass"
    );
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types[0]
            .name,
        "Foliage 0"
    );
    assert!(h.scene_mut().redo());
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    // The foliage row's Remove button is the last Remove button in this panel.
    let at = labels
        .iter()
        .rev()
        .find(|(t, _)| t == "Remove")
        .unwrap()
        .1
        .center();
    h.click(at, terrain_manifest_panel);
    assert!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types
            .is_empty()
    );
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .desc()
            .foliage_types
            .len(),
        1
    );
}

#[test]
fn terrain_mouse_stroke_is_one_undo_record() {
    let mut h = terrain_brush_harness();
    h.state
        .camera
        .focus(WorldPoint::from_meters([128.0, 0.0, 128.0]), 30.0);
    h.state.terrain_tools.tool = 2;
    h.panel(Vec::new(), scene_view::show);
    let before = h
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap()
        .terrain()
        .chunk(engine_terrain::ChunkCoord::new(0, 0))
        .unwrap()
        .encode()
        .unwrap();
    let a = h.project(Vec3::new(128.0, 0.0, 128.0));
    let b = h.project(Vec3::new(138.0, 0.0, 128.0));
    h.drag(a, b, PointerButton::Primary, scene_view::show);
    let after = h
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap()
        .terrain()
        .chunk(engine_terrain::ChunkCoord::new(0, 0))
        .unwrap()
        .encode()
        .unwrap();
    assert_ne!(before, after);
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .chunk(engine_terrain::ChunkCoord::new(0, 0))
            .unwrap()
            .encode()
            .unwrap(),
        before
    );
    assert!(h.scene_mut().redo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path("Terrain.rveterrain")
            .unwrap()
            .terrain()
            .chunk(engine_terrain::ChunkCoord::new(0, 0))
            .unwrap()
            .encode()
            .unwrap(),
        after
    );
}

#[test]
fn scene_wind_inspector_add_drag_remove_undo_redo() {
    let mut h = Harness::new();
    h.scene_mut().select(None);
    let labels = h.labels(Vec::new(), inspector::show);
    let add = labels
        .iter()
        .find(|(t, _)| t == "Add Wind")
        .unwrap()
        .1
        .center();
    h.click(add, inspector::show);
    assert_eq!(h.scene().document().wind, Some(Default::default()));
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().document().wind, None);
    assert!(h.scene_mut().redo());
    let labels = h.labels(Vec::new(), inspector::show);
    let row = labels.iter().find(|(t, _)| t == "Strength").unwrap().1;
    let control = labels
        .iter()
        .find(|(_, r)| (r.center().y - row.center().y).abs() < 3.0 && r.left() > row.right())
        .unwrap()
        .1
        .center();
    h.drag(
        control,
        control + vec2(40.0, 0.0),
        PointerButton::Primary,
        inspector::show,
    );
    let edited = h.scene().document().wind.unwrap();
    assert!(edited.strength > 0.0);
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().document().wind.unwrap().strength, 0.0);
    assert!(h.scene_mut().redo());
    assert_eq!(h.scene().document().wind, Some(edited));
    let labels = h.labels(Vec::new(), inspector::show);
    let remove = labels
        .iter()
        .find(|(t, _)| t == "Remove Wind")
        .unwrap()
        .1
        .center();
    h.click(remove, inspector::show);
    assert_eq!(h.scene().document().wind, None);
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().document().wind, Some(edited));
    assert!(h.scene_mut().redo());
    assert_eq!(h.scene().document().wind, None);
}

#[test]
fn scene_navigation_inspector_adds_removes_and_rejects_invalid_settings() {
    let mut h = Harness::new();
    h.scene_mut().select(None);
    let button = |h: &mut Harness, name: &str| {
        h.labels(Vec::new(), inspector::show)
            .iter()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .1
            .center()
    };
    let add = button(&mut h, "Add Navigation");
    h.click(add, inspector::show);
    assert_eq!(h.scene().document().navigation, Some(Default::default()));
    button(&mut h, "Bake Navigation");

    let invalid = engine_scene::SceneNavigation {
        layer_mask: 0,
        ..Default::default()
    };
    let revision = h.scene().revision();
    assert!(h.scene_mut().set_navigation(Some(invalid), None).is_err());
    assert_eq!(h.scene().revision(), revision);

    let remove = button(&mut h, "Remove Navigation");
    h.click(remove, inspector::show);
    assert_eq!(h.scene().document().navigation, None);
    assert!(h.scene_mut().undo());
    assert_eq!(h.scene().document().navigation, Some(Default::default()));
}

#[test]
fn invalid_scene_wind_does_not_change_history() {
    let mut h = Harness::new();
    let revision = h.scene().revision();
    assert!(
        h.scene_mut()
            .set_wind(
                Some(engine_scene::SceneWind {
                    strength: 51.0,
                    ..Default::default()
                }),
                None
            )
            .is_err()
    );
    assert_eq!(h.scene().revision(), revision);
    assert_eq!(h.scene().document().wind, None);
    assert!(!h.scene().can_undo());
}

#[test]
fn foliage_manifest_edits_validate_rebuild_and_group_history() {
    let mut h = terrain_brush_harness();
    let path = "Terrain.rveterrain";
    let mut desc = h
        .scene()
        .terrains()
        .by_path(path)
        .unwrap()
        .terrain()
        .desc()
        .clone();
    desc.foliage_types
        .push(engine_terrain::TerrainFoliageType::new(0, "Grass"));
    h.scene_mut()
        .set_terrain_manifest_by_path(path, desc.clone(), None)
        .unwrap();
    let revision = h.scene().terrains().by_path(path).unwrap().revision();
    for density in [2.0, 3.0, 4.0] {
        desc.foliage_types[0].density = density;
        h.scene_mut()
            .set_terrain_manifest_by_path(path, desc.clone(), Some("foliage-drag"))
            .unwrap();
    }
    h.scene_mut().end_continuous_edit();
    assert!(h.scene().terrains().by_path(path).unwrap().revision() > revision);
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path(path)
            .unwrap()
            .terrain()
            .desc()
            .foliage_types[0]
            .density,
        1.0
    );
    assert!(h.scene_mut().redo());
    let revision = h.scene().terrains().by_path(path).unwrap().revision();
    desc.foliage_types[0].density = f32::NAN;
    assert!(
        h.scene_mut()
            .set_terrain_manifest_by_path(path, desc.clone(), None)
            .is_err()
    );
    assert_eq!(
        h.scene().terrains().by_path(path).unwrap().revision(),
        revision
    );
    let value = &mut desc.foliage_types[0];
    value.density = 1.0;
    value.texture = Some("grass.png".into());
    value.width = 2.0;
    asset_inspector::set_foliage_kind(value, Some(engine_terrain::TerrainFoliageKind::Mesh));
    assert!(value.texture.is_none());
    assert_eq!(value.width, 1.0);
    value.model = Some("tree.fbx".into());
    value.materials.push("bark.rvemat".into());
    h.scene_mut()
        .set_terrain_manifest_by_path(path, desc.clone(), None)
        .unwrap();
    desc.foliage_types[0].billboard_distance = 40.0;
    asset_inspector::set_foliage_kind(&mut desc.foliage_types[0], None);
    assert!(desc.foliage_types[0].model.is_none());
    assert_eq!(desc.foliage_types[0].billboard_distance, 0.0);
    assert!(desc.foliage_types[0].materials.is_empty());
    h.scene_mut()
        .set_terrain_manifest_by_path(path, desc, None)
        .unwrap();
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path(path)
            .unwrap()
            .terrain()
            .desc()
            .foliage_types[0]
            .kind,
        Some(engine_terrain::TerrainFoliageKind::Mesh)
    );
}

#[test]
fn foliage_inspector_density_drag_is_one_undo_step() {
    let fixture = ProjectFixture::new("");
    let mut h = terrain_brush_harness();
    h.state.project = Some(OpenProject::open(&fixture.0).unwrap());
    let path = "Terrain.rveterrain";
    let mut desc = h
        .scene()
        .terrains()
        .by_path(path)
        .unwrap()
        .terrain()
        .desc()
        .clone();
    desc.foliage_types
        .push(engine_terrain::TerrainFoliageType::new(0, "Grass"));
    h.scene_mut()
        .set_terrain_manifest_by_path(path, desc, None)
        .unwrap();
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Foliage Types")
        .unwrap()
        .1
        .center();
    h.click(at, terrain_manifest_panel);
    let labels = h.labels(Vec::new(), terrain_manifest_panel);
    let label = labels.iter().find(|(t, _)| t == "Density").unwrap().1;
    // Grid's second column starts after the longest label.
    let field = labels
        .iter()
        .find(|(t, r)| t.parse::<f32>() == Ok(1.0) && (r.center().y - label.center().y).abs() < 2.0)
        .unwrap()
        .1
        .center();
    let revision = h.scene().terrains().by_path(path).unwrap().revision();
    h.drag(
        field,
        field + vec2(40.0, 0.0),
        PointerButton::Primary,
        terrain_manifest_panel,
    );
    let terrain = h.scene().terrains().by_path(path).unwrap();
    assert!(terrain.terrain().desc().foliage_types[0].density > 1.0);
    assert!(terrain.revision() > revision);
    assert!(terrain.manifest_render_dirty());
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene()
            .terrains()
            .by_path(path)
            .unwrap()
            .terrain()
            .desc()
            .foliage_types[0]
            .density,
        1.0
    );
    assert!(h.scene_mut().undo());
    assert!(
        h.scene()
            .terrains()
            .by_path(path)
            .unwrap()
            .terrain()
            .desc()
            .foliage_types
            .is_empty()
    );
}

#[test]
fn terrain_generator_open_blocks_tools_and_escape_keeps_selection() {
    let mut h = terrain_brush_harness();
    let labels = h.labels(Vec::new(), scene_view::show);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Generate…")
        .unwrap()
        .1
        .center();
    let slot = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap()
        .slot();
    h.scene_mut().begin_terrain_stroke(slot).unwrap();
    h.state.terrain_tools.tool = 2;
    h.click(at, scene_view::show);
    assert!(!h.scene().terrain_stroke_active());
    assert!(h.state.terrain_generate.session_open());
    assert_eq!(h.state.terrain_tools.tool, 0);
    h.state.terrain_tools.tool = 1;
    h.state.terrain_chunk_editing = true;
    h.panel(Vec::new(), scene_view::show);
    assert!(!h.state.terrain_chunk_editing);
    assert_eq!(h.state.terrain_tools.tool, 0);
    h.press(egui::Key::Escape, Modifiers::NONE);
    assert!(!h.state.terrain_generate.session_open());
    assert_eq!(h.state.terrain_generate.window_slot(), Some(slot));
    h.state.terrain_tools.tool = 2;
    h.panel(Vec::new(), scene_view::show);
    assert_eq!(h.state.terrain_tools.tool, 2);
    assert!(h.scene().selection().is_some());
}
#[test]
fn terrain_generator_window_preview_cancel() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let slot = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap()
        .slot();
    assert!(
        !h.labels(Vec::new(), panel)
            .iter()
            .any(|(t, _)| t == "Terrain Generator")
    );
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    assert!(labels.iter().any(|(t, _)| t == "Terrain Generator"));
    assert!(labels.iter().any(|(t, _)| t == "Grid"));
    for label in ["Generate All", "Apply Layers", "Apply Foliage"] {
        assert!(labels.iter().any(|(text, _)| text == label));
    }
    let footer = labels
        .iter()
        .find(|(text, _)| text == "Generate All")
        .unwrap()
        .1;
    h.panel(
        vec![
            Event::PointerMoved(pos2(450.0, 400.0)),
            Event::MouseWheel {
                phase: egui::TouchPhase::Move,
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -2000.0),
                modifiers: Modifiers::NONE,
            },
        ],
        panel,
    );
    for _ in 0..10 {
        h.panel(Vec::new(), panel);
    }
    let labels = h.labels(Vec::new(), panel);
    assert_eq!(
        labels
            .iter()
            .find(|(text, _)| text == "Generate All")
            .unwrap()
            .1,
        footer
    );
    let at = labels
        .iter()
        .find(|(t, _)| t == "Cancel")
        .unwrap()
        .1
        .center();
    h.click(at, panel);
    assert!(!h.state.terrain_generate.session_open());
    assert_eq!(h.state.terrain_generate.window_slot(), Some(slot));
}

#[test]
fn terrain_generator_retry_preserves_document_and_allows_publication() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let entry = h.scene_mut().terrains_mut().iter_mut().next().unwrap();
    let slot = entry.slot();
    assert!(
        entry
            .sync_render::<(), _>(None, |_| Err("GPU upload failed"))
            .is_err()
    );
    let original = entry.terrain().clone();
    let revision = h.scene().revision();
    let dirty = h.scene().is_dirty();
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    assert!(labels.iter().any(|(text, _)| text == "GPU upload failed"));
    let at = labels
        .iter()
        .find(|(text, _)| text == "Retry")
        .unwrap()
        .1
        .center();
    h.click(at, panel);
    let entry = h.scene_mut().terrains_mut().iter_mut().next().unwrap();
    assert!(entry.render_error().is_none());
    entry
        .sync_render::<(), &str>(None, |_| {
            Ok(crate::terrain_edit::TerrainPublication::Published {
                resource: (),
                complete: true,
            })
        })
        .unwrap();
    assert!(!entry.manifest_render_dirty());
    assert_eq!(entry.terrain(), &original);
    assert_eq!(h.scene().revision(), revision);
    assert_eq!(h.scene().is_dirty(), dirty);
}

#[test]
fn terrain_modal_blocks_undo_redo_save_delete_and_scene_edits() {
    let mut h = terrain_brush_harness();
    let revision = h.scene().revision();
    let selection = h.scene().selection().map(str::to_owned);
    h.state.terrain_generate.confirmation = Some(crate::terrain_generate::Kind::Generate);
    for (key, modifiers) in [
        (egui::Key::Z, Modifiers::COMMAND),
        (egui::Key::Y, Modifiers::COMMAND),
        (egui::Key::S, Modifiers::COMMAND),
        (egui::Key::Delete, Modifiers::NONE),
        (egui::Key::D, Modifiers::COMMAND),
    ] {
        h.press(key, modifiers);
    }
    assert!(h.state.actions.is_empty());
    assert!(
        h.state
            .edit_scene(|scene| scene.create_object(&NewObject::Empty, None))
            .is_none()
    );
    assert_eq!(h.scene().revision(), revision);
    assert_eq!(h.scene().selection(), selection.as_deref());
}

#[test]
fn terrain_confirmation_starts_only_on_confirm() {
    fn settings_panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    fn confirm_panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::modal(ui.ctx(), state);
    }
    for confirm in [false, true] {
        let mut h = terrain_brush_harness();
        let _project = TemporaryAudioProject::with_events(&mut h, &[]);
        let slot = h
            .scene()
            .terrain_for_object(h.scene().selection().unwrap())
            .unwrap()
            .slot();
        h.state.terrain_generate.open(slot);
        h.panel(Vec::new(), settings_panel);
        let revision = h.scene().revision();
        let dirty = h.scene().is_dirty();
        h.state.terrain_generate.confirmation = Some(crate::terrain_generate::Kind::Generate);
        h.panel(Vec::new(), confirm_panel);
        let labels = h.labels(Vec::new(), confirm_panel);
        let generate = labels
            .iter()
            .find(|(text, _)| text == "Generate")
            .unwrap()
            .1;
        let cancel = labels.iter().find(|(text, _)| text == "Cancel").unwrap().1;
        assert_eq!(generate.center().y, cancel.center().y);
        assert!(generate.right() <= cancel.left());
        let label = if confirm { "Generate" } else { "Cancel" };
        let at = labels
            .iter()
            .find(|(text, _)| text == label)
            .unwrap()
            .1
            .center();
        h.click(at, confirm_panel);
        assert!(h.state.terrain_generate.confirmation.is_none());
        assert_eq!(h.state.terrain_generate.is_running(), confirm);
        assert_eq!(h.state.terrain_generate.modal_slot, confirm.then_some(slot));
        assert_eq!(h.scene().revision(), revision);
        assert_eq!(h.scene().is_dirty(), dirty);
        assert_eq!(h.state.terrain_generate.window_slot(), Some(slot));
        assert!(h.state.terrain_generate.window_settings.is_some());
        h.state.terrain_generate.close();
    }
}

#[test]
fn terrain_confirmation_escape_cancels_without_starting() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::modal(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let _project = TemporaryAudioProject::with_events(&mut h, &[]);
    let slot = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap()
        .slot();
    h.state.terrain_generate.open(slot);
    h.state.terrain_generate.confirmation = Some(crate::terrain_generate::Kind::Generate);
    h.panel(Vec::new(), panel);
    h.panel(vec![key(egui::Key::Escape)], panel);
    assert!(h.state.terrain_generate.confirmation.is_none());
    assert!(!h.state.terrain_generate.is_running());
    assert_eq!(h.state.terrain_generate.window_slot(), Some(slot));
}

#[test]
fn terrain_generator_open_is_clean_and_seed_drag_and_preset_undo_once() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let entry = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap();
    let slot = entry.slot();
    let before = entry.generator().clone();
    let dirty = h.scene().is_dirty();
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    assert_eq!(h.scene().is_dirty(), dirty);
    assert_eq!(
        h.scene().terrains().by_slot(slot).unwrap().generator(),
        &before
    );
    let seed = labels.iter().find(|(t, _)| t == "Seed").unwrap().1;
    let value = labels
        .iter()
        .find(|(t, r)| t == "0" && (r.center().y - seed.center().y).abs() < 3.0)
        .unwrap()
        .1
        .center();
    h.drag(
        value,
        value + vec2(35.0, 0.0),
        PointerButton::Primary,
        panel,
    );
    assert_ne!(
        h.scene()
            .terrains()
            .by_slot(slot)
            .unwrap()
            .generator()
            .settings()
            .unwrap()
            .seed,
        0
    );
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene().terrains().by_slot(slot).unwrap().generator(),
        &before
    );
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    let at = labels
        .iter()
        .find(|(t, _)| t == "Hills")
        .unwrap()
        .1
        .center();
    h.click(at, panel);
    assert!(
        matches!(h.scene().terrains().by_slot(slot).unwrap().generator().settings().unwrap().base,engine_terrain_gen::BaseSettings::Noise(n) if n.amplitude==60.0)
    );
    assert!(h.scene_mut().undo());
    assert_eq!(
        h.scene().terrains().by_slot(slot).unwrap().generator(),
        &before
    );
}

#[test]
fn terrain_generator_invalid_source_is_read_only() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let fixture = TemporaryAudioProject::with_events(
        &mut h,
        &[(
            "Terrain.rveterraingen",
            "[grid]\nsize=[64,64]\norigin=[2147483647,0]",
        )],
    );
    let root = h
        .state
        .project
        .as_ref()
        .unwrap()
        .assets_dir
        .root()
        .to_owned();
    h.scene_mut().reload_terrain_generators(
        &crate::asset_watch::AssetChanges {
            rescan: true,
            ..Default::default()
        },
        &root,
    );
    let entry = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap();
    let slot = entry.slot();
    let before = entry.generator().clone();
    assert!(matches!(
        before,
        crate::terrain_edit::GeneratorState::Invalid(_)
    ));
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let labels = h.labels(Vec::new(), panel);
    assert!(labels.iter().any(|(t, _)| t.contains("read-only")));
    assert!(!labels.iter().any(|(t, _)| t == "Randomize" || t == "Hills"));
    assert_eq!(
        h.scene().terrains().by_slot(slot).unwrap().generator(),
        &before
    );
    assert_eq!(
        std::fs::read_to_string(root.join("Terrain.rveterraingen")).unwrap(),
        "[grid]\nsize=[64,64]\norigin=[2147483647,0]"
    );
    drop(fixture);
}

/// Scrolls the panel until the label is visible and returns its center.
fn scroll_to(h: &mut Harness, label: &str, panel: Panel) -> Pos2 {
    for _ in 0..60 {
        let labels = h.labels(Vec::new(), panel);
        let footer = labels.iter().find(|(text, _)| text == "Preview");
        let bottom = footer.map_or(SCREEN.bottom(), |(_, rect)| rect.top() - 20.0);
        if let Some((_, rect)) = labels
            .iter()
            .find(|(text, rect)| text == label && rect.top() > 40.0 && rect.bottom() < bottom)
        {
            return rect.center();
        }
        h.panel(
            vec![
                Event::PointerMoved(pos2(450.0, 200.0)),
                Event::MouseWheel {
                    phase: egui::TouchPhase::Move,
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -60.0),
                    modifiers: Modifiers::NONE,
                },
            ],
            panel,
        );
        // Smooth scrolling ends before positions are used.
        for _ in 0..10 {
            h.panel(Vec::new(), panel);
        }
    }
    panic!("{label} is not shown");
}

#[test]
fn terrain_generator_edits_geo_settings_with_one_undo_each() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let settings = |h: &Harness| {
        let entry = h.scene().terrains().by_path("Terrain.rveterrain").unwrap();
        entry.generator().settings().unwrap()
    };
    let mut h = terrain_brush_harness();
    let before = engine_terrain_gen::GeneratorSettings::from_toml(
        "[geo]\npath='map.rvegeo'\n[[layers]]\nlayer=0",
    )
    .unwrap();
    h.scene_mut()
        .set_terrain_generator_by_path(
            "Terrain.rveterrain",
            crate::terrain_edit::GeneratorState::Loaded(before.clone()),
            None,
        )
        .unwrap();
    let slot = h
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap()
        .slot();
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let value = |h: &mut Harness, label: &str| {
        let row = scroll_to(h, label, panel);
        let labels = h.labels(Vec::new(), panel);
        let row = labels
            .iter()
            .filter(|(_, rect)| (rect.center().y - row.y).abs() < 4.0 && rect.left() > row.x)
            .min_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        row.unwrap().1.center()
    };

    let at = value(&mut h, "Height scale");
    h.drag(at, at + vec2(35.0, 0.0), PointerButton::Primary, panel);
    let changed = settings(&h).geo.unwrap();
    assert!(changed.height_scale.unwrap() > 1.0 && changed.scale == 1.0);
    let at = scroll_to(&mut h, "Follow Scale", panel);
    h.click(at, panel);
    assert_eq!(settings(&h), before);
    assert!(h.scene_mut().undo());
    assert_eq!(settings(&h).geo.unwrap(), changed);
    assert!(h.scene_mut().undo());
    assert_eq!(settings(&h), before);

    let at = value(&mut h, "Roadside reach (m)");
    h.drag(at, at - vec2(20.0, 0.0), PointerButton::Primary, panel);
    assert!(settings(&h).geo.unwrap().roads.reach < 48.0);
    assert!(h.scene_mut().undo());
    assert_eq!(settings(&h), before);

    let at = scroll_to(&mut h, "Except: nothing", panel);
    h.click(at, panel);
    for _ in 0..10 {
        h.panel(Vec::new(), panel);
    }
    for class in ["Water", "Forest"] {
        let at = scroll_to(&mut h, class, panel);
        h.click(at, panel);
    }
    use engine_terrain_gen::GeoClass;
    let rule = settings(&h).layers.remove(0);
    assert_eq!(rule.exclude_areas, [GeoClass::Forest, GeoClass::Water]);
    assert!(rule.areas.is_empty());
    let labels = h.labels(Vec::new(), panel);
    for label in ["Except: Forest, Water", "Inside: everywhere"] {
        assert!(labels.iter().any(|(text, _)| text == label), "{label}");
    }
    scroll_to(&mut h, "Area falloff (m)", panel);
    assert!(h.scene_mut().undo());
    assert!(h.scene_mut().undo());
    assert_eq!(settings(&h), before);
}

#[test]
fn terrain_import_window_asks_before_overwriting_and_reports_the_result() {
    use crate::terrain_geo_import::{Form, fixtures};
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_geo_import::show(ui.ctx(), state);
    }
    fn generator(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    fn click(h: &mut Harness, label: &str) {
        let labels = h.labels(Vec::new(), panel);
        let at = labels.iter().find(|(text, _)| text == label).unwrap().1;
        h.click(at.center(), panel);
    }
    let mut h = terrain_brush_harness();
    let project = TemporaryAudioProject::with_events(&mut h, &[("map.rvegeo", "old")]);
    let sources = ["a.tif", "map.osm"].map(|name| project.0.join(name));
    std::fs::write(&sources[0], fixtures::geotiff()).unwrap();
    std::fs::write(&sources[1], fixtures::OSM).unwrap();
    let slot = h
        .scene()
        .terrains()
        .by_path("Terrain.rveterrain")
        .unwrap()
        .slot();
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), generator);
    let at = scroll_to(&mut h, "Import…", generator);
    h.click(at, generator);
    let form: &mut Form = h.state.terrain_geo_import.form.as_mut().unwrap();
    form.heights.push(sources[0].clone());
    form.osm = Some(sources[1].clone());
    form.center = fixtures::CENTER;
    form.output = "map.rvegeo".into();
    // Opening the window again keeps its contents.
    h.click(at, generator);
    let form = h.state.terrain_geo_import.form.as_ref().unwrap();
    assert_eq!(form.heights.len(), 1);

    h.panel(Vec::new(), panel);
    click(&mut h, "Import");
    assert!(!h.state.terrain_geo_import.is_running());
    let file = h
        .state
        .project
        .as_ref()
        .unwrap()
        .assets_dir
        .root()
        .join("map.rvegeo");
    let labels = h.labels(Vec::new(), panel);
    assert!(
        labels
            .iter()
            .any(|(text, _)| text.contains("Undo does not restore"))
    );
    click(&mut h, "Keep File");
    assert_eq!(std::fs::read(&file).unwrap(), b"old");
    click(&mut h, "Import");
    click(&mut h, "Overwrite");
    assert!(h.state.terrain_geo_import.is_running());
    let labels = h.labels(Vec::new(), panel);
    assert!(labels.iter().any(|(text, _)| text == "Cancel"));
    let state = &mut h.state;
    state
        .terrain_geo_import
        .finish_for_tests(state.scene.as_mut(), false);
    let labels = h.labels(Vec::new(), panel);
    for label in [
        "Imported map.rvegeo",
        "Filled holes: 0.0%",
        "Skipped objects: 0",
        "Objects: Forest 1 · Road 1",
        "© OpenStreetMap contributors",
    ] {
        assert!(
            labels.iter().any(|(text, _)| text == label),
            "{label}: {labels:?}"
        );
    }
    assert!(h.scene_mut().undo());
    let entry = h.scene().terrains().by_slot(slot).unwrap();
    assert_eq!(
        entry.generator(),
        &crate::terrain_edit::GeneratorState::Missing
    );

    // Without its terrain an unused window closes.
    h.state.terrain_geo_import.form = Some(Form::new(h.scene(), slot).unwrap());
    h.state.scene = Some(EditorScene::new_untitled().unwrap());
    h.panel(Vec::new(), panel);
    assert!(h.state.terrain_geo_import.form.is_none());
}

#[test]
fn terrain_generator_reports_missing_id_at_rule() {
    fn panel(ui: &mut egui::Ui, state: &mut EditorState) {
        super::terrain_generator::show(ui.ctx(), state);
    }
    let mut h = terrain_brush_harness();
    let slot = h
        .scene()
        .terrain_for_object(h.scene().selection().unwrap())
        .unwrap()
        .slot();
    h.scene_mut()
        .set_terrain_generator_by_path(
            "Terrain.rveterrain",
            crate::terrain_edit::GeneratorState::Loaded(engine_terrain_gen::GeneratorSettings {
                layers: vec![engine_terrain_gen::LayerRule {
                    layer: 99,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            None,
        )
        .unwrap();
    h.state.terrain_generate.open(slot);
    h.panel(Vec::new(), panel);
    let mut found = false;
    for _ in 0..20 {
        let labels = h.labels(Vec::new(), panel);
        if labels.iter().any(|(text, _)| text == "Missing layer id 99") {
            found = true;
            break;
        }
        h.panel(
            vec![
                Event::PointerMoved(pos2(450.0, 400.0)),
                Event::MouseWheel {
                    phase: egui::TouchPhase::Move,
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -100.0),
                    modifiers: Modifiers::NONE,
                },
            ],
            panel,
        );
    }
    assert!(found);
}

#[test]
fn double_click_opens_assets_in_the_viewer_only_on_the_second_click() {
    for name in [
        "a.rveprefab",
        "a.FBX",
        "a.rvemat",
        "a.rvetree",
        "a.rveterrain",
    ] {
        let fixture = ProjectFixture::new("");
        fixture.write_asset(name, "");
        let mut h = Harness::new();
        open_asset_fixture(&mut h, &fixture);
        let at = position_of(&project_panel_frame(&mut h, Vec::new()), name);
        project_panel_frame(&mut h, vec![Event::PointerMoved(at)]);
        for count in 0..2 {
            for down in [true, false] {
                project_panel_frame(&mut h, vec![button(at, PointerButton::Primary, down)]);
            }
            if count == 0 {
                assert_eq!(h.state.inspected_asset.as_deref(), Some(name));
                assert!(h.state.actions.is_empty());
            }
        }
        assert_eq!(h.state.actions, [Action::OpenAsset(name.into())]);
    }
}

#[test]
fn asset_viewer_hierarchy_and_inspector_follow_child_selection() {
    let mut h = Harness::new();
    h.state.park_scene("robot.rveprefab".into());
    h.state.scene = Some(
        EditorScene::parse(
            VirtualPath::parse("robot.rveprefab").unwrap(),
            "[[objects]]\nid='robot'\n[[objects]]\nid='hand'\nname='Hand'\nparent='robot'\n",
            crate::scene_edit::no_prefabs(),
        )
        .unwrap(),
    );
    let labels = h.labels(vec![], asset_viewer::hierarchy);
    assert!(!labels.iter().any(|(name, _)| name == "Camera"));
    let at = labels
        .iter()
        .find(|(name, _)| name == "Hand")
        .unwrap()
        .1
        .center();
    h.click(at, asset_viewer::hierarchy);
    assert_eq!(h.scene().selection(), Some("hand"));
    assert!(
        h.labels(vec![], asset_viewer::inspector)
            .iter()
            .any(|(name, _)| name == "Hand")
    );
}

#[test]
fn asset_viewer_picks_mesh_parts_and_fits_all_children_of_an_empty_root() {
    let mut h = Harness::new();
    let fixture = ProjectFixture::new("");
    open_asset_fixture(&mut h, &fixture);
    h.state.park_scene("box.fbx".into());
    h.state.scene = Some(
        EditorScene::asset_preview(VirtualPath::parse("box.fbx").unwrap(), &fixture.0).unwrap(),
    );
    h.state.models.insert("box.fbx".into(), cube());
    h.panel(vec![], asset_viewer::show);
    asset_viewer::fit(&mut h.state);
    let at = h.state.scene_view.rect.unwrap().center();
    h.click(at, asset_viewer::show);
    assert_eq!(
        h.state.viewer.as_ref().unwrap().selection,
        crate::asset_viewer::Selection::Mesh(0)
    );
    assert!(
        h.labels(vec![], asset_viewer::inspector)
            .iter()
            .any(|(name, _)| name == "Triangles: 12")
    );
    let _ = h.state.restore_scene();
    h.state.park_scene("tower.rveprefab".into());
    h.state.scene = Some(
        EditorScene::parse(
            VirtualPath::parse("tower.rveprefab").unwrap(),
            include_str!("../../../examples/demo-game/Assets/prefabs/tower.rveprefab"),
            crate::scene_edit::no_prefabs(),
        )
        .unwrap(),
    );
    h.state
        .models
        .insert("models/shared-cube.fbx".into(), cube());
    h.panel(vec![], asset_viewer::show);
    asset_viewer::fit(&mut h.state);
    assert!((target(&h.state.camera).y - 1.05).abs() < 0.001);
}
