//! Сплайны в панели Scene: линии, точки выделенного объекта и режим Edit Points.
//!
//! В режиме Edit Points щелчки и стрелки Move относятся к точкам сплайна, а не к объектам.

use super::*;
use engine_scene::spline::{SplineSegment, segment_point};
use engine_scene::{SplineComponent, SplineKind, SplinePoint};

const LINE_COLOR: Color32 = Color32::from_rgb(255, 150, 70);
const HANDLE_COLOR: Color32 = Color32::from_rgb(150, 200, 255);
/// Наибольшее число отрезков одного изогнутого сегмента.
const MAX_STEPS: usize = 24;
/// Желаемая длина отрезка кривой на экране.
const STEP_POINTS: f32 = 8.0;
const LINE_HIT_POINTS: f32 = 8.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Part {
    Point,
    In,
    Out,
}

/// Режим Edit Points для сплайна объекта `object`.
pub(crate) struct SplineEdit {
    object: String,
    /// Число точек, для которого действует выбор: другое число сбрасывает его.
    count: usize,
    pub(crate) selected: Option<(usize, Part)>,
    /// Перетаскивание и точка сплайна на его начало.
    drag: Option<(GizmoDrag, SplinePoint)>,
}

fn selected_spline(state: &EditorState) -> Option<(&str, &SplineComponent)> {
    let object = state.scene.as_ref()?.selected_object()?;
    Some((&object.id, object.spline.as_ref()?))
}

/// Сверяет режим со сценой: он не переживает смену объекта и Play, а выбор — смену числа точек.
fn sync(state: &mut EditorState) {
    let Some(edit) = &state.spline_edit else {
        return;
    };
    let current = selected_spline(state)
        .filter(|(id, _)| *id == edit.object && !state.is_playing())
        .map(|(_, spline)| (spline.points.len(), spline.kind));
    let Some((count, kind)) = current else {
        hide(state);
        return;
    };
    if let Some(edit) = &mut state.spline_edit {
        let stale_handle = kind != SplineKind::Bezier
            && edit.selected.is_some_and(|(_, part)| part != Part::Point);
        if edit.count != count || stale_handle {
            edit.count = count;
            edit.selected = None;
            edit.drag = None;
        }
    }
}

pub(crate) fn active(state: &mut EditorState) -> bool {
    sync(state);
    state.spline_edit.is_some()
}

/// Включает режим для сплайна выделенного объекта или выходит из него.
pub(crate) fn toggle(state: &mut EditorState) {
    if active(state) {
        hide(state);
        return;
    }
    terrain_tools::hide(state);
    state.spline_edit =
        selected_spline(state)
            .filter(|_| !state.is_playing())
            .map(|(id, spline)| SplineEdit {
                object: id.to_owned(),
                count: spline.points.len(),
                selected: None,
                drag: None,
            });
}

pub(crate) fn hide(state: &mut EditorState) {
    cancel_drag(state);
    state.spline_edit = None;
}

/// Прерывает перетаскивание; уже сделанная часть остаётся отдельной записью истории.
pub(crate) fn cancel_drag(state: &mut EditorState) {
    if let Some(edit) = &mut state.spline_edit
        && edit.drag.take().is_some()
        && let Some(scene) = &mut state.scene
    {
        scene.end_continuous_edit();
    }
}

/// Удаляет выбранную точку; выбранная ручка не удаляется.
pub(crate) fn delete_selected(state: &mut EditorState) {
    cancel_drag(state);
    let Some((object, (index, Part::Point))) = state
        .spline_edit
        .as_ref()
        .and_then(|edit| Some((edit.object.clone(), edit.selected?)))
    else {
        return;
    };
    edit_spline(state, &object, None, |spline| {
        spline.points.remove(index);
    });
    sync(state);
}

fn edit_spline(
    state: &mut EditorState,
    id: &str,
    key: Option<&str>,
    change: impl FnOnce(&mut SplineComponent),
) -> bool {
    state
        .edit_scene(|scene| {
            scene.edit_object(id, key, |object| {
                if let Some(spline) = &mut object.spline {
                    change(spline);
                }
                Ok(())
            })
        })
        .is_some()
}

