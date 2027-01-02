//! Панель Scene: изображение сцены, камера редактора, выделение и гизмо.

pub(crate) mod spline_tools;
pub(crate) mod terrain_tools;
mod transform_handles;
use transform_handles::{Projected, View as HandleView};

use super::game_view;
use crate::assets_fs::AssetKind;
use crate::state::{AssetDrag, EditorState, SceneMaterialDrag, ViewCommand};
use crate::viewport::camera::{Ray, ground_point, project_point, screen_ray};
use crate::viewport::colliders::{
    ColliderWire, WireSource, WireStyle, acoustic_probes_wire, acoustic_shape_wire,
    audio_zone_wire, joint_wire, source_wires, view_transform,
};
use crate::viewport::gizmo::{
    DragTarget, GizmoDrag, GizmoFrame, GizmoTool, gizmo_axes, rotate_axes,
};
use crate::viewport::picking::{nearest_hit, ray_model_part_cached};
use crate::viewport::placement::scene_position;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use engine_files::VirtualPath;
use engine_scene::camera::Camera;
use engine_scene::world::ObjectHandle;
use engine_scene::{ViewEye, ViewOrigin, World, WorldPoint, WorldPosition};
use engine_terrain::{CHUNK_CELLS, ChunkCoord};
use glam::DVec3;
use glam::{Mat4, Quat, Vec3};
use std::task::Poll;

pub(super) const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(230, 70, 70),
    Color32::from_rgb(90, 200, 90),
    Color32::from_rgb(80, 130, 240),
];
const ACTIVE_COLOR: Color32 = Color32::from_rgb(250, 220, 90);
/// Длина ручки — доля расстояния до камеры: гизмо сохраняет размер на экране.
const HANDLE_SCREEN_FRACTION: f32 = 0.18;
const MARKER_HIT_POINTS: f32 = 12.0;

/// Брошенная модель ложится на пол не дальше этого числа расстояний до цели камеры.
const MAX_DROP_DISTANCE_FACTOR: f32 = 10.0;

/// Точка на экране внутри прямоугольника панели.
fn to_screen(view_projection: Mat4, rect: Rect, point: Vec3) -> Option<Pos2> {
    let [u, v] = project_point(view_projection, point)?;
    Some(rect.min + Vec2::new(u * rect.width(), v * rect.height()))
}

// Clip before dividing by w so a frustum edge remains visible when one end is behind the eye.
fn wire_segment(vp: Mat4, rect: Rect, a: Vec3, b: Vec3) -> Option<[Pos2; 2]> {
    let mut a = vp * a.extend(1.0);
    let mut b = vp * b.extend(1.0);
    for plane in [
        glam::Vec4::W + glam::Vec4::X,
        glam::Vec4::W - glam::Vec4::X,
        glam::Vec4::W + glam::Vec4::Y,
        glam::Vec4::W - glam::Vec4::Y,
        glam::Vec4::Z,
    ] {
        let (da, db) = (plane.dot(a), plane.dot(b));
        if da < 0.0 && db < 0.0 {
            return None;
        }
        if da < 0.0 {
            a = a.lerp(b, da / (da - db));
        } else if db < 0.0 {
            b = b.lerp(a, db / (db - da));
        }
    }
    if a.w <= 0.0 || b.w <= 0.0 {
        return None;
    }
    Some(
        [a, b].map(|p| {
            rect.center() + Vec2::new(p.x * rect.width(), -p.y * rect.height()) * (0.5 / p.w)
        }),
    )
}

fn pointer_ray(view_projection: Mat4, rect: Rect, pointer: Pos2) -> Option<Ray> {
    let local = pointer - rect.min;
    screen_ray(
        view_projection,
        local.x / rect.width().max(1.0),
        local.y / rect.height().max(1.0),
    )
}

fn distance_to_segment(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let segment = b - a;
    let length_squared = segment.length_sq();
    if length_squared < 1e-3 {
        return point.distance(a);
    }
    let t = ((point - a).dot(segment) / length_squared).clamp(0.0, 1.0);
    point.distance(a + segment * t)
}

fn post_groups(paths: Vec<String>, folder: &str, query: &str) -> (Vec<String>, Vec<String>) {
    let query = query.trim().to_lowercase();
    paths
        .into_iter()
        .filter(|path| path.to_lowercase().contains(&query))
        .partition(|path| path.rsplit_once('/').map_or("", |(parent, _)| parent) == folder)
}

fn camera_settings(ui: &mut egui::Ui, state: &mut EditorState) {
    use crate::viewport::camera::{FOV, SPEED};
    let button = ui.button("Camera");
    let mut drop = button.dnd_release_payload::<AssetDrag>();
    let mut selected = state.scene_post_path.clone();
    egui::Popup::menu(&button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(290.0);
            ui.add(
                egui::Slider::new(&mut state.camera.speed, SPEED)
                    .logarithmic(true)
                    .text("Speed"),
            );
            ui.add(
                egui::Slider::new(&mut state.camera.fov_degrees, FOV)
                    .suffix("°")
                    .text("FOV"),
            );
            ui.separator();
            ui.label("Post Process");
            let area = ui.scope(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.scene_post_search)
                        .hint_text("Search post effects")
                        .desired_width(f32::INFINITY),
                );
                let (local, other) = post_groups(
                    state.assets_of_kind(AssetKind::PostProcess),
                    &state.current_folder,
                    &state.scene_post_search,
                );
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.selectable_value(&mut selected, None, "None");
                        for (name, paths) in [("Current folder", local), ("Other folders", other)] {
                            if !paths.is_empty() {
                                ui.strong(name);
                                for path in paths {
                                    if ui
                                        .selectable_label(selected.as_ref() == Some(&path), &path)
                                        .clicked()
                                    {
                                        selected = Some(path);
                                    }
                                }
                            }
                        }
                    });
            });
            drop = drop
                .take()
                .or_else(|| area.response.dnd_release_payload::<AssetDrag>());
        });
    if let Some(asset) = drop
        && AssetKind::of(&asset.0) == AssetKind::PostProcess
    {
        selected = Some(asset.0.clone());
        state.scene_post_search.clear();
    }
    if state.scene_post_path != selected {
        state.scene_post_path = selected;
        state.reload_scene_post();
    }
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let old_speed = state.camera.speed;
    state.scene_material_drag = None;
    state.placement_preview = None;
    ui.horizontal(|ui| {
        ui.label("View");
        if !state.wireframe_supported
            && state.scene_view.debug_view == engine_render::DebugView::Wireframe
        {
            state.scene_view.debug_view = engine_render::DebugView::Lit;
        }
        super::debug_view::picker(
            ui,
            "scene_debug_view",
            &mut state.scene_view.debug_view,
            state.wireframe_supported,
        );
        egui::ComboBox::from_id_salt("scene_overlays")
            .selected_text("Overlays")
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.checkbox(&mut state.scene_view.show_grid, "Grid");
                let mut components = !state.scene_view.hide_component_wires;
                ui.checkbox(&mut components, "Cameras and Lights");
                state.scene_view.hide_component_wires = !components;
                ui.checkbox(&mut state.scene_view.show_colliders, "Colliders");
                ui.checkbox(&mut state.scene_view.show_audio_zones, "Audio Zones");
                ui.checkbox(&mut state.scene_view.show_acoustics, "Acoustics");
                let mut splines = !state.scene_view.hide_splines;
                ui.checkbox(&mut splines, "Splines");
                state.scene_view.hide_splines = !splines;
            });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            camera_settings(ui, state)
        });
    });
    if let Some(scene) = &mut state.scene {
        for entry in scene.terrains_mut().iter_mut() {
            if let Some(error) = entry.render_error() {
                let warning = format!(
                    "Terrain {} is not displayed up to date: {error}",
                    entry.path()
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Retry").clicked() {
                        entry.retry_render();
                    }
                    ui.colored_label(ui.visuals().warn_fg_color, warning);
                });
            }
        }
    }
    let rect = ui.available_rect_before_wrap();
    let response = ui.allocate_rect(rect, Sense::click_and_drag());
    let pixels_per_point = ui.ctx().pixels_per_point();
    state.scene_view.visible = true;
    state.scene_view.rect = Some(rect);
    state.scene_view.hovered = response.contains_pointer();
    state.scene_view.size = [
        (rect.width() * pixels_per_point).round().max(0.0) as u32,
        (rect.height() * pixels_per_point).round().max(0.0) as u32,
    ];
    if rect.width() < 1.0 || rect.height() < 1.0 {
        state.scene_view.visible = false;
        return;
    }
    if let Some(texture) = state.viewport_texture {
        ui.painter().image(
            texture,
            rect,
            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    let [width, height] = state.scene_view.size;
    if state.editor_modal_open() {
        terrain_tools::hide(state);
        spline_tools::hide(state);
        return;
    }

    if !state.is_playing() {
        cancel_lost_asset_drag(ui.ctx(), state);
    }
    if state.is_playing() || !egui::DragAndDrop::has_payload_of_type::<AssetDrag>(ui.ctx()) {
        handle_camera(ui, state, &response, rect);
    }
    speed_overlay(ui, state, rect, old_speed);
    if state.is_playing() {
        terrain_tools::hide(state);
        spline_tools::hide(state);
        return;
    }
    // Оверлеи, лучи и гизмо считаются в координатах вида камеры, как и сам кадр Scene.
    let (origin, camera) = state.camera.view();
    let view_projection = camera.view_projection(width, height);
    let Some(markers) = collect_markers(state, origin, camera) else {
        terrain_tools::hide(state);
        spline_tools::hide(state);
        return;
    };
    let preview = state.asset_preview();
    let brush_taken =
        !preview && terrain_tools::show(ui, state, &response, &markers, view_projection, rect);
    let asset_owns_pointer =
        !preview && scene_asset_drag(ui, state, &response, &markers, view_projection);
    draw_markers(ui, &markers, view_projection, rect);
    let chunk_markers = collect_chunk_markers(state, &markers, view_projection, rect);
    draw_chunk_markers(ui, rect, &chunk_markers);
    let chunk_marker_taken = handle_chunk_marker_click(state, &response, &chunk_markers);
    draw_selection_bounds(ui, state, &markers, view_projection, rect);
    let mut wires = collider_wires(state, origin);
    for (place, segments) in &state.terrain_preview_segments {
        let Some(place) = place.in_view(origin).map(Vec3::from_array) else {
            continue;
        };
        wires.push(ColliderWire {
            style: WireStyle::Body,
            segments: segments
                .iter()
                .map(|line| line.map(|p| p + place))
                .collect(),
        });
    }
    draw_colliders(ui, &wires, view_projection, rect);
    draw_component_wires(ui, state, origin, view_projection, rect);
    spline_tools::draw(ui, state, view_projection, rect);
    let gizmo_taken = brush_taken
        || asset_owns_pointer
        || chunk_marker_taken
        || spline_tools::show(ui, state, &response, view_projection, rect)
        || (!preview && handle_gizmo(ui, state, &response, view_projection, rect));
    if !gizmo_taken
        && response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let modifiers = ui.input(|input| input.modifiers);
        let Some(pick) = ScenePick::new(state, rect, pointer, modifiers) else {
            return;
        };
        if state.viewport_texture.is_some()
            && !matches!(
                state.scene_view.debug_view,
                engine_render::DebugView::Overdraw | engine_render::DebugView::Wireframe
            )
        {
            // GPU доступен сразу после UI, до записи следующего кадра.
            state.pending_pick = Some(pick);
        } else {
            pick.apply(state, None);
        }
    }
}

