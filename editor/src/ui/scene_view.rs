//! Панель Scene: изображение сцены, камера редактора, выделение и гизмо.

use super::game_view;
use crate::play_cursor::MotionSource;
use crate::state::{AssetDrag, EditorState, ViewCommand};
use crate::viewport::camera::{Ray, ground_point, project_point, screen_ray};
use crate::viewport::colliders::{
    ColliderWire, WireSource, WireStyle, acoustic_probes_wire, acoustic_shape_wire,
    audio_zone_wire, source_wires,
};
use crate::viewport::gizmo::{DragTarget, GizmoDrag, GizmoTool, gizmo_axes};
use crate::viewport::picking::{nearest_hit, ray_model_cached};
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};
use engine_physics::object_world_transform;
use engine_terrain::{CHUNK_CELLS, ChunkCoord, Terrain, global_cell_location};
use glam::{Mat4, Vec3};

pub(super) const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(230, 70, 70),
    Color32::from_rgb(90, 200, 90),
    Color32::from_rgb(80, 130, 240),
];
const ACTIVE_COLOR: Color32 = Color32::from_rgb(250, 220, 90);
/// Длина ручки — доля расстояния до камеры: гизмо сохраняет размер на экране.
const HANDLE_SCREEN_FRACTION: f32 = 0.18;
const HANDLE_HIT_POINTS: f32 = 8.0;
const MARKER_HIT_POINTS: f32 = 12.0;
const RING_SEGMENTS: usize = 64;
const FLY_UNITS_PER_SECOND: f32 = 6.0;
/// Брошенная модель ложится на пол не дальше этого числа расстояний до цели камеры.
const MAX_DROP_DISTANCE_FACTOR: f32 = 10.0;

/// Точка на экране внутри прямоугольника панели.
fn to_screen(view_projection: Mat4, rect: Rect, point: Vec3) -> Option<Pos2> {
    let [u, v] = project_point(view_projection, point)?;
    Some(rect.min + Vec2::new(u * rect.width(), v * rect.height()))
}

fn pointer_ray(view_projection: Mat4, rect: Rect, pointer: Pos2) -> Option<Ray> {
    let local = pointer - rect.min;
    screen_ray(
        view_projection,
        local.x / rect.width().max(1.0),
        local.y / rect.height().max(1.0),
    )
}

