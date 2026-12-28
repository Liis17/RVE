use super::*;
use crate::terrain_brush::{Brush, Tool};

pub(crate) struct Settings {
    pub tool: usize,
    brush: Brush,
    height: f64,
    layer: u8,
    foliage: u8,
    warning: Option<String>,
    active: Option<(String, u64)>,
    blocked: bool,
    path: crate::terrain_brush::DabPath,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            tool: 0,
            brush: Brush {
                tool: Tool::Raise,
                radius: 10.0,
                strength: 0.5,
                hardness: 0.5,
                spacing: 0.25,
                noise_scale: 10.0,
                density: 255,
            },
            height: 0.0,
            layer: 0,
            foliage: 0,
            warning: None,
            active: None,
            blocked: false,
            path: Default::default(),
        }
    }
}
pub(crate) fn hide(state: &mut EditorState) {
    if let Some(scene) = &mut state.scene {
        scene.commit_terrain_stroke();
    }
    state.terrain_tools.tool = 0;
    state.terrain_tools.active = None;
    state.terrain_chunk_editing = false;
}
fn commit(state: &mut EditorState) {
    if let Some(scene) = &mut state.scene {
        scene.commit_terrain_stroke();
    }
    state.terrain_tools.active = None;
}
fn warn(state: &mut EditorState, warning: String) {
    if state.terrain_tools.warning.is_none() {
        state.log.warn(&warning);
        state.terrain_tools.warning = Some(warning);
    }
}
pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    markers: &[Marker],
    vp: Mat4,
    rect: Rect,
) -> bool {
    let selected = state.scene.as_ref().and_then(|s| {
        let id = s.selection()?;
        let entry = s.terrain_for_object(id)?;
        Some((
            id.to_owned(),
            entry.slot(),
            entry.terrain().desc().clone(),
            entry.supports_surface_brushes(),
        ))
    });
    let Some((id, slot, desc, available)) = selected else {
        hide(state);
        return false;
    };
    if desc.layer(state.terrain_tools.layer).is_none() {
        state.terrain_tools.layer = desc.layers[0].id;
    }
    if desc.foliage_type(state.terrain_tools.foliage).is_none() {
        state.terrain_tools.foliage = desc.foliage_types.first().map_or(0, |f| f.id);
    }
    if !available && (2..=6).contains(&state.terrain_tools.tool) {
        hide(state);
    }
    // Save, Undo and other history edits can finish the transaction between UI frames.
    if state.terrain_tools.active.is_some()
        && !state.scene.as_ref().unwrap().terrain_stroke_active()
    {
        state.terrain_tools.active = None;
        state.terrain_tools.blocked = ui.input(|i| i.pointer.primary_down());
    }
    if state.terrain_generate.session_open() {
        hide(state);
    }
    let previous = state.terrain_tools.tool;
    let panel = egui::Area::new(egui::Id::new("terrain_tools"))
        .fixed_pos(rect.min + Vec2::splat(8.0))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(230.0);
                ui.label("Terrain Tools");
                if ui.button("Generate…").clicked() {
                    hide(state);
                    state.terrain_generate.open(slot);
                }
                for (index, name) in [
                    "None",
                    "Edit Chunks",
                    "Raise/Lower",
                    "Smooth",
                    "Flatten",
                    "Noise",
                    "Paint Layer",
                    "Paint Foliage",
                    "Erase Foliage",
                ]
                .iter()
                .enumerate()
                {
                    let enabled = !state.terrain_generate.session_open()
                        && (available || !(2..=6).contains(&index));
                    let r = ui.add_enabled(
                        enabled,
                        egui::Button::new(*name).selected(state.terrain_tools.tool == index),
                    );
                    if !enabled {
                        r.clone().on_hover_text(
                            "Terrain has insufficient GPU chunk capacity for surface brushes",
                        );
                    }
                    if r.clicked() {
                        state.terrain_tools.tool = index;
                    }
                }
                let s = &mut state.terrain_tools;
                if s.tool >= 2 {
                    ui.add(
                        egui::Slider::new(
                            &mut s.brush.radius,
                            0.1..=128.0_f64.min(desc.cell_size * 128.0),
                        )
                        .text("Radius"),
                    );
                    ui.add(egui::Slider::new(&mut s.brush.strength, 0.0..=1.0).text("Strength"));
                    ui.add(egui::Slider::new(&mut s.brush.hardness, 0.0..=1.0).text("Hardness"));
                    ui.add(egui::Slider::new(&mut s.brush.spacing, 0.05..=2.0).text("Spacing"));
                    if s.tool == 4 {
                        ui.add(egui::DragValue::new(&mut s.height).prefix("Flatten Height "));
                        ui.label("Ctrl-click: sample height");
                    }
                    if s.tool == 5 {
                        ui.add(
                            egui::DragValue::new(&mut s.brush.noise_scale)
                                .range(0.001..=f64::MAX)
                                .prefix("Noise Scale "),
                        );
                    }
                    if s.tool == 6 {
                        egui::ComboBox::from_id_salt("brush_layer")
                            .selected_text("Layer")
                            .show_ui(ui, |ui| {
                                for layer in &desc.layers {
                                    ui.selectable_value(&mut s.layer, layer.id, &layer.name);
                                }
                            });
                    }
                    if s.tool == 7 {
                        egui::ComboBox::from_id_salt("brush_foliage")
                            .selected_text("Foliage Type")
                            .show_ui(ui, |ui| {
                                for t in &desc.foliage_types {
                                    ui.selectable_value(&mut s.foliage, t.id, &t.name);
                                }
                            });
                        ui.add(egui::Slider::new(&mut s.brush.density, 1..=255).text("Density"));
                    }
                }
                if let Some(warning) = &s.warning {
                    ui.colored_label(ui.visuals().warn_fg_color, warning);
                }
            });
        })
        .response
        .rect;
    if previous != state.terrain_tools.tool
        || state
            .terrain_tools
            .active
            .as_ref()
            .is_some_and(|a| a != &(id.clone(), slot))
    {
        commit(state);
    }
    // Два режима одновременно спорили бы за щелчки, Delete и Esc.
    if state.terrain_tools.tool != 0 && previous != state.terrain_tools.tool {
        spline_tools::hide(state);
    }
    if state.terrain_generate.session_open() {
        hide(state);
        return true;
    }
    state.terrain_chunk_editing = state.terrain_tools.tool == 1;
    let active = state.terrain_tools.tool >= 2;
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let over_scene = pointer.is_some_and(|p| rect.contains(p) && !panel.contains(p))
        && !super::asset_drag_blocked(ui.ctx(), state);
    let down = ui.input(|i| i.pointer.primary_down());
    if !down || !over_scene || !ui.input(|i| i.focused) {
        commit(state);
    }
    if !down {
        state.terrain_tools.blocked = false;
    }
    if active && over_scene && !ui.ctx().egui_wants_keyboard_input() {
        let s = &mut state.terrain_tools;
        if ui.input(|i| i.key_pressed(egui::Key::OpenBracket)) {
            s.brush.radius = (s.brush.radius / 1.1).max(0.1);
        }
        if ui.input(|i| i.key_pressed(egui::Key::CloseBracket)) {
            s.brush.radius = (s.brush.radius * 1.1).min(128.0_f64.min(desc.cell_size * 128.0));
        }
    }
    if active
        && over_scene
        && let Some(marker) = markers.iter().find(|m| m.id == id)
        && let Some(ray) = pointer.and_then(|p| pointer_ray(vp, rect, p))
    {
        let inverse = marker.world.inverse();
        let hit = state
            .scene
            .as_ref()
            .and_then(|s| s.terrain_for_object(&id))
            .and_then(|e| {
                e.terrain().raycast(
                    inverse.transform_point3(ray.origin).as_dvec3(),
                    inverse.transform_vector3(ray.direction).as_dvec3(),
                    100000.0,
                )
            });
        if let Some((_, hit)) = hit {
            let terrain = state
                .scene
                .as_ref()
                .unwrap()
                .terrain_for_object(&id)
                .unwrap()
                .terrain();
            let points: Vec<_> = (0..=64)
                .filter_map(|n| {
                    let angle = n as f64 * std::f64::consts::TAU / 64.0;
                    let x = hit.x + angle.cos() * state.terrain_tools.brush.radius;
                    let z = hit.z + angle.sin() * state.terrain_tools.brush.radius;
                    let y = terrain.height_at(x, z)?;
                    to_screen(
                        vp,
                        rect,
                        marker
                            .world
                            .transform_point3(Vec3::new(x as f32, y as f32, z as f32)),
                    )
                })
                .collect();
            ui.painter_at(rect)
                .add(egui::Shape::line(points, Stroke::new(2.0, Color32::YELLOW)));
            let modifiers = ui.input(|i| i.modifiers);
            if down && !modifiers.alt && !state.scene_camera_flying && !state.terrain_tools.blocked
            {
                if modifiers.ctrl && state.terrain_tools.tool == 4 {
                    commit(state);
                    state.terrain_tools.height = hit.y;
                } else {
                    if state.terrain_tools.active.is_none()
                        && ui.input(|i| i.pointer.primary_pressed())
                    {
                        state.terrain_tools.warning = None;
                        state.terrain_tools.path = Default::default();
                        if let Err(e) = state.scene.as_mut().unwrap().begin_terrain_stroke(slot) {
                            warn(state, e);
                        } else {
                            state.terrain_tools.active = Some((id, slot));
                        }
                    }
                    if state.terrain_tools.active.is_some() {
                        let s = &state.terrain_tools;
                        let mut brush = s.brush;
                        brush.tool = match s.tool {
                            2 if modifiers.shift => Tool::Lower,
                            2 => Tool::Raise,
                            3 => Tool::Smooth,
                            4 => Tool::Flatten(s.height),
                            5 => Tool::Noise,
                            6 => Tool::PaintLayer(s.layer),
                            7 if !modifiers.shift => Tool::PaintFoliage(s.foliage),
                            _ => Tool::EraseFoliage,
                        };
                        let dabs = state
                            .terrain_tools
                            .path
                            .append([hit.x, hit.z], brush.spacing * brush.radius);
                        let result = dabs.and_then(|dabs| {
                            let mut changes = crate::terrain_brush::Changes::default();
                            for point in dabs {
                                changes.merge(
                                    &state
                                        .scene
                                        .as_mut()
                                        .unwrap()
                                        .update_terrain_stroke(brush, point)?,
                                );
                            }
                            Ok(changes)
                        });
                        match result {
                            Ok(changes) => {
                                if let Some(w) = changes.warnings.first() {
                                    warn(state, w.clone());
                                }
                            }
                            Err(e) => {
                                warn(state, e);
                                commit(state);
                                state.terrain_tools.blocked = true;
                            }
                        }
                    }
                }
            }
        }
    }
    active
        || state.terrain_chunk_editing
        || response.hovered() && panel.contains(pointer.unwrap_or(rect.min))
}