/// Локальное положение точки или конца её ручки.
fn part_position(point: &SplinePoint, part: Part) -> Vec3 {
    let position = Vec3::from_array(point.position);
    match part {
        Part::Point => position,
        Part::In => position + Vec3::from_array(point.in_tangent),
        Part::Out => position + Vec3::from_array(point.out_tangent),
    }
}

/// Точка после переноса части `part` в `position`. Связанная противоположная ручка
/// разворачивается следом и сохраняет длину; нулевая становится зеркальной.
fn move_part(start: SplinePoint, part: Part, position: Vec3, linked: bool) -> SplinePoint {
    let mut point = start;
    if part == Part::Point {
        point.position = position.to_array();
        return point;
    }
    let tangent = position - Vec3::from_array(start.position);
    let (moved, opposite) = match part {
        Part::In => (&mut point.in_tangent, &mut point.out_tangent),
        _ => (&mut point.out_tangent, &mut point.in_tangent),
    };
    *moved = tangent.to_array();
    if linked && let Some(direction) = tangent.try_normalize() {
        let length = Vec3::from_array(*opposite).length();
        let length = if length > 0.0 {
            length
        } else {
            tangent.length()
        };
        *opposite = (direction * -length).to_array();
    }
    point
}

/// Число отрезков сегмента по его размеру на экране.
fn segment_steps(
    kind: SplineKind,
    segment: &SplineSegment,
    view_projection: Mat4,
    rect: Rect,
) -> usize {
    if kind == SplineKind::Linear {
        return 1;
    }
    let screen = segment.map(|point| to_screen(view_projection, rect, point.as_vec3()));
    let [Some(a), Some(b), Some(c), Some(d)] = screen else {
        return MAX_STEPS;
    };
    let length = a.distance(b) + b.distance(c) + c.distance(d);
    ((length / STEP_POINTS).ceil() as usize).clamp(2, MAX_STEPS)
}

fn step_points(segment: &SplineSegment, steps: usize) -> impl Iterator<Item = Vec3> + '_ {
    (0..=steps).map(move |step| segment_point(segment, step as f64 / steps as f64).as_vec3())
}

/// Линии сплайнов сцены, а у выделенных объектов ещё точки и ручки Bézier.
pub(super) fn draw(ui: &egui::Ui, state: &mut EditorState, view_projection: Mat4, rect: Rect) {
    let show_all = !state.scene_view.hide_splines;
    let selected = state
        .scene
        .as_ref()
        .map(|scene| scene.selected_ids().to_vec())
        .unwrap_or_default();
    let origin = state.camera.origin();
    let Some(world) = state.world_mut() else {
        return;
    };
    let painter = ui.painter_at(rect);
    let line = |a: Vec3, b: Vec3, stroke: Stroke| {
        if let Some(line) = wire_segment(view_projection, rect, a, b) {
            painter.line_segment(line, stroke);
        }
    };
    for object in world.objects() {
        let Some(spline) = &object.spline else {
            continue;
        };
        let is_selected = selected.contains(&object.id);
        if !(show_all || is_selected) || world.active_in_hierarchy(object.handle) != Some(true) {
            continue;
        }
        let Some(matrix) = world.view_matrix(object.handle, origin) else {
            continue;
        };
        let stroke = Stroke::new(if is_selected { 2.0 } else { 1.2 }, LINE_COLOR);
        for index in 0..spline.segment_count() {
            let segment = spline.segment(index, matrix);
            let steps = segment_steps(spline.kind, &segment, view_projection, rect);
            let mut previous = None;
            for point in step_points(&segment, steps) {
                if let Some(previous) = previous.replace(point) {
                    line(previous, point, stroke);
                }
            }
        }
        if !is_selected {
            continue;
        }
        for point in &spline.points {
            let world_point = |part| matrix.transform_point3(part_position(point, part));
            for part in handles(spline.kind, point) {
                line(
                    world_point(Part::Point),
                    world_point(part),
                    Stroke::new(1.0, HANDLE_COLOR),
                );
                if let Some(at) = to_screen(view_projection, rect, world_point(part)) {
                    painter.circle_filled(at, 3.0, HANDLE_COLOR);
                }
            }
            if let Some(at) = to_screen(view_projection, rect, world_point(Part::Point)) {
                painter.circle(at, 4.0, LINE_COLOR, Stroke::new(1.0, Color32::BLACK));
            }
        }
    }
}