pub(super) fn asset_drag_blocked(ctx: &egui::Context, state: &EditorState) -> bool {
    state.editor_modal_open()
        || state.is_playing()
        || state.console_open
        || state.scene_camera_flying
        || ctx.any_popup_open()
        || ctx.memory(|memory| memory.top_modal_layer().is_some())
        || state.unsaved_prompt.is_some()
        || state.project_dialog.is_some()
        || state.new_project_dialog.is_some()
        || state.recovery_prompt.is_some()
        || state.apply_prompt.is_some()
        || state.project_repair.is_some()
        || state.external_scene_prompt.is_some()
}

pub(super) fn cancel_lost_asset_drag(ctx: &egui::Context, state: &EditorState) {
    if egui::DragAndDrop::has_payload_of_type::<AssetDrag>(ctx)
        && (asset_drag_blocked(ctx, state)
            || ctx.input(|input| {
                !input.focused
                    || input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::PointerGone))
            }))
    {
        egui::DragAndDrop::clear_payload(ctx);
    }
}

fn scene_asset_drag(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    markers: &[Marker],
    view_projection: Mat4,
) -> bool {
    let Some(asset) = response.dnd_hover_payload::<AssetDrag>() else {
        return false;
    };
    let rect = response.rect;
    let (pressed, released, escape, pointer, focused, snap_key) = ui.input(|input| {
        (
            input.pointer.primary_down(),
            input.pointer.button_released(egui::PointerButton::Primary),
            input.key_pressed(egui::Key::Escape),
            input.pointer.interact_pos(),
            input.focused,
            input.modifiers.command || input.modifiers.ctrl,
        )
    });
    if asset_drag_blocked(ui.ctx(), state) || escape || !focused {
        // Do not allow the same drag to be committed under a just-opened dialog or after Escape.
        egui::DragAndDrop::clear_payload(ui.ctx());
        return true;
    }
    if !pressed && !released {
        return true;
    }
    let Some(pointer) = pointer.filter(|&point| rect.contains(point)) else {
        return true;
    };
    let Some(ray) = pointer_ray(view_projection, rect, pointer) else {
        return true;
    };
    let kind = AssetKind::of(&asset.0);
    if !matches!(
        kind,
        AssetKind::Material | AssetKind::Model | AssetKind::Prefab | AssetKind::Terrain
    ) {
        // Leave non-placeable resources alone and let egui retire the payload normally.
        return true;
    }
    let file_exists = state.project.as_ref().is_some_and(|project| {
        project
            .assets_dir
            .resolve(&asset.0)
            .is_ok_and(|file| file.is_file())
    });
    if !file_exists {
        return true;
    }
    let (origin, camera) = state.camera.view();
    let hit = match nearest_geometry(state, markers, ray, camera.far, |_, _, _| true) {
        Poll::Ready(Ok(hit)) => hit,
        Poll::Pending => {
            ui.ctx().request_repaint();
            return true;
        }
        Poll::Ready(Err(e)) => {
            if released {
                state.log.error(e);
            }
            return true;
        }
    };
    if released && response.dnd_release_payload::<AssetDrag>().is_none() {
        return true;
    }
    if kind == AssetKind::Material {
        let Some((hit, part)) = hit.and_then(|hit| Some((hit, hit.part?))) else {
            return true;
        };
        let Some(scene) = &state.scene else {
            return true;
        };
        let Some(object) = scene.object(&hit.marker.id) else {
            return true;
        };
        // A locked/incapable foreground object occludes other targets, it never lets a drop through.
        if scene.is_prefab_part(&object.id) || hit.marker.label.is_some() {
            return true;
        }
        let Ok(path) = VirtualPath::parse(&asset.0) else {
            return true;
        };
        if released {
            state.edit_scene(|scene| {
                scene.assign_mesh_material_part(&hit.marker.id, part, Some(path))
            });
        } else {
            state.scene_material_drag = Some(SceneMaterialDrag {
                path,
                object: hit.marker.id.clone(),
                part,
            });
        }
        return true;
    }
    let limit = state.camera.distance * MAX_DROP_DISTANCE_FACTOR;
    let hit = hit.filter(|hit| hit.distance <= limit);
    let position = placement_position(
        ray,
        origin,
        hit.map(|hit| hit.distance),
        limit,
        state.camera.target,
        (state.snap.enabled || snap_key).then_some(state.snap.move_step),
    );
    if released {
        state.create_from_asset(&asset.0, None, scene_position(position));
    } else if matches!(kind, AssetKind::Model | AssetKind::Prefab) {
        state.placement_preview = Some(crate::viewport::placement::PlacementPreview {
            path: asset.0.clone(),
            position,
        });
        let Some(position) = position.in_view(origin).map(Vec3::from_array) else {
            return true;
        };
        if let Some((_, bounds)) = state
            .placement_preview_bounds
            .as_ref()
            .filter(|(path, _)| path == &asset.0)
        {
            crate::viewport::placement::draw_bounds(
                ui.painter(),
                rect,
                view_projection,
                position,
                *bounds,
            );
        }
        if let Some(at) = to_screen(view_projection, rect, position) {
            let painter = ui.painter_at(rect);
            painter.circle_stroke(at, 7.0, Stroke::new(1.5, ACTIVE_COLOR));
            painter.text(
                at + Vec2::new(10.0, 8.0),
                egui::Align2::LEFT_TOP,
                format!("Placing {}", asset.0.rsplit('/').next().unwrap_or(&asset.0)),
                egui::FontId::proportional(12.0),
                ACTIVE_COLOR,
            );
        }
        ui.ctx().request_repaint();
    }
    true
}

