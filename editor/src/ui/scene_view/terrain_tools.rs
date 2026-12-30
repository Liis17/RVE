use super::*;
use crate::terrain_brush::{Brush, Tool};

#[derive(Clone, Copy)]
struct Press {
    owner: (crate::terrain_edit::TerrainRegistryId, u64, u64, usize),
    origin: DVec3,
    direction: DVec3,
    modifiers: egui::Modifiers,
    pressed: bool,
}

pub(crate) struct Settings {
    pending: Option<Press>,
    pub(crate) hover: Option<(u64, ChunkCoord)>,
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
            pending: None,
            hover: None,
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
    state.terrain_tools.pending = None;
    state.terrain_tools.hover = None;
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
fn wait_for_surface(state: &mut EditorState, ui: &egui::Ui, press: Press, focused: bool) {
    if (press.pressed || state.terrain_tools.active.is_some())
        && focused
        && !press.modifiers.alt
        && !state.scene_camera_flying
    {
        state.terrain_tools.pending = Some(press);
    }
    ui.ctx().request_repaint();
}

fn surface_error(state: &mut EditorState, error: String) {
    let error = match state.scene.as_mut().unwrap().cancel_terrain_stroke() {
        Ok(()) => error,
        Err(rollback) => format!("{error}. Terrain stroke rollback failed: {rollback}"),
    };
    state.terrain_tools.active = None;
    state.terrain_tools.blocked = true;
    warn(state, error);
}

pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    markers: &[Marker],
    vp: Mat4,
    rect: Rect,
) -> bool {
    state.terrain_tools.hover = None;
    let selected = state.scene.as_ref().and_then(|s| {
        let id = s.selection()?;
        let entry = s.terrain_for_object(id)?;
        Some((
            id.to_owned(),
            entry.slot(),
            crate::terrain_edit::pages::header(entry.desc()),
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
                            "Surface brushes require a terrain chunk and a closed generator",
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
    let doc = state.scene.as_ref().unwrap();
    let owner = (
        doc.terrains().registry_id,
        doc.revision(),
        slot,
        state.terrain_tools.tool,
    );
    let focused = ui.input(|i| i.focused);
    let delayed = state
        .terrain_tools
        .pending
        .take()
        .filter(|p| p.owner == owner && over_scene && focused);
    if (!down && delayed.is_none()) || !over_scene || !focused {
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
        let entry = state
            .scene
            .as_ref()
            .unwrap()
            .terrain_for_object(&id)
            .unwrap();
        let press = delayed.unwrap_or_else(|| Press {
            owner,
            origin: ray.origin.as_dvec3() - marker.terrain_origin,
            direction: ray.direction.as_dvec3(),
            modifiers: ui.input(|i| i.modifiers),
            pressed: ui.input(|i| i.pointer.primary_pressed()),
        });
        let hit = match entry.raycast(press.origin, press.direction, 100000.) {
            Poll::Ready(Ok(hit)) => hit,
            Poll::Pending => {
                wait_for_surface(state, ui, press, focused);
                return true;
            }
            Poll::Ready(Err(error)) => {
                surface_error(state, error);
                return true;
            }
        };
        if let Some(hit) = hit {
            state.terrain_tools.hover = Some((slot, hit.coord));
            let hit = hit.point;
            let mut previous = None;
            let mut loading = false;
            for n in 0..=64 {
                let angle = n as f64 * std::f64::consts::TAU / 64.;
                let x = hit.x + angle.cos() * state.terrain_tools.brush.radius;
                let z = hit.z + angle.sin() * state.terrain_tools.brush.radius;
                let height = match entry.local_height(x, z) {
                    Poll::Ready(Ok(height)) => height,
                    Poll::Pending => {
                        loading = true;
                        None
                    }
                    Poll::Ready(Err(error)) => {
                        surface_error(state, error);
                        return true;
                    }
                };
                let point = height.and_then(|y| {
                    to_screen(
                        vp,
                        rect,
                        (marker.terrain_origin + DVec3::new(x, y, z)).as_vec3(),
                    )
                });
                if let (Some(a), Some(b)) = (previous, point) {
                    ui.painter_at(rect)
                        .line_segment([a, b], Stroke::new(2., Color32::YELLOW));
                }
                previous = point;
            }
            if loading {
                wait_for_surface(state, ui, press, focused);
                return true;
            }
            let modifiers = press.modifiers;
            if (down || delayed.is_some() || press.pressed)
                && focused
                && !modifiers.alt
                && !state.scene_camera_flying
                && !state.terrain_tools.blocked
            {
                if modifiers.ctrl && state.terrain_tools.tool == 4 {
                    commit(state);
                    state.terrain_tools.height = hit.y;
                } else {
                    if state.terrain_tools.active.is_none() && press.pressed {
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
                                surface_error(state, e);
                            }
                        }
                    }
                }
            }
        }
    }
    if !down && state.terrain_tools.active.is_some() {
        commit(state);
    }
    active
        || state.terrain_chunk_editing
        || response.hovered() && panel.contains(pointer.unwrap_or(rect.min))
}