/// Видимые ручки точки: нулевая совпала бы с самой точкой.
fn handles(kind: SplineKind, point: &SplinePoint) -> impl Iterator<Item = Part> {
    [(Part::In, point.in_tangent), (Part::Out, point.out_tangent)]
        .into_iter()
        .filter(move |(_, tangent)| kind == SplineKind::Bezier && *tangent != [0.0; 3])
        .map(|(part, _)| part)
}

/// Ближайшая к курсору точка или ручка.
fn hit_part(
    spline: &SplineComponent,
    matrix: Mat4,
    view_projection: Mat4,
    rect: Rect,
    pointer: Pos2,
) -> Option<(usize, Part)> {
    spline
        .points
        .iter()
        .enumerate()
        .flat_map(|(index, point)| {
            std::iter::once(Part::Point)
                .chain(handles(spline.kind, point))
                .map(move |part| (index, part, part_position(point, part)))
        })
        .filter_map(|(index, part, position)| {
            let at = to_screen(view_projection, rect, matrix.transform_point3(position))?;
            let distance = at.distance(pointer);
            (distance <= MARKER_HIT_POINTS).then_some(((index, part), distance))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(hit, _)| hit)
}

/// Сегмент и параметр кривой под курсором.
fn hit_line(
    spline: &SplineComponent,
    matrix: Mat4,
    view_projection: Mat4,
    rect: Rect,
    pointer: Pos2,
) -> Option<(usize, f64)> {
    let mut best: Option<(f32, usize, f64)> = None;
    for index in 0..spline.segment_count() {
        let segment = spline.segment(index, matrix);
        let mut previous: Option<Pos2> = None;
        for (step, point) in step_points(&segment, MAX_STEPS).enumerate() {
            let current = to_screen(view_projection, rect, point);
            if let (Some(a), Some(b)) = (std::mem::replace(&mut previous, current), current) {
                let distance = distance_to_segment(pointer, a, b);
                if distance <= LINE_HIT_POINTS && best.is_none_or(|(least, ..)| distance < least) {
                    let along = (pointer - a).dot(b - a) / (b - a).length_sq().max(1e-3);
                    let u =
                        (step as f64 - 1.0 + f64::from(along.clamp(0.0, 1.0))) / MAX_STEPS as f64;
                    best = Some((distance, index, u));
                }
            }
        }
    }
    // Точка, вставленная точно в конец сегмента, совпала бы с соседней.
    best.map(|(_, index, u)| (index, u.clamp(0.01, 0.99)))
}

/// Ввод и гизмо режима Edit Points. Возвращает `true`, пока режим включён: щелчки и
/// перетаскивания в Scene не должны менять выделение и двигать объект.
pub(super) fn show(
    ui: &egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    view_projection: Mat4,
    rect: Rect,
) -> bool {
    if ui.ctx().memory(|memory| memory.top_modal_layer().is_some()) {
        hide(state);
    }
    sync(state);
    let Some(id) = state.spline_edit.as_ref().map(|edit| edit.object.clone()) else {
        return false;
    };
    let view_origin = state.camera.origin();
    let Some((matrix, _)) = state
        .world_mut()
        .and_then(|world| view_matrices(world, &id, view_origin))
    else {
        return true;
    };
    let view = HandleView {
        matrix: view_projection,
        rect,
    };
    let (pointer, modifiers, down, released) = ui.input(|input| {
        (
            input.pointer.latest_pos(),
            input.modifiers,
            input.pointer.primary_down(),
            input.pointer.button_released(egui::PointerButton::Primary),
        )
    });
    let mut dragged = None;
    let mut missed = None;
    if let Some(edit) = &mut state.spline_edit
        && let Some((index, part)) = edit.selected
        && let Some((drag, start)) = edit.drag.take()
    {
        let step = (state.snap.enabled || modifiers.command).then_some(state.snap.move_step);
        if (down || released)
            && let Some(ray) = pointer.and_then(|pointer| view.ray(pointer))
            && let Some(ray) = drag.ray_from(ray, view_origin)
            // У объекта с нулевым масштабом мировое смещение не переводится в локальное.
            && let Some(poses) = drag.update(ray, step)
        {
            let position = Vec3::from_array(poses[0].1.position.to_array());
            let point = move_part(start, part, position, !modifiers.shift);
            let key = format!("{id}/spline-point");
            edit_spline(state, &id, Some(&key), |spline| {
                spline.points[index] = point
            });
        }
        if down {
            dragged = Some(drag.handle);
            if let Some(edit) = &mut state.spline_edit {
                edit.drag = Some((drag, start));
            }
        } else if let Some(scene) = &mut state.scene {
            scene.end_continuous_edit();
        }
    }
    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
        && let Some((_, spline)) = selected_spline(state)
    {
        if !modifiers.shift {
            let hit = hit_part(spline, matrix, view_projection, rect, pointer);
            if hit.is_none() {
                missed = Some(pointer);
            } else if let Some(edit) = &mut state.spline_edit {
                edit.selected = hit;
            }
        } else if let Some((segment, u)) = hit_line(spline, matrix, view_projection, rect, pointer)
            && edit_spline(state, &id, None, |spline| {
                spline.split_segment(segment, u);
            })
        {
            sync(state);
            if let Some(edit) = &mut state.spline_edit {
                edit.selected = Some((segment + 1, Part::Point));
            }
        }
    }
    let Some((index, part)) = state.spline_edit.as_ref().and_then(|edit| edit.selected) else {
        return true;
    };
    let Some(point) = selected_spline(state).map(|(_, spline)| spline.points[index]) else {
        return true;
    };
    let local = part_position(&point, part);
    let origin = matrix.transform_point3(local);
    let frame = GizmoFrame {
        origin,
        axes: gizmo_axes(matrix, GizmoTool::Move, state.space).1,
        length: origin.distance(state.camera.eye()) * HANDLE_SCREEN_FRACTION,
    };
    let gizmo = Projected::new(GizmoTool::Move, frame, [1.0; 3], view);
    // Щелчок по стрелке без движения выбор не снимает.
    if missed.is_some_and(|at| gizmo.hit(at).is_none()) {
        if let Some(edit) = &mut state.spline_edit {
            edit.selected = None;
        }
        return true;
    }
    let painter = ui.painter_at(rect);
    if let Some(at) = to_screen(view_projection, rect, origin) {
        painter.circle(at, 6.0, ACTIVE_COLOR, Stroke::new(1.0, Color32::BLACK));
    }
    let starting = response.drag_started_by(egui::PointerButton::Primary);
    let probe = if starting {
        ui.input(|input| input.pointer.press_origin())
    } else {
        pointer
    };
    let hovered = dragged.or_else(|| {
        probe
            .filter(|at| rect.contains(*at) && (starting || !response.dragged()))
            .and_then(|at| gizmo.hit(at))
    });
    if starting
        && !modifiers.alt
        && let (Some(handle), Some(ray)) = (hovered, probe.and_then(|at| view.ray(at)))
        && let Some(edit) = &mut state.spline_edit
    {
        let target = DragTarget {
            id,
            start: engine_scene::SceneTransform {
                position: local.into(),
                ..Default::default()
            },
            parent_world: matrix,
            parent_rotation: Quat::IDENTITY,
            view_position: origin,
        };
        edit.drag = GizmoDrag::begin(
            GizmoTool::Move,
            handle,
            ray,
            view_origin,
            frame,
            Vec3::ZERO,
            vec![target],
        )
        .map(|drag| (drag, point));
    }
    gizmo.paint(&painter, hovered);
    true
}