/// Exactly the same world-space point is used for the transient draw and ordinary drop command.
/// The ray belongs to the view with the given origin; the grid of the snap starts at world zero.
fn placement_position(
    ray: Ray,
    origin: ViewOrigin,
    distance: Option<f32>,
    limit: f32,
    fallback: WorldPoint,
    snap: Option<f32>,
) -> WorldPoint {
    let position = distance
        .map(|t| ray.origin + ray.direction * t)
        .or_else(|| ground_point(ray, origin, limit))
        .map_or(fallback, |local| {
            WorldPoint::from_view(origin, local.to_array())
        });
    // The decimal step the user typed: rounding of its f32 grows with the distance from zero.
    let step = snap
        .filter(|step| step.is_finite() && *step > 0.0)
        .and_then(|step| step.to_string().parse::<f64>().ok());
    step.and_then(|step| {
        let snapped = position
            .to_meters()
            .map(|axis| (axis / step).round() * step);
        WorldPosition::from_meters(snapped)
    })
    .map_or(position, WorldPoint::Exact)
}

fn speed_overlay(ui: &egui::Ui, state: &mut EditorState, rect: Rect, old_speed: f32) {
    let now = ui.input(|i| i.time);
    if state.camera.speed != old_speed {
        state.speed_until = now + 2.0;
    }
    if now >= state.speed_until {
        return;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs_f64(state.speed_until - now));
    let painter = ui.painter_at(rect);
    let ratio = state.camera.speed / crate::viewport::camera::BASE_SPEED;
    let text = format!("{ratio:.2}");
    let text = format!("{}×", text.trim_end_matches('0').trim_end_matches('.'));
    let galley = painter.layout_no_wrap(text, egui::FontId::proportional(21.0), Color32::WHITE);
    let bounds = Rect::from_center_size(rect.center(), galley.size());
    painter.rect_filled(
        bounds.expand2(egui::vec2(18.0, 9.0)),
        9,
        Color32::from_black_alpha(175),
    );
    painter.galley(bounds.min, galley, Color32::WHITE);
}

fn handle_camera(ui: &egui::Ui, state: &mut EditorState, response: &egui::Response, rect: Rect) {
    let delta = response.drag_delta();
    let secondary = response.dragged_by(egui::PointerButton::Secondary);
    let middle = response.dragged_by(egui::PointerButton::Middle);
    let alt = ui.input(|input| input.modifiers.alt);
    let primary_alt = alt && response.dragged_by(egui::PointerButton::Primary);
    let (forward, right, up, dt) = ui.input(|input| {
        let axis = |positive, negative| {
            f32::from(u8::from(input.key_down(positive)))
                - f32::from(u8::from(input.key_down(negative)))
        };
        (
            axis(egui::Key::W, egui::Key::S),
            axis(egui::Key::D, egui::Key::A),
            axis(egui::Key::E, egui::Key::Q),
            input.stable_dt.min(0.1),
        )
    });
    let flying = state.scene_camera_flying || secondary;
    if flying {
        let lines = ui.input(|input| {
            input
                .raw
                .events
                .iter()
                .map(|event| match event {
                    egui::Event::MouseWheel { unit, delta, .. } => match unit {
                        egui::MouseWheelUnit::Point => delta.y / 50.0,
                        _ => delta.y,
                    },
                    _ => 0.0,
                })
                .sum::<f32>()
        });
        if lines != 0.0 {
            use crate::viewport::camera::SPEED;
            state.speed_scroll = true;
            state.camera.speed =
                (state.camera.speed * 1.2_f32.powf(-lines)).clamp(*SPEED.start(), *SPEED.end());
        }
        if secondary {
            state.camera.look(delta.x, delta.y);
        }
        if forward != 0.0 || right != 0.0 || up != 0.0 {
            let step = state.camera.speed * dt;
            state.camera.fly(forward * step, right * step, up * step);
            ui.ctx().request_repaint();
        }
    } else if primary_alt && ui.input(|input| input.modifiers.command) {
        state.camera.pan(delta.x, delta.y, rect.height());
    } else if primary_alt {
        state.camera.orbit(delta.x, delta.y);
    } else if middle {
        state.camera.pan(delta.x, delta.y, rect.height());
    }
    if !flying && response.contains_pointer() {
        let line_points = ui
            .ctx()
            .options(|options| options.input_options.line_scroll_speed);
        let gestures =
            ui.input(|input| crate::gestures::wheel_gestures(&input.raw.events, line_points));
        if let Some(trackpad) = gestures.trackpad {
            state.last_wheel_trackpad = trackpad;
            state.speed_scroll = false;
        }
        // Не превращаем хвост сглаженной прокрутки в зум после отпускания ПКМ.
        if state.speed_scroll && ui.input(|i| i.smooth_scroll_delta.y != 0.0) {
            return;
        }
        state.speed_scroll = false;
        let trackpad = match state.scroll_navigation {
            crate::gestures::ScrollNavigation::Auto => state.last_wheel_trackpad,
            crate::gestures::ScrollNavigation::Trackpad => true,
            crate::gestures::ScrollNavigation::Mouse => false,
        };
        if trackpad {
            state.camera.orbit(gestures.orbit.x, gestures.orbit.y);
            state
                .camera
                .pan(gestures.pan.x, gestures.pan.y, rect.height());
        } else {
            state
                .camera
                .zoom(ui.input(|input| input.smooth_scroll_delta.y));
        }
        state.camera.zoom_by(ui.input(|input| input.zoom_delta()));
        state.camera.turn(ui.input(|input| input.rotation_delta()));
        if state.smart_zoom {
            focus_selection(state);
        }
    }
}

/// Объект сцены с данными, нужными для выбора и маркеров.
struct Marker {
    mesh_lod: usize,
    handle: ObjectHandle,
    id: String,
    /// Матрица объекта в координатах вида, для которого собран список.
    world: Mat4,
    terrain_origin: DVec3,
    label: Option<&'static str>,
    model: Option<String>,
    terrain: Option<String>,
}

fn collect_markers(
    state: &mut EditorState,
    origin: ViewOrigin,
    camera: Camera,
) -> Option<Vec<Marker>> {
    let shown = state.shown_scene.take();
    let drawn = |id: &str| shown.as_ref().and_then(|shown| shown.lods.get(id)).copied();
    let eye = ViewEye {
        origin,
        position: camera.position,
    };
    let viewing = state.viewer.is_some();
    let world = state.world_mut();
    let markers = world.map(|world| {
        world.recalculate_world_matrices();
        world
            .objects()
            .iter()
            .filter(|object| !viewing || object.id != crate::state::EDITOR_CAMERA_ID)
            .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
            .filter_map(|object| {
                let matrix = world.view_matrix(object.handle, origin)?;
                let label = if object.camera.is_some() {
                    Some("CAM")
                } else if object.directional_light.is_some() {
                    Some("SUN")
                } else if object.point_light.is_some() || object.spot_light.is_some() {
                    Some("LGT")
                } else if object.renders_mesh_particles() {
                    // Сама модель такого объекта не рисуется, поэтому выбирается маркер.
                    Some("FX")
                } else {
                    None
                };
                Some(Marker {
                    mesh_lod: if object.lod_group.is_none() {
                        drawn(&object.id)
                            .and_then(|lod| lod.level.flatten())
                            .unwrap_or(0)
                    } else {
                        0
                    },
                    handle: object.handle,
                    id: object.id.clone(),
                    world: matrix,
                    terrain_origin: DVec3::from_array(
                        world.world_point(object.handle)?.relative_to(origin)?,
                    ),
                    label,
                    model: object.mesh_renderer.as_ref().and_then(|mesh| {
                        if object.renders_mesh_particles() {
                            return None;
                        }
                        let group = object.lod_group.as_ref();
                        let drawn = drawn(&object.id).unwrap_or_default();
                        let level = world.select_lod(
                            object.handle,
                            drawn.sphere,
                            eye,
                            camera.fov_narrow,
                            drawn.level,
                        )?;
                        crate::viewport::render::lod_model_path(mesh, group, level)
                            .map(str::to_owned)
                    }),
                    terrain: object
                        .terrain
                        .as_ref()
                        .map(|terrain| terrain.terrain.as_str().to_owned()),
                })
            })
            .collect()
    });
    state.shown_scene = shown;
    markers
}

