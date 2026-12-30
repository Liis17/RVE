//! Одна вкладка на ресурс, общая с Hierarchy и Inspector модель выделения.
use crate::asset_viewer::Selection;
use crate::assets_fs::{AssetKind, is_tree};
use crate::state::{Action, EditorState};
use engine_terrain::CHUNK_CELLS;
use glam::Vec3;

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(viewer) = &state.viewer else { return };
    let kind = viewer.kind;
    let path = viewer.path.clone();
    ui.horizontal(|ui| {
        if ui.button("← Scene").clicked() {
            state.action(Action::CloseAsset);
        }
        if kind == AssetKind::Prefab && ui.button("Save Prefab").clicked() {
            state.action(Action::Save);
        }
        if !is_tree(&path) && kind != AssetKind::Material && ui.button("Fit").clicked() {
            state.viewer.as_mut().unwrap().fit = true;
        }
        ui.add(egui::Label::new(&path).truncate())
            .on_hover_text(&path);
    });
    ui.separator();
    if is_tree(&path) {
        super::tree_editor::show(ui, state);
    } else if kind == AssetKind::Material {
        super::material_preview::show(ui, state);
    } else {
        super::scene_view::show(ui, state);
    }
}

pub fn hierarchy(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(viewer) = &mut state.viewer else {
        return;
    };
    if viewer.kind == AssetKind::Prefab {
        let path = viewer.path.clone();
        ui.push_id(path, |ui| super::hierarchy::show(ui, state));
        return;
    }
    let path = &viewer.path;
    let name = path.rsplit('/').next().unwrap_or(path);
    let selection = &mut viewer.selection;
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        super::workspace_chrome::tree_spacing(ui);
        ui.selectable_value(selection, Selection::Root, name);
        ui.indent(path, |ui| {
            if is_tree(path) {
                for (part, name) in [
                    (Selection::Trunk, "Trunk"),
                    (Selection::Branches, "Branches"),
                    (Selection::Foliage, "Foliage"),
                    (Selection::Bark, "Bark"),
                    (Selection::Leaves, "Leaves"),
                ] {
                    ui.selectable_value(selection, part, name);
                }
            } else if let Some(model) = state.models.get(path) {
                for index in 0..model.meshes.len() {
                    ui.selectable_value(
                        selection,
                        Selection::Mesh(index),
                        format!("Mesh {}", index + 1),
                    );
                }
            } else if let Some(entry) = state
                .scene
                .as_ref()
                .and_then(|s| s.terrains().by_path(path))
            {
                let chunks = &entry.desc().chunks;
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height())
                    .show_rows(
                        ui,
                        ui.spacing().interact_size.y,
                        chunks.len(),
                        |ui, range| {
                            for &coord in &chunks[range] {
                                ui.selectable_value(
                                    selection,
                                    Selection::Chunk(coord),
                                    format!("Chunk ({}, {})", coord.x, coord.z),
                                );
                            }
                        },
                    );
            }
        });
    });
}