fn raycast_terrain(
    ray: Ray,
    world: Mat4,
    terrain: &Terrain,
    max_t: f64,
) -> Option<(f32, ChunkCoord)> {
    let local_origin = (ray.origin - world.w_axis.truncate()).as_dvec3();
    let (distance, point) = terrain.raycast(local_origin, ray.direction.as_dvec3(), max_t)?;
    let cell_x = (point.x / terrain.desc().cell_size).floor() as i64;
    let cell_z = (point.z / terrain.desc().cell_size).floor() as i64;
    let (chunk_x, _) = global_cell_location(cell_x)?;
    let (chunk_z, _) = global_cell_location(cell_z)?;
    Some((distance as f32, ChunkCoord::new(chunk_x, chunk_z)))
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

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    ui.horizontal(|ui| {
        ui.label("View");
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
                ui.checkbox(&mut state.scene_view.show_colliders, "Colliders");
                ui.checkbox(&mut state.scene_view.show_audio_zones, "Audio Zones");
                ui.checkbox(&mut state.scene_view.show_acoustics, "Acoustics");
                ui.checkbox(&mut state.terrain_chunk_editing, "Edit Chunks");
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

    if state.is_playing() {
        feed_play_pointer(ui, state, rect, pixels_per_point);
        return;
    }

    handle_camera(ui, state, &response, rect);
    let view_projection = state.camera.camera().view_projection(width, height);
    if let Some(asset) = response.dnd_release_payload::<AssetDrag>() {
        let drop_point = ui
            .input(|input| input.pointer.latest_pos())
            .and_then(|pointer| pointer_ray(view_projection, rect, pointer))
            .and_then(|ray| ground_point(ray, state.camera.distance * MAX_DROP_DISTANCE_FACTOR))
            .unwrap_or(state.camera.target);
        state.create_from_asset(&asset.0, None, drop_point.to_array());
    }

    let Some(markers) = collect_markers(state) else {
        return;
    };
    draw_markers(ui, &markers, view_projection, rect);
    let chunk_markers = collect_chunk_markers(state, &markers, view_projection, rect);
    draw_chunk_markers(ui, rect, &chunk_markers);
    let chunk_marker_taken = handle_chunk_marker_click(state, &response, &chunk_markers);
    draw_selection_bounds(ui, state, &markers, view_projection, rect);
    let wires = collider_wires(state);
    draw_colliders(ui, &wires, view_projection, rect);
    let gizmo_taken =
        chunk_marker_taken || handle_gizmo(ui, state, &response, view_projection, rect);
    if !gizmo_taken
        && response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let modifiers = ui.input(|input| input.modifiers);
        pick(state, &markers, view_projection, rect, pointer, modifiers);
    }
}

/// Передаёт положение курсора и прокрутку над сценой в ввод скриптов.
pub(super) fn feed_play_pointer(
    ui: &egui::Ui,
    state: &mut EditorState,
    rect: Rect,
    pixels_per_point: f32,
) {
    if state.console_open {
        return;
    }
    let (pointer, delta, scroll) = ui.input(|input| {
        (
            input.pointer.latest_pos(),
            input.pointer.delta(),
            input.smooth_scroll_delta,
        )
    });
    // Дельту egui добавляем только если источник не raw: иначе счёт двойной.
    let egui_motion =
        state.play_cursor.motion_source(state.pointer_over_view()) == MotionSource::Egui;
    let Some(play) = &mut state.play else {
        return;
    };
    let input = play.input_mut();
    if let Some(pointer) = pointer
        && rect.contains(pointer)
    {
        let local = (pointer - rect.min) * pixels_per_point;
        input.set_cursor(local.x, local.y);
        if egui_motion {
            input.add_mouse_delta(delta.x * pixels_per_point, delta.y * pixels_per_point);
        }
        input.add_wheel(scroll.x, scroll.y);
    }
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
    let flying = secondary && (forward != 0.0 || right != 0.0 || up != 0.0);
    if flying {
        state.camera.look(delta.x, delta.y);
        let step = FLY_UNITS_PER_SECOND * dt;
        state.camera.fly(forward * step, right * step, up * step);
        ui.ctx().request_repaint();
    } else if primary_alt && ui.input(|input| input.modifiers.command) {
        state.camera.pan(delta.x, delta.y, rect.height());
    } else if secondary || primary_alt {
        state.camera.orbit(delta.x, delta.y);
    } else if middle {
        state.camera.pan(delta.x, delta.y, rect.height());
    }
    if response.contains_pointer() {
        let line_points = ui
            .ctx()
            .options(|options| options.input_options.line_scroll_speed);
        let gestures =
            ui.input(|input| crate::gestures::wheel_gestures(&input.raw.events, line_points));
        if let Some(trackpad) = gestures.trackpad {
            state.last_wheel_trackpad = trackpad;
        }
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
    id: String,
    world: Mat4,
    label: Option<&'static str>,
    model: Option<String>,
    terrain: Option<String>,
}

fn collect_markers(state: &mut EditorState) -> Option<Vec<Marker>> {
    let world = state.world_mut()?;
    world.recalculate_world_matrices();
    Some(
        world
            .objects()
            .iter()
            .filter(|object| world.active_in_hierarchy(object.handle) == Some(true))
            .filter_map(|object| {
                let matrix = world.world_matrix(object.handle)?;
                let label = if object.camera.is_some() {
                    Some("CAM")
                } else if object.directional_light.is_some() {
                    Some("SUN")
                } else if object.point_light.is_some() || object.spot_light.is_some() {
                    Some("LGT")
                } else {
                    None
                };
                Some(Marker {
                    id: object.id.clone(),
                    world: matrix,
                    label,
                    model: object
                        .mesh_renderer
                        .as_ref()
                        .map(|mesh| mesh.model.as_str().to_owned()),
                    terrain: object
                        .terrain
                        .as_ref()
                        .map(|terrain| terrain.terrain.as_str().to_owned()),
                })
            })
            .collect(),
    )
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
    if !state.terrain_chunk_editing {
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
    let terrain = entry.terrain();
    let desc = terrain.desc();
    let allow_add = desc.chunks.len() < crate::terrain_edit::MAX_TERRAIN_CHUNKS;
    let coordinates = chunk_marker_coordinates(desc.chunks.iter().copied(), allow_add);
    let mut neighbor_heights = std::collections::BTreeMap::<ChunkCoord, (f64, usize)>::new();
    if allow_add {
        for source in &desc.chunks {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let Some(x) = source.x.checked_add(dx) else {
                    continue;
                };
                let Some(z) = source.z.checked_add(dz) else {
                    continue;
                };
                let candidate = ChunkCoord::new(x, z);
                if terrain.chunk(candidate).is_some() {
                    continue;
                }
                let (local_x, local_z) = match (dx, dz) {
                    (1, 0) => (CHUNK_CELLS, CHUNK_CELLS / 2),
                    (-1, 0) => (0, CHUNK_CELLS / 2),
                    (0, 1) => (CHUNK_CELLS / 2, CHUNK_CELLS),
                    (0, -1) => (CHUNK_CELLS / 2, 0),
                    _ => continue,
                };
                let Some(height) = terrain
                    .chunk(*source)
                    .and_then(|chunk| chunk.height_q(local_x, local_z))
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
                neighbor_heights
                    .get(&coord)
                    .map(|(sum, count)| sum / *count as f64)
                    .unwrap_or(0.0)
            } else {
                terrain.height_at(center_x, center_z).unwrap_or(0.0)
            };
            let world = marker.world.transform_point3(Vec3::new(
                center_x as f32,
                height as f32,
                center_z as f32,
            ));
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
    if !response.clicked() {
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
fn box_corners(matrix: Mat4, (min, max): ([f32; 3], [f32; 3])) -> [Vec3; 8] {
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

/// Рёбра коллайдеров и аудиозон: при соответствующем флажке — все объекты, иначе выделенные.
/// Ошибку физической геометрии здесь не показываем: её видно в инспекторе.
fn collider_wires(state: &mut EditorState) -> Vec<ColliderWire> {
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
                transform: object_world_transform(world, object.handle).ok()?,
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
                world.world_matrix(object.handle)?,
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
                world.world_matrix(object.handle)?,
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
        .filter_map(|object| Some((world.world_matrix(object.handle)?, object.acoustic_probes?)))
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
    wires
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

fn pick(
    state: &mut EditorState,
    markers: &[Marker],
    view_projection: Mat4,
    rect: Rect,
    pointer: Pos2,
    modifiers: egui::Modifiers,
) {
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
    let max_t = state.camera.camera().far;
    let mut chunk_hit = None;
    let selected = marker_selected.or_else(|| {
        let ray = ray?;
        let models = &state.models;
        let pick_cache = &mut state.pick_cache;
        let terrains = state.scene.as_ref().map(|scene| scene.terrains());
        let mut hits = Vec::new();
        for marker in markers {
            if let Some(key) = marker.model.as_deref()
                && let Some(model) = models.get(key)
                && let Some(distance) = ray_model_cached(pick_cache, key, model, ray, marker.world)
            {
                hits.push((marker.id.clone(), distance, None));
            }
            if let (Some(path), Some(terrains)) = (marker.terrain.as_deref(), terrains)
                && let Some(entry) = terrains.by_path(path)
            {
                let terrain = entry.terrain();
                let Some((distance, coord)) =
                    raycast_terrain(ray, marker.world, terrain, f64::from(max_t))
                else {
                    continue;
                };
                hits.push((marker.id.clone(), distance, Some((path.to_owned(), coord))));
            }
        }
        hits.into_iter()
            .min_by(|left, right| left.1.total_cmp(&right.1))
            .map(|(id, _, chunk)| {
                chunk_hit = chunk;
                id
            })
    });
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

/// Мировая матрица объекта и его родителя.
fn world_matrices(world: &engine_scene::World, id: &str) -> Option<(Mat4, Mat4)> {
    let object = world.object_by_id(id)?;
    let matrix = world.world_matrix(object.handle)?;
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
    let Some(world) = state.world_mut() else {
        return false;
    };
    let Some((active_world, _)) = world_matrices(world, &selection) else {
        return false;
    };
    let targets = starts
        .into_iter()
        .filter_map(|(start, id)| {
            let (matrix, parent_world) = world_matrices(world, &id)?;
            Some(DragTarget {
                id,
                start,
                parent_world,
                world_position: matrix.w_axis.truncate(),
            })
        })
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return false;
    }
    let (_, axes) = gizmo_axes(active_world, state.tool, state.space);
    let origin = targets
        .iter()
        .map(|target| target.world_position)
        .sum::<Vec3>()
        / targets.len() as f32;
    let eye = state.camera.eye();
    let handle = origin.distance(eye) * HANDLE_SCREEN_FRACTION;
    let pointer = ui.input(|input| input.pointer.latest_pos());

    // Завершение или продолжение активного перетаскивания.
    if let Some(drag) = state.gizmo_drag.clone() {
        let snapping = state.snap.enabled || ui.input(|input| input.modifiers.command);
        let step = snapping.then(|| state.snap.step(drag.tool));
        if !ui.input(|input| input.pointer.primary_down()) {
            state.gizmo_drag = None;
            if let Some(scene) = &mut state.scene {
                scene.end_continuous_edit();
            }
        } else if let Some(pointer) = pointer
            && let Some(ray) = pointer_ray(view_projection, rect, pointer)
            && let Some(transforms) = drag.update(ray, step)
        {
            let key = format!("{selection}/gizmo");
            state.edit_scene(|scene| scene.set_transforms(&transforms, Some(&key)));
        }
    }

    // Перетаскивание начинается с порогом; ручка определяется по точке нажатия, а не по курсору.
    let drag_starting = response.drag_started_by(egui::PointerButton::Primary);
    let press_origin = ui.input(|input| input.pointer.press_origin());
    let probe = if drag_starting { press_origin } else { pointer };
    let hovered = match (&state.gizmo_drag, probe) {
        (Some(drag), _) => Some(drag.axis_index),
        (None, Some(pointer))
            if rect.contains(pointer) && (drag_starting || !response.dragged()) =>
        {
            hovered_axis(
                state.tool,
                pointer,
                origin,
                &axes,
                handle,
                view_projection,
                rect,
            )
        }
        _ => None,
    };
    draw_gizmo(
        ui,
        state.tool,
        origin,
        &axes,
        handle,
        hovered,
        view_projection,
        rect,
    );

    if state.gizmo_drag.is_none()
        && drag_starting
        && !ui.input(|input| input.modifiers.alt)
        && let Some(axis_index) = hovered
        && let Some(pointer) = press_origin
        && let Some(ray) = pointer_ray(view_projection, rect, pointer)
    {
        state.gizmo_drag = GizmoDrag::begin(
            state.tool,
            axis_index,
            ray,
            (origin, axes[axis_index]),
            handle,
            targets,
        );
    }
    state.gizmo_drag.is_some() || hovered.is_some()
}

#[allow(clippy::too_many_arguments)]
fn hovered_axis(
    tool: GizmoTool,
    pointer: Pos2,
    origin: Vec3,
    axes: &[Vec3; 3],
    handle: f32,
    view_projection: Mat4,
    rect: Rect,
) -> Option<usize> {
    let mut best = None;
    let mut best_distance = HANDLE_HIT_POINTS;
    for (index, axis) in axes.iter().enumerate() {
        let distance = match tool {
            GizmoTool::Move | GizmoTool::Scale => {
                let start = to_screen(view_projection, rect, origin);
                let end = to_screen(view_projection, rect, origin + *axis * handle);
                match (start, end) {
                    (Some(start), Some(end)) => distance_to_segment(pointer, start, end),
                    _ => f32::INFINITY,
                }
            }
            GizmoTool::Rotate => ring_points(origin, *axis, handle, view_projection, rect)
                .windows(2)
                .map(|segment| distance_to_segment(pointer, segment[0], segment[1]))
                .fold(f32::INFINITY, f32::min),
        };
        if distance < best_distance {
            best_distance = distance;
            best = Some(index);
        }
    }
    best
}

fn ring_points(
    origin: Vec3,
    axis: Vec3,
    radius: f32,
    view_projection: Mat4,
    rect: Rect,
) -> Vec<Pos2> {
    let (tangent, bitangent) = axis.any_orthonormal_pair();
    (0..=RING_SEGMENTS)
        .filter_map(|segment| {
            let angle = segment as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
            let point = origin + (tangent * angle.cos() + bitangent * angle.sin()) * radius;
            to_screen(view_projection, rect, point)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn draw_gizmo(
    ui: &egui::Ui,
    tool: GizmoTool,
    origin: Vec3,
    axes: &[Vec3; 3],
    handle: f32,
    hovered: Option<usize>,
    view_projection: Mat4,
    rect: Rect,
) {
    let painter = ui.painter_at(rect);
    for (index, axis) in axes.iter().enumerate() {
        let color = if hovered == Some(index) {
            ACTIVE_COLOR
        } else {
            AXIS_COLORS[index]
        };
        let stroke = Stroke::new(2.5, color);
        match tool {
            GizmoTool::Rotate => {
                let points = ring_points(origin, *axis, handle, view_projection, rect);
                painter.add(egui::Shape::line(points, stroke));
            }
            GizmoTool::Move | GizmoTool::Scale => {
                let start = to_screen(view_projection, rect, origin);
                let end = to_screen(view_projection, rect, origin + *axis * handle);
                if let (Some(start), Some(end)) = (start, end) {
                    painter.line_segment([start, end], stroke);
                    if tool == GizmoTool::Scale {
                        painter.rect_filled(
                            Rect::from_center_size(end, Vec2::splat(9.0)),
                            0.0,
                            color,
                        );
                    } else {
                        painter.circle_filled(end, 5.0, color);
                    }
                }
            }
        }
    }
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
    let Some(matrix) = world.world_matrix(object.handle) else {
        return;
    };
    let bounds = object
        .mesh_renderer
        .as_ref()
        .and_then(|mesh| state.models.get(mesh.model.as_str()))
        .and_then(|model| model.bounds());
    let (center, radius) = match bounds {
        Some(bounds) => bounding_sphere(matrix, bounds),
        None => (matrix.w_axis.truncate(), 1.0),
    };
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
    let Some(camera) = world.camera_of(handle) else {
        return;
    };
    state
        .camera
        .align_to(camera.position, camera.target - camera.position);
}

/// Мировая сфера вокруг границ модели, размещённой матрицей `matrix`.
pub fn bounding_sphere(matrix: Mat4, (min, max): ([f32; 3], [f32; 3])) -> (Vec3, f32) {
    let (min, max) = (Vec3::from_array(min), Vec3::from_array(max));
    let center = matrix.transform_point3((min + max) * 0.5);
    let corner = matrix.transform_vector3((max - min) * 0.5);
    (center, corner.length())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::camera::EditorCamera;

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
        for (index, axis) in axes.iter().enumerate() {
            let tip = to_screen(view_projection, rect, *axis).unwrap();
            assert_eq!(
                hovered_axis(
                    GizmoTool::Move,
                    tip,
                    Vec3::ZERO,
                    &axes,
                    1.0,
                    view_projection,
                    rect
                ),
                Some(index)
            );
        }
        assert_eq!(
            hovered_axis(
                GizmoTool::Move,
                rect.min,
                Vec3::ZERO,
                &axes,
                1.0,
                view_projection,
                rect
            ),
            None
        );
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
    }

    #[test]
    fn terrain_picking_returns_the_hit_chunk_in_local_grid_coordinates() {
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "Default",
            "default.png",
        )]);
        desc.chunks.push(ChunkCoord::new(-1, 0));
        let terrain = Terrain::new(desc).unwrap();
        let world = Mat4::from_translation(Vec3::new(10.0, 0.0, 3.0));
        let ray = Ray {
            origin: Vec3::new(8.5, 10.0, 4.5),
            direction: Vec3::NEG_Y,
        };

        assert_eq!(
            raycast_terrain(ray, world, &terrain, 100.0),
            Some((10.0, ChunkCoord::new(-1, 0)))
        );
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