fn draw_markers(ui: &egui::Ui, markers: &[Marker], view_projection: Mat4, rect: Rect) {
    let painter = ui.painter_at(rect);
    for marker in markers {
        let Some(label) = marker.label else {
            continue;
        };
        if let Some(position) = to_screen(view_projection, rect, marker.world.w_axis.truncate()) {
            painter.circle_filled(position, 13.0, Color32::from_black_alpha(150));
            painter.text(
                position,
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(9.0),
                Color32::WHITE,
            );
        }
    }
}

struct ChunkMarker {
    object_id: String,
    path: String,
    coord: ChunkCoord,
    position: Pos2,
    add: bool,
}

fn chunk_marker_coordinates(
    chunks: impl IntoIterator<Item = ChunkCoord>,
    allow_add: bool,
) -> Vec<(ChunkCoord, bool)> {
    let chunks = chunks
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    let mut markers = chunks
        .iter()
        .copied()
        .map(|coord| (coord, false))
        .collect::<Vec<_>>();
    if allow_add {
        let mut neighbors = std::collections::BTreeSet::new();
        for coord in &chunks {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let Some(x) = coord.x.checked_add(dx) else {
                    continue;
                };
                let Some(z) = coord.z.checked_add(dz) else {
                    continue;
                };
                let neighbor = ChunkCoord::new(x, z);
                if !chunks.contains(&neighbor) {
                    neighbors.insert(neighbor);
                }
            }
        }
        markers.extend(neighbors.into_iter().map(|coord| (coord, true)));
    }
    markers
}

fn collect_chunk_markers(
    state: &EditorState,
    markers: &[Marker],
    view_projection: Mat4,
    rect: Rect,
) -> Vec<ChunkMarker> {
    if state.terrain_generate.session_open() || !state.terrain_chunk_editing {
        return Vec::new();
    }
    let Some(scene) = &state.scene else {
        return Vec::new();
    };
    let Some(object_id) = scene.selection() else {
        return Vec::new();
    };
    let Some(entry) = scene.terrain_for_object(object_id) else {
        return Vec::new();
    };
    let Some(marker) = markers.iter().find(|marker| marker.id == object_id) else {
        return Vec::new();
    };
    let desc = entry.desc();
    let mut visible = Vec::new();
    if entry.pages().is_some() {
        let eye = state.camera.eye().as_dvec3() - marker.terrain_origin;
        let reach = desc.cell_size * CHUNK_CELLS as f64 * 3.;
        entry.data().query(
            [eye.x - reach, eye.z - reach],
            [eye.x + reach, eye.z + reach],
            32,
            |c| visible.push(c),
        );
    } else {
        visible.extend_from_slice(&desc.chunks);
    }
    if visible.is_empty() && !desc.chunks.is_empty() {
        return Vec::new();
    }
    let coordinates = chunk_marker_coordinates(visible.iter().copied(), true);
    let mut neighbor_heights = std::collections::BTreeMap::<ChunkCoord, (f64, usize)>::new();
    {
        for source in &visible {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let Some(x) = source.x.checked_add(dx) else {
                    continue;
                };
                let Some(z) = source.z.checked_add(dz) else {
                    continue;
                };
                let candidate = ChunkCoord::new(x, z);
                if entry.data().contains(candidate) {
                    continue;
                }
                let (local_x, local_z) = match (dx, dz) {
                    (1, 0) => (CHUNK_CELLS, CHUNK_CELLS / 2),
                    (-1, 0) => (0, CHUNK_CELLS / 2),
                    (0, 1) => (CHUNK_CELLS / 2, CHUNK_CELLS),
                    (0, -1) => (CHUNK_CELLS / 2, 0),
                    _ => continue,
                };
                let Some(height) = entry
                    .sample(*source, |chunk| chunk.height_q(local_x, local_z))
                    .ok()
                    .flatten()
                    .flatten()
                    .map(|height| height as f64 * desc.height_step)
                else {
                    continue;
                };
                let edge = neighbor_heights.entry(candidate).or_default();
                edge.0 += height;
                edge.1 += 1;
            }
        }
    }
    coordinates
        .into_iter()
        .filter_map(|(coord, add)| {
            let center_x = (f64::from(coord.x) * CHUNK_CELLS as f64 + CHUNK_CELLS as f64 * 0.5)
                * desc.cell_size;
            let center_z = (f64::from(coord.z) * CHUNK_CELLS as f64 + CHUNK_CELLS as f64 * 0.5)
                * desc.cell_size;
            let height = if add {
                if entry.data().contains(coord) {
                    return None;
                }
                if desc.chunks.is_empty() {
                    0.
                } else {
                    let (sum, count) = neighbor_heights.get(&coord)?;
                    sum / *count as f64
                }
            } else {
                let Poll::Ready(Ok(Some(height))) = entry.local_height(center_x, center_z) else {
                    return None;
                };
                height
            };
            let world = (marker.terrain_origin + DVec3::new(center_x, height, center_z)).as_vec3();
            Some(ChunkMarker {
                object_id: object_id.to_owned(),
                path: entry.path().to_owned(),
                coord,
                position: to_screen(view_projection, rect, world)?,
                add,
            })
        })
        .collect()
}

fn draw_chunk_markers(ui: &egui::Ui, rect: Rect, markers: &[ChunkMarker]) {
    let painter = ui.painter_at(rect);
    for marker in markers {
        let color = if marker.add {
            Color32::from_rgb(45, 150, 90)
        } else {
            Color32::from_rgb(175, 70, 55)
        };
        painter.circle_filled(marker.position, 10.0, Color32::from_black_alpha(190));
        painter.circle_stroke(marker.position, 10.0, Stroke::new(1.5, color));
        painter.text(
            marker.position,
            egui::Align2::CENTER_CENTER,
            if marker.add { "+" } else { "×" },
            egui::FontId::proportional(16.0),
            Color32::WHITE,
        );
    }
}