pub fn inspector(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(viewer) = &state.viewer else { return };
    let path = viewer.path.clone();
    let kind = viewer.kind;
    let selected = viewer.selection;
    ui.push_id((&path, selected), |ui| {
        if kind == AssetKind::Prefab {
            super::inspector::show(ui, state);
        } else if is_tree(&path) {
            super::tree_editor::inspector(ui, state);
        } else if kind == AssetKind::Material {
            super::asset_inspector::show(ui, state, &path);
        } else {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.strong(&path);
                ui.separator();
                if let Some(model) = state.models.get(&path) {
                    if let Selection::Mesh(i) = selected
                        && let Some(mesh) = model.meshes.get(i)
                    {
                        ui.heading(format!("Mesh {}", i + 1));
                        ui.label(format!("Vertices: {}", mesh.vertices.len()));
                        ui.label(format!("Triangles: {}", mesh.indices.len() / 3));
                        ui.label(format!("Base color: {:.2?}", mesh.material.base_color));
                        ui.label(format!("Metallic: {:.2}", mesh.material.metallic));
                        ui.label(format!("Roughness: {:.2}", mesh.material.roughness));
                    } else {
                        ui.label(format!("Meshes: {}", model.meshes.len()));
                        ui.label(format!("Textures: {}", model.textures.len()));
                        ui.label(format!("Animations: {}", model.animations.len()));
                        ui.label(format!("LODs: {}", model.lods.len() + 1));
                    }
                } else if let Some(entry) = state
                    .scene
                    .as_ref()
                    .and_then(|s| s.terrains().by_path(&path))
                {
                    let desc = entry.desc();
                    if let Selection::Chunk(coord) = selected {
                        let palette = match entry.sample(coord, |chunk| chunk.palette().to_vec()) {
                            Ok(Some(p)) => p,
                            Ok(None) => {
                                ui.spinner();
                                return;
                            }
                            Err(e) => {
                                ui.colored_label(ui.visuals().error_fg_color, e);
                                return;
                            }
                        };
                        ui.heading(format!("Chunk ({}, {})", coord.x, coord.z));
                        ui.label(format!("Size: {} m", desc.cell_size * CHUNK_CELLS as f64));
                        ui.label("Layers");
                        for layer in &desc.layers {
                            if palette.contains(&layer.id) {
                                ui.label(&layer.name);
                            }
                        }
                    } else {
                        ui.label(format!("Chunks: {}", desc.chunks.len()));
                        ui.label(format!("Cell size: {} m", desc.cell_size));
                        ui.label(format!("Layers: {}", desc.layers.len()));
                        for layer in &desc.layers {
                            ui.label(&layer.name);
                        }
                    }
                } else {
                    ui.weak("Model not loaded");
                }
            });
        }
    });
}

/// Рассчитывается после запроса моделей, чтобы пустой корень префаба не скрывал потомков.
pub(crate) fn fit(state: &mut EditorState) {
    let Some(viewer) = &state.viewer else { return };
    if !viewer.fit || !state.scene_view.visible {
        return;
    }
    let Some(parts) = state.frame_parts() else {
        return;
    };
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let mut include = |point: Vec3| {
        min = min.min(point);
        max = max.max(point);
    };
    for object in parts.world.objects() {
        if object.id == crate::state::EDITOR_CAMERA_ID {
            continue;
        }
        let Some(matrix) = parts.world.world_matrix(object.handle) else {
            continue;
        };
        if let Some(mesh) = &object.mesh_renderer {
            let path = mesh.model.as_str();
            if parts.loader.is_pending(path) {
                return;
            }
            if let Some(bounds) = parts.models.get(path).and_then(|model| model.bounds()) {
                for point in super::scene_view::box_corners(matrix, bounds) {
                    include(point);
                }
                continue;
            }
        }
        if let Some(entry) = parts.scene.terrain_for_object(&object.id) {
            let size = (entry.desc().cell_size * CHUNK_CELLS as f64) as f32;
            let Some(terrain) = entry.small() else {
                if let Some((lo, hi)) = entry.data().bounds() {
                    include(Vec3::new(lo.x as f32 * size, 0., lo.z as f32 * size));
                    include(Vec3::new(
                        (hi.x as f32 + 1.) * size,
                        0.,
                        (hi.z as f32 + 1.) * size,
                    ));
                }
                continue;
            };
            for (coord, chunk) in terrain.chunks() {
                let base = Vec3::new(
                    coord.x as f32 * size,
                    (chunk.base() as f64 * terrain.desc().height_step) as f32,
                    coord.z as f32 * size,
                );
                let height = f64::from(chunk.height_offsets().iter().copied().max().unwrap_or(0))
                    * terrain.desc().height_step;
                include(base);
                include(base + Vec3::new(size, height as f32, size));
            }
            continue;
        }
        include(matrix.w_axis.truncate());
    }
    if min.is_finite() && max.is_finite() {
        let radius = min.distance(max) * 0.5;
        let center = engine_scene::WorldPoint::from_meters(((min + max) * 0.5).to_array());
        state
            .camera
            .focus(center, if radius > 0.0 { radius } else { 1.0 });
    }
    state.viewer.as_mut().unwrap().fit = false;
}