fn handle_chunk_marker_click(
    state: &mut EditorState,
    response: &egui::Response,
    markers: &[ChunkMarker],
) -> bool {
    if state.terrain_generate.session_open() || !response.clicked() {
        return false;
    }
    let Some(pointer) = response.interact_pointer_pos() else {
        return false;
    };
    let Some(marker) = markers
        .iter()
        .filter_map(|marker| {
            let distance = marker.position.distance(pointer);
            (distance <= MARKER_HIT_POINTS).then_some((marker, distance))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(marker, _)| marker)
    else {
        return false;
    };
    if marker.add {
        if state
            .edit_scene(|scene| scene.add_terrain_chunk(&marker.object_id, marker.coord))
            .is_some()
        {
            state.selected_terrain_chunk = Some((marker.path.clone(), marker.coord));
        }
    } else {
        state.edit_scene(|scene| scene.remove_terrain_chunk(&marker.object_id, marker.coord));
        if state.selected_terrain_chunk.as_ref() == Some(&(marker.path.clone(), marker.coord)) {
            state.selected_terrain_chunk = None;
        }
    }
    true
}

/// Пары вершин рёбер параллелепипеда из `box_corners`.
const BOX_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (1, 3),
    (3, 2),
    (2, 0),
    (4, 5),
    (5, 7),
    (7, 6),
    (6, 4),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

/// Мировые вершины границ модели; бит 0 индекса выбирает X, бит 1 — Y, бит 2 — Z.
pub(super) fn box_corners(matrix: Mat4, (min, max): ([f32; 3], [f32; 3])) -> [Vec3; 8] {
    std::array::from_fn(|index| {
        let pick = |axis: usize| {
            if index & (1 << axis) == 0 {
                min[axis]
            } else {
                max[axis]
            }
        };
        matrix.transform_point3(Vec3::new(pick(0), pick(1), pick(2)))
    })
}

/// Рёбра коллайдеров, соединений и аудиозон: при соответствующем флажке — все объекты, иначе выделенные.
/// Ошибку физической геометрии здесь не показываем: её видно в инспекторе.
fn collider_wires(state: &mut EditorState, origin: ViewOrigin) -> Vec<ColliderWire> {
    let show_all = state.scene_view.show_colliders;
    let show_all_zones = state.scene_view.show_audio_zones;
    let show_all_acoustics = state.scene_view.show_acoustics;
    let selected: Vec<String> = state
        .scene
        .as_ref()
        .map(|scene| scene.selected_ids().to_vec())
        .unwrap_or_default();
    let Some(world) = state.world_mut() else {
        return Vec::new();
    };
    let sources: Vec<WireSource> = world
        .objects()
        .iter()
        .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
        .filter(|object| object.collider.is_some() || object.character_controller.is_some())
        .filter(|object| show_all || selected.contains(&object.id))
        .filter_map(|object| {
            Some(WireSource {
                transform: view_transform(world, object.handle, origin)?,
                collider: object.collider.clone(),
                character: object.character_controller,
                model: object
                    .mesh_renderer
                    .as_ref()
                    .map(|mesh| mesh.model.as_str().to_owned()),
            })
        })
        .collect();
    let zone_sources = world
        .objects()
        .iter()
        .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
        .filter(|object| object.audio_zone.is_some())
        .filter(|object| show_all_zones || selected.contains(&object.id))
        .filter_map(|object| {
            Some((
                world.view_matrix(object.handle, origin)?,
                object.audio_zone.as_ref()?.shape,
            ))
        })
        .collect::<Vec<_>>();
    let acoustic_shapes = world
        .objects()
        .iter()
        .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
        .filter(|object| object.acoustic_shape.is_some())
        .filter(|object| show_all_acoustics || selected.contains(&object.id))
        .filter_map(|object| {
            Some((
                world.view_matrix(object.handle, origin)?,
                object.acoustic_shape.clone()?,
            ))
        })
        .collect::<Vec<_>>();
    let probe_volumes = world
        .objects()
        .iter()
        .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
        .filter(|object| object.acoustic_probes.is_some())
        .filter(|object| show_all_acoustics || selected.contains(&object.id))
        .filter_map(|object| {
            Some((
                world.view_matrix(object.handle, origin)?,
                object.acoustic_probes?,
            ))
        })
        .collect::<Vec<_>>();
    let joints = world
        .objects()
        .iter()
        .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
        .filter(|object| show_all || selected.contains(&object.id))
        .filter_map(|object| joint_wire(world, object.handle, origin))
        .collect::<Vec<_>>();
    let mut wires = Vec::new();
    for source in &sources {
        if let Ok(found) = source_wires(&mut state.collider_cache, &state.models, source) {
            wires.extend(found);
        }
    }
    wires.extend(
        zone_sources
            .iter()
            .map(|(transform, shape)| audio_zone_wire(*transform, *shape)),
    );
    wires.extend(
        acoustic_shapes
            .iter()
            .map(|(transform, shape)| acoustic_shape_wire(*transform, shape)),
    );
    wires.extend(
        probe_volumes
            .iter()
            .map(|(transform, probes)| acoustic_probes_wire(*transform, *probes)),
    );
    wires.extend(joints);
    wires
}

fn draw_component_wires(
    ui: &egui::Ui,
    state: &mut EditorState,
    origin: ViewOrigin,
    view_projection: Mat4,
    rect: Rect,
) {
    use crate::viewport::component_wires as wires;
    if state.scene_view.hide_component_wires {
        return;
    }
    let selected = state
        .scene
        .as_ref()
        .map(|scene| {
            scene
                .selected_ids()
                .iter()
                .cloned()
                .collect::<std::collections::HashSet<_>>()
        })
        .unwrap_or_default();
    let size = state.game_view.size;
    let aspect = if size[0] > 0 && size[1] > 0 {
        size[0] as f32 / size[1] as f32
    } else {
        rect.width() / rect.height().max(1.0)
    };
    let viewing = state.viewer.is_some();
    let image_sizes = std::mem::take(&mut state.projector_image_sizes);
    let Some(world) = state.world_mut() else {
        return;
    };
    let painter = ui.painter_at(rect);
    for object in world.objects().iter().filter(|object| {
        object.camera.is_some()
            || object.directional_light.is_some()
            || object.point_light.is_some()
            || object.spot_light.is_some()
            || object.decal.is_some()
            || object.reflection_probe.is_some()
            || object.volumetric_fog.is_some()
            || object.particle_emitter.is_some()
            || object.trail_renderer.is_some()
    }) {
        if viewing && object.id == crate::state::EDITOR_CAMERA_ID {
            continue;
        }
        if world.active_in_hierarchy(object.handle) != Some(true) {
            continue;
        }
        let Some(matrix) = world.view_matrix(object.handle, origin) else {
            continue;
        };
        let is_selected = selected.contains(&object.id);
        let draw = |segments: Vec<[Vec3; 2]>, color: Color32| {
            let stroke = Stroke::new(if is_selected { 1.4 } else { 1.0 }, color);
            for [a, b] in segments {
                if let Some(line) = wire_segment(view_projection, rect, a, b) {
                    painter.line_segment(line, stroke);
                }
            }
        };
        if object.camera.is_some() {
            let settings = world
                .camera_settings(object.handle)
                .copied()
                .unwrap_or_default();
            draw(
                wires::camera(matrix, settings.projection, aspect, is_selected),
                Color32::from_rgb(107, 221, 255),
            );
        }
        if let Some(decal) = &object.decal {
            draw(
                wires::decal(matrix, decal.size),
                Color32::from_rgb(255, 182, 82),
            );
        }
        if let Some(probe) = object.reflection_probe {
            use engine_scene::ReflectionProbeComponent::{Box, Sphere};
            draw(
                wires::probe(matrix, probe, false),
                Color32::from_rgb(75, 205, 255),
            );
            let (Box { blend_distance, .. } | Sphere { blend_distance, .. }) = probe;
            if blend_distance > 0.0 {
                draw(
                    wires::probe(matrix, probe, true),
                    Color32::from_rgb(90, 240, 160),
                );
            }
        }
        if let Some(fog) = object.volumetric_fog {
            draw(
                wires::fog(matrix, fog.size),
                Color32::from_rgb(176, 196, 222),
            );
        }
        if let Some(trail) = &object.trail_renderer
            && trail.source == engine_scene::TrailSource::Blade
        {
            draw(
                wires::blade(matrix, trail.blade_start, trail.blade_end),
                Color32::from_rgb(190, 235, 255),
            );
        }
        if let Some(emitter) = &object.particle_emitter
            && let engine_scene::ParticleShapeComponent::Segment { length, .. } = emitter.shape
        {
            draw(
                wires::particle_segment(matrix, length),
                Color32::from_rgb(255, 150, 90),
            );
        }
        let light_color = Color32::from_rgb(255, 221, 126);
        if object.directional_light.is_some() {
            draw(wires::directional(matrix, is_selected), light_color);
        }
        if let Some(light) = object.point_light {
            draw(wires::point(matrix, light.range, is_selected), light_color);
        }
        if let Some(light) = object.spot_light {
            // Без картинки и до её загрузки луч квадратный.
            let rect_aspect = object
                .projector
                .as_ref()
                .filter(|projector| projector.shape == engine_scene::ProjectorShape::Rect)
                .map(|projector| {
                    projector
                        .image
                        .as_ref()
                        .and_then(|image| image_sizes.get(image.as_str()))
                        .map_or(1.0, |&[width, height]| width as f32 / height as f32)
                });
            let mut angles = [light.inner_angle_deg, light.outer_angle_deg];
            if object.projector.is_some() {
                angles = angles.map(wires::projector_angle);
            }
            draw(
                wires::spot(
                    matrix,
                    light.range,
                    angles[0],
                    angles[1],
                    rect_aspect,
                    is_selected,
                ),
                light_color,
            );
        }
    }
    state.projector_image_sizes = image_sizes;
}

fn draw_colliders(ui: &egui::Ui, wires: &[ColliderWire], view_projection: Mat4, rect: Rect) {
    let painter = ui.painter_at(rect);
    for wire in wires {
        let color = match wire.style {
            WireStyle::Body => Color32::from_rgb(120, 230, 150),
            WireStyle::Trigger => Color32::from_rgb(110, 210, 255),
            WireStyle::Character => Color32::from_rgb(255, 170, 90),
            WireStyle::AudioZone => Color32::from_rgb(210, 125, 255),
            WireStyle::AcousticDetail => Color32::from_rgb(255, 190, 90),
            WireStyle::AcousticProxy => Color32::from_rgb(100, 210, 255),
            WireStyle::AcousticProbes => Color32::from_rgb(190, 225, 110),
            WireStyle::Joint => Color32::from_rgb(255, 120, 160),
        };
        let stroke = Stroke::new(1.0, color);
        for [a, b] in &wire.segments {
            if let (Some(a), Some(b)) = (
                to_screen(view_projection, rect, *a),
                to_screen(view_projection, rect, *b),
            ) {
                painter.line_segment([a, b], stroke);
            }
        }
    }
}

/// Рамки границ моделей выделенных объектов. Рёбра с вершиной за камерой пропускаются.
fn draw_selection_bounds(
    ui: &egui::Ui,
    state: &EditorState,
    markers: &[Marker],
    view_projection: Mat4,
    rect: Rect,
) {
    let Some(scene) = &state.scene else {
        return;
    };
    let painter = ui.painter_at(rect);
    let stroke = Stroke::new(1.5, ACTIVE_COLOR);
    for marker in markers
        .iter()
        .filter(|marker| scene.is_selected(&marker.id))
    {
        let Some(bounds) = marker
            .model
            .as_ref()
            .and_then(|model| state.models.get(model))
            .and_then(|model| model.bounds())
        else {
            continue;
        };
        let corners = box_corners(marker.world, bounds)
            .map(|corner| to_screen(view_projection, rect, corner));
        for (a, b) in BOX_EDGES {
            if let (Some(a), Some(b)) = (corners[a], corners[b]) {
                painter.line_segment([a, b], stroke);
            }
        }
    }
}

/// Щелчок по картинке Scene. Камера, точка отсчёта, уровни LOD и части с маской берутся у
/// последнего отправленного кадра: по нему щёлкнул пользователь и его глубину вернёт GPU.
pub(crate) struct ScenePick {
    version: Option<(crate::terrain_edit::TerrainRegistryId, u64)>,
    markers: Vec<Marker>,
    masks: std::collections::HashSet<(ObjectHandle, usize)>,
    view_projection: Mat4,
    far: f32,
    rect: Rect,
    pointer: Pos2,
    modifiers: egui::Modifiers,
}

// Расстояние от ближней плоскости по тому же лучу, что и у CPU BVH.
fn depth_distance(view_projection: Mat4, uv: [f32; 2], depth: f32, ray: Ray) -> f32 {
    let ndc = Vec3::new(2.0 * uv[0] - 1.0, 1.0 - 2.0 * uv[1], depth);
    let point = view_projection.inverse().project_point3(ndc);
    (point - ray.origin).dot(ray.direction)
}

/// Глубина показанного кадра Scene в точке `uv`.
pub(crate) type DepthSample<'a> = &'a mut dyn FnMut([f32; 2]) -> Result<Option<f32>, String>;

impl ScenePick {
    fn new(
        state: &mut EditorState,
        rect: Rect,
        pointer: Pos2,
        modifiers: egui::Modifiers,
    ) -> Option<Self> {
        // До первого кадра Scene показанной картинки нет: действует текущая камера.
        let (origin, camera, [width, height], masks) = match &state.shown_scene {
            Some(shown) => (shown.origin, shown.camera, shown.size, shown.masks.clone()),
            None => {
                let (origin, camera) = state.camera.view();
                (origin, camera, state.scene_view.size, Default::default())
            }
        };
        Some(Self {
            version: state
                .scene
                .as_ref()
                .map(|s| (s.terrains().registry_id, s.revision())),
            markers: collect_markers(state, origin, camera)?,
            masks,
            view_projection: camera.view_projection(width, height),
            far: camera.far,
            rect,
            pointer,
            modifiers,
        })
    }

    pub(crate) fn apply(self, state: &mut EditorState, mut gpu: Option<DepthSample<'_>>) {
        if self.version
            != state
                .scene
                .as_ref()
                .map(|s| (s.terrains().registry_id, s.revision()))
        {
            return;
        }
        let Self {
            version,
            markers,
            masks,
            view_projection,
            far,
            rect,
            pointer,
            modifiers,
        } = self;
        // Маркеры камеры и света не имеют геометрии и имеют приоритет: они рисуются поверх сцены.
        let marker = markers
            .iter()
            .filter(|marker| marker.label.is_some())
            .filter_map(|marker| {
                let position = to_screen(view_projection, rect, marker.world.w_axis.truncate())?;
                let distance = position.distance(pointer);
                (distance <= MARKER_HIT_POINTS).then_some((marker.id.clone(), distance))
            });
        let marker_selected = nearest_hit(marker);
        let ray = pointer_ray(view_projection, rect, pointer);
        let mut chunk_hit = None;
        let mut mesh_hit = None;
        let mut pending = false;
        let mut failed = false;
        let selected = marker_selected.or_else(|| {
            let ray = ray?;
            let local = (pointer - rect.min) / rect.size();
            let uv = [local.x, local.y];
            let mut sampled = None;
            let mut error = None;
            let hit = nearest_geometry(state, &markers, ray, far, |marker, part, distance| {
                let Some(sample) = gpu.as_mut() else {
                    return true;
                };
                if !masks.contains(&(marker.handle, part)) {
                    return true;
                }
                let depth = sampled.get_or_insert_with(|| match sample(uv) {
                    Ok(depth) => depth.map(|d| depth_distance(view_projection, uv, d, ray)),
                    Err(e) => {
                        error = Some(e);
                        None
                    }
                });
                // Допуск на округление D32 и разницу между курсором и центром пикселя.
                depth.is_none_or(|surface| distance + (distance * 0.001).max(0.002) >= surface)
            });
            if let Some(message) = error {
                state.log.error(message);
            }
            let hit = match hit {
                Poll::Pending => {
                    pending = true;
                    return None;
                }
                Poll::Ready(Err(e)) => {
                    state.log.error(e);
                    failed = true;
                    return None;
                }
                Poll::Ready(Ok(hit)) => hit?,
            };
            mesh_hit = hit.part;
            chunk_hit = hit.terrain.map(|(path, coord)| (path.to_owned(), coord));
            Some(hit.marker.id.clone())
        });
        if pending {
            state.pending_pick = Some(Self {
                version,
                markers,
                masks,
                view_projection,
                far,
                rect,
                pointer,
                modifiers,
            });
            return;
        }
        if failed {
            return;
        }
        if state.asset_preview()
            && let Some(viewer) = &mut state.viewer
        {
            use crate::asset_viewer::Selection;
            viewer.selection = chunk_hit
                .map(|(_, coord)| Selection::Chunk(coord))
                .or_else(|| mesh_hit.map(Selection::Mesh))
                .unwrap_or(Selection::Root);
            return;
        }
        if let Some(scene) = &mut state.scene {
            state.inspected_asset = None;
            apply_click_selection(scene, selected.as_deref(), modifiers);
        }
        state.selected_terrain_chunk = if state.terrain_chunk_editing {
            chunk_hit
        } else {
            None
        };
    }
}

#[derive(Clone, Copy)]
struct GeometryHit<'a> {
    marker: &'a Marker,
    distance: f32,
    part: Option<usize>,
    terrain: Option<(&'a str, ChunkCoord)>,
}

fn nearest_geometry<'a>(
    state: &mut EditorState,
    markers: &'a [Marker],
    ray: Ray,
    max_t: f32,
    mut visible: impl FnMut(&Marker, usize, f32) -> bool,
) -> Poll<Result<Option<GeometryHit<'a>>, String>> {
    let models = &state.models;
    let pick_cache = &mut state.pick_cache;
    let terrains = state.scene.as_ref().map(|scene| scene.terrains());
    let mut closest: Option<GeometryHit<'a>> = None;
    let mut consider = |hit: GeometryHit<'a>| {
        if hit.distance <= max_t && closest.is_none_or(|previous| hit.distance < previous.distance)
        {
            closest = Some(hit);
        }
    };
    for marker in markers {
        if let Some(key) = marker.model.as_deref()
            && let Some(model) = models.get(key)
            && let Some((distance, part)) = ray_model_part_cached(
                pick_cache,
                (key, marker.mesh_lod),
                model,
                ray,
                marker.world,
                |distance, part| visible(marker, part, distance),
            )
        {
            consider(GeometryHit {
                marker,
                distance,
                part: Some(part),
                terrain: None,
            });
        }
        if let (Some(path), Some(terrains)) = (marker.terrain.as_deref(), terrains)
            && let Some(entry) = terrains.by_path(path)
        {
            match entry.raycast(
                ray.origin.as_dvec3() - marker.terrain_origin,
                ray.direction.as_dvec3(),
                f64::from(max_t),
            ) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(None)) => {}
                Poll::Ready(Ok(Some(hit))) => consider(GeometryHit {
                    marker,
                    distance: hit.distance as f32,
                    part: None,
                    terrain: Some((path, hit.coord)),
                }),
            }
        }
    }
    Poll::Ready(Ok(closest))
}

/// Щелчок по объекту: Ctrl/Cmd переключает его в выделении, Shift добавляет,
/// без модификаторов выделение заменяется. Щелчок мимо объектов с модификатором ничего не снимает.
pub(super) fn apply_click_selection(
    scene: &mut crate::scene_edit::EditorScene,
    id: Option<&str>,
    modifiers: egui::Modifiers,
) {
    match id {
        Some(id) if modifiers.command => scene.toggle_selection(id),
        Some(id) if modifiers.shift => scene.add_to_selection(id),
        _ if modifiers.command || modifiers.shift => {}
        id => scene.select(id),
    }
}

/// Матрица объекта в координатах вида `origin` и мировая матрица его родителя: у родителя нужны
/// только оси.
fn view_matrices(world: &World, id: &str, origin: ViewOrigin) -> Option<(Mat4, Mat4)> {
    let object = world.object_by_id(id)?;
    let matrix = world.view_matrix(object.handle, origin)?;
    let parent = object
        .parent
        .and_then(|parent| world.world_matrix(parent))
        .unwrap_or(Mat4::IDENTITY);
    Some((matrix, parent))
}

/// Рисует гизмо выделения и обрабатывает перетаскивание ручек.
/// Оси берутся у активного объекта, центр группы — среднее положение выделенных поддеревьев.
/// Возвращает `true`, если указатель занят гизмо и щелчок не должен менять выделение.
fn handle_gizmo(
    ui: &egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    view_projection: Mat4,
    rect: Rect,
) -> bool {
    let Some((selection, starts)) = state.scene.as_ref().and_then(|scene| {
        let active = scene.selection()?.to_owned();
        let starts = scene
            .selection_roots()
            .into_iter()
            .filter_map(|id| Some((scene.object(&id)?.transform, id)))
            .collect::<Vec<_>>();
        Some((active, starts))
    }) else {
        // Выделение исчезло посреди перетаскивания: следующая правка — новая запись истории.
        if state.gizmo_drag.take().is_some()
            && let Some(scene) = &mut state.scene
        {
            scene.end_continuous_edit();
        }
        return false;
    };
    let tool = state.tool;
    let space = state.space;
    let view_origin = state.camera.origin();
    let Some(world) = state.world_mut() else {
        return false;
    };
    let Some((active_world, _)) = view_matrices(world, &selection, view_origin) else {
        return false;
    };
    let targets = starts
        .into_iter()
        .filter_map(|(start, id)| {
            let (matrix, parent_world) = view_matrices(world, &id, view_origin)?;
            let parent_rotation = world
                .object_by_id(&id)?
                .parent
                .and_then(|parent| world.world_rotation(parent))
                .unwrap_or(Quat::IDENTITY);
            Some(DragTarget {
                id,
                start,
                parent_world,
                parent_rotation,
                view_position: matrix.w_axis.truncate(),
            })
        })
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return false;
    }
    let axes = if tool == GizmoTool::Rotate {
        let orientation = world
            .object_by_id(&selection)
            .and_then(|object| world.world_rotation(object.handle))
            .unwrap_or(Quat::IDENTITY);
        rotate_axes(orientation, space)
    } else {
        gizmo_axes(active_world, tool, space).1
    };
    let origin = targets
        .iter()
        .map(|target| target.view_position)
        .sum::<Vec3>()
        / targets.len() as f32;
    let eye = state.camera.eye();
    let mut handle = origin.distance(eye) * HANDLE_SCREEN_FRACTION;
    if tool == GizmoTool::Rotate {
        let depth = (view_projection * origin.extend(1.0)).w;
        handle = handle.min(depth * 0.45);
    }
    let pointer = ui.input(|input| input.pointer.latest_pos());
    let view = HandleView {
        matrix: view_projection,
        rect,
    };
    let frame = GizmoFrame {
        origin,
        axes,
        length: handle,
    };
    let starting = response.drag_started_by(egui::PointerButton::Primary);
    let probe = if starting {
        ui.input(|i| i.pointer.press_origin())
    } else {
        pointer
    };
    let idle = Projected::new(state.tool, frame, [1.0; 3], view);
    let hovered = state.gizmo_drag.as_ref().map(|d| d.handle).or_else(|| {
        probe
            .filter(|p| rect.contains(*p) && (starting || !response.dragged()))
            .and_then(|p| idle.hit(p))
    });
    if state.gizmo_drag.is_none()
        && starting
        && !ui.input(|i| i.modifiers.alt)
        && let (Some(handle), Some(ray)) = (hovered, probe.and_then(|p| view.ray(p)))
    {
        state.gizmo_drag = GizmoDrag::begin(
            state.tool,
            handle,
            ray,
            view_origin,
            frame,
            state.camera.right() + state.camera.up(),
            targets,
        );
    }
    let painter = ui.painter_at(rect);
    if let Some(drag) = state.gizmo_drag.take() {
        let step = (state.snap.enabled || ui.input(|i| i.modifiers.command))
            .then(|| state.snap.step(drag.tool));
        let mut scales = [1.0; 3];
        let down = ui.input(|i| i.pointer.primary_down());
        if (down || ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)))
            && let Some(ray) = pointer.and_then(|p| view.ray(p))
            && let Some(ray) = drag.ray_from(ray, view_origin)
            && let Some(transforms) = drag.update(ray, step)
        {
            let key = format!("{selection}/gizmo");
            state.edit_scene(|scene| scene.set_transforms(&transforms, Some(&key)));
            scales = drag.display_scales(ray, step, &selection);
        }
        if down {
            let display = if drag.tool != GizmoTool::Scale {
                frame
            } else {
                drag.frame_in(view_origin).unwrap_or(frame)
            };
            Projected::new(drag.tool, display, scales, view).paint(&painter, Some(drag.handle));
            state.gizmo_drag = Some(drag);
        } else {
            if let Some(scene) = &mut state.scene {
                scene.end_continuous_edit();
            }
            idle.paint(&painter, None);
        }
        return true;
    }
    idle.paint(&painter, hovered);
    hovered.is_some()
}

/// Наводит камеру на выделенный объект; размер берётся из границ его модели.
pub fn focus_selection(state: &mut EditorState) {
    let Some(selection) = state
        .scene
        .as_ref()
        .and_then(|scene| scene.selection())
        .map(str::to_owned)
    else {
        return;
    };
    let Some(world) = state.world_mut() else {
        return;
    };
    let Some(object) = world.object_by_id(&selection).cloned() else {
        return;
    };
    let bounds = object
        .mesh_renderer
        .as_ref()
        .and_then(|mesh| state.models.get(mesh.model.as_str()))
        .and_then(|model| model.bounds());
    let Some(world) = state.world_mut() else {
        return;
    };
    let Some(point) = world.world_point(object.handle) else {
        return;
    };
    let (center, radius) = bounds
        .and_then(|bounds| object_sphere(world, object.handle, bounds))
        .unwrap_or((point, 1.0));
    state.camera.focus(center, radius);
}

/// Применяет команду numpad к камере Scene; отбор по режиму и вводу делает `ui::show`.
pub fn apply_view_command(state: &mut EditorState, command: ViewCommand) {
    match command {
        ViewCommand::Frame => focus_selection(state),
        ViewCommand::Look(view) => state.camera.set_view(view),
        ViewCommand::Rotate { yaw, pitch } => state.camera.rotate_by(yaw, pitch),
        ViewCommand::Opposite => state.camera.opposite(),
        ViewCommand::AlignToGame => align_to_game_camera(state),
    }
}

/// Ставит камеру Scene на место камеры Game; без камеры в мире ничего не делает.
fn align_to_game_camera(state: &mut EditorState) {
    let selected = state.game_camera.clone();
    let Some(world) = state.world_mut() else {
        return;
    };
    world.recalculate_world_matrices();
    let handle = game_view::camera_handle(world, selected.as_deref());
    let Some(camera) = world.world_camera_of(handle) else {
        return;
    };
    state.camera.align_to(camera.position, camera.forward);
}

/// Сфера вокруг границ модели объекта с точным мировым центром.
pub fn object_sphere(
    world: &World,
    object: ObjectHandle,
    (min, max): ([f32; 3], [f32; 3]),
) -> Option<(WorldPoint, f32)> {
    let matrix = world.world_matrix(object)?;
    let (min, max) = (Vec3::from_array(min), Vec3::from_array(max));
    let offset = matrix.transform_vector3((min + max) * 0.5);
    let corner = matrix.transform_vector3((max - min) * 0.5);
    let center = world
        .world_point(object)?
        .translated(offset.as_dvec3().to_array());
    Some((center, corner.length()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::camera::EditorCamera;

    #[test]
    fn wire_crossing_the_eye_keeps_its_visible_part() {
        let vp = EditorCamera::default().camera().projection(100, 100);
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.0));
        let [a, b] = wire_segment(vp, rect, Vec3::new(1.0, 0.0, 1.0), -Vec3::Z).unwrap();
        assert!((a.x - 100.0).abs() < 0.001);
        assert_eq!(b, rect.center());
        assert!(wire_segment(vp, rect, Vec3::Z, Vec3::Z * 2.0).is_none());
    }

    #[test]
    fn post_search_groups_only_direct_children_and_matches_case_insensitively() {
        let paths = [
            "A/Fog.postprocess",
            "A/Sub/fog.postprocess",
            "A/Clear.postprocess",
            "Fog.postprocess",
        ]
        .map(String::from);
        let (local, others) = post_groups(paths.to_vec(), "A", " FOG ");
        assert_eq!(local, ["A/Fog.postprocess"]);
        assert_eq!(others, ["A/Sub/fog.postprocess", "Fog.postprocess"]);
        assert_eq!(post_groups(paths.to_vec(), "", "").0, ["Fog.postprocess"]);
    }

    #[test]
    fn segment_distance_clamps_to_endpoints() {
        let a = egui::pos2(0.0, 0.0);
        let b = egui::pos2(10.0, 0.0);
        assert_eq!(distance_to_segment(egui::pos2(5.0, 3.0), a, b), 3.0);
        assert_eq!(distance_to_segment(egui::pos2(-4.0, 3.0), a, b), 5.0);
        assert_eq!(
            distance_to_segment(egui::pos2(1.0, 1.0), a, a),
            2.0_f32.sqrt()
        );
    }

    #[test]
    fn hovering_an_axis_tip_selects_that_axis() {
        let camera = EditorCamera {
            yaw: 0.6,
            pitch: 0.5,
            ..EditorCamera::default()
        };
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0));
        let view_projection = camera.camera().view_projection(800, 600);
        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        let frame = GizmoFrame {
            origin: Vec3::ZERO,
            axes,
            length: 1.0,
        };
        let geometry = Projected::new(
            GizmoTool::Move,
            frame,
            [1.0; 3],
            HandleView {
                matrix: view_projection,
                rect,
            },
        );
        for (index, axis) in axes.iter().enumerate() {
            let tip = to_screen(view_projection, rect, *axis).unwrap();
            assert_eq!(
                geometry.hit(tip),
                Some(crate::viewport::gizmo::GizmoHandle::Axis(index))
            );
        }
        assert_eq!(geometry.hit(rect.min), None);
    }

    #[test]
    fn box_corners_follow_the_world_matrix_and_edges_join_neighbours() {
        let matrix = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 1.0, 1.0),
            glam::Quat::IDENTITY,
            Vec3::new(10.0, 0.0, 0.0),
        );
        let corners = box_corners(matrix, ([-1.0, 0.0, -1.0], [1.0, 2.0, 1.0]));
        assert_eq!(corners[0], Vec3::new(8.0, 0.0, -1.0));
        assert_eq!(corners[7], Vec3::new(12.0, 2.0, 1.0));
        // Каждое ребро меняет ровно одну координату, и все 12 рёбер различны.
        for (a, b) in BOX_EDGES {
            assert_eq!((a ^ b).count_ones(), 1, "{a}-{b}");
        }
        let unique = BOX_EDGES
            .iter()
            .map(|&(a, b)| (a.min(b), a.max(b)))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), 12);
    }

    #[test]
    fn pointer_ray_through_a_projected_point_hits_it() {
        let camera = EditorCamera::default();
        let rect = Rect::from_min_size(egui::pos2(50.0, 30.0), egui::vec2(640.0, 480.0));
        let view_projection = camera.camera().view_projection(640, 480);
        let point = Vec3::new(1.0, 0.5, -1.0);
        let screen = to_screen(view_projection, rect, point).unwrap();
        let ray = pointer_ray(view_projection, rect, screen).unwrap();
        let along = (point - ray.origin).dot(ray.direction);
        let closest = ray.origin + ray.direction * along;
        assert!(closest.distance(point) < 1e-2);
        let uv = project_point(view_projection, point).unwrap();
        let depth = view_projection.project_point3(point).z;
        assert!((depth_distance(view_projection, uv, depth, ray) - along).abs() < 0.001);
    }

    #[test]
    fn placement_keeps_the_typed_grid_far_from_zero() {
        for x in [0.0, 10_000_000.0, -10_000_000.0] {
            let eye = WorldPosition::from_meters([x + 600.13, 1.0, 0.26]).unwrap();
            let origin = ViewOrigin::around(eye);
            let ray = Ray {
                origin: Vec3::from_array(WorldPoint::Exact(eye).in_view(origin).unwrap()),
                direction: Vec3::NEG_Y,
            };
            let place = |snap| {
                placement_position(ray, origin, None, 10.0, WorldPoint::default(), snap).to_meters()
            };
            let snapped = WorldPosition::from_meters([x + 600.1, 0.0, 0.3]).unwrap();
            assert_eq!(place(Some(0.1)), snapped.to_meters());
            let free = place(None);
            assert!((free[0] - (x + 600.13)).abs() < 1e-4 && (free[2] - 0.26).abs() < 1e-6);
        }
    }

    #[test]
    fn terrain_picking_returns_the_hit_chunk_in_local_grid_coordinates() {
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "Default",
            "default.png",
        )]);
        desc.chunks.push(ChunkCoord::new(-1, 0));
        let mut registry = crate::terrain_edit::EditorTerrains::default();
        registry
            .add_loaded(
                "a.rveterrain".into(),
                engine_terrain::Terrain::new(desc).unwrap(),
            )
            .unwrap();
        let entry = registry.by_slot(0).unwrap();
        for m in [10.0, -10_000_000., 10_000_000.] {
            let center = WorldPosition::from_meters([m + 0.03125, 0., 3.]).unwrap();
            let origin = ViewOrigin::around(center);
            let translation =
                DVec3::from_array(WorldPoint::Exact(center).relative_to(origin).unwrap());
            let ray = Ray {
                origin: (translation + DVec3::new(-0.125, 10., 1.5)).as_vec3(),
                direction: Vec3::NEG_Y,
            };
            let Poll::Ready(Ok(Some(hit))) = entry.raycast(
                ray.origin.as_dvec3() - translation,
                ray.direction.as_dvec3(),
                100.,
            ) else {
                panic!("missing terrain hit")
            };
            assert_eq!((hit.distance, hit.coord), (10., ChunkCoord::new(-1, 0)));
            assert!((hit.point.x + 0.125).abs() < 0.0001);
            assert_eq!(
                entry.local_height(hit.point.x, hit.point.z),
                Poll::Ready(Ok(Some(0.)))
            );
        }
    }

    #[test]
    fn chunk_markers_cover_existing_and_empty_cardinal_neighbors() {
        let chunks = [ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
        let markers = chunk_marker_coordinates(chunks, true);
        let existing = markers
            .iter()
            .filter_map(|(coord, add)| (!add).then_some(*coord))
            .collect::<std::collections::BTreeSet<_>>();
        let add = markers
            .iter()
            .filter_map(|(coord, add)| (*add).then_some(*coord))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(existing, chunks.into_iter().collect());
        assert_eq!(
            add,
            [
                ChunkCoord::new(-1, 0),
                ChunkCoord::new(0, -1),
                ChunkCoord::new(0, 1),
                ChunkCoord::new(1, -1),
                ChunkCoord::new(1, 1),
                ChunkCoord::new(2, 0),
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(chunk_marker_coordinates(chunks, false).len(), 2);
    }
}
