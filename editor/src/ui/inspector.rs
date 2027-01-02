//! Панель Inspector: поля и компоненты выбранного объекта.

use crate::assets_fs::AssetKind;
use crate::icons;
use crate::scene_edit::{
    Component, ComponentKind, OverrideField, default_environment, default_light, default_spline,
};
use crate::state::{Action, AssetDrag, EditorState, ObjectDrag};
use crate::ui::scene_view;
use engine_files::VirtualPath;
use engine_scene::ComponentKind as ScriptComponentKind;
use engine_scene::ParticleRenderMode;
use engine_scene::{
    AcousticMaterialPreset, AcousticProbesComponent, AcousticShapeComponent, AcousticShapeKind,
    AcousticShapeRole, AnimationMarker, AntiAliasing, AudioGroup, AudioRolloff,
    AudioSourceComponent, AudioZoneComponent, AudioZoneRule, AudioZoneShape, CameraComponent,
    CharacterControllerComponent, ColliderComponent, ColliderShape, EnvironmentComponent,
    HeavyScript, JointComponent, JointType, LAYER_COUNT, LodGroup, LodLevel, LodMode,
    MAX_ACOUSTIC_PROBE_COUNT, MAX_ACOUSTIC_PROBE_EXTENT, MAX_ACOUSTIC_PROBE_HEIGHT,
    MAX_ACOUSTIC_PROBE_SPACING, MAX_ACOUSTIC_SHAPE_EXTENT, MAX_AUDIO_ZONE_BURST,
    MAX_AUDIO_ZONE_EXTENT, MAX_AUDIO_ZONE_HEIGHT, MAX_AUDIO_ZONE_MARGIN,
    MAX_AUDIO_ZONE_RATE_PER_MINUTE, MAX_AUDIO_ZONE_RULES, MAX_LOD_LEVELS, NetAuthority,
    NetworkIdentityComponent, NetworkTransformComponent, ParamKind, ParamSchema, ParamSpec,
    ParamValue, PointLightComponent, ProceduralSkyComponent, ProjectorComponent, ProjectorShape,
    ProjectorSourceKind, RigidBodyComponent, RigidBodyKind, SceneObject, ScenePosition,
    SceneTransform, SplineComponent, SplineKind, SplineMeshComponent, SplinePoint,
    SpotLightComponent, TrailRendererComponent, TrailSource, acoustic_probes_problem,
    acoustic_shape_problem,
};
use engine_terrain::ChunkCoord;
use std::collections::BTreeMap;
use std::path::Path;

mod characters;

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    if state.viewer.is_none()
        && let Some(path) = state.inspected_asset.clone()
    {
        super::asset_inspector::show(ui, state, &path);
        return;
    }
    let Some(object) = state
        .scene
        .as_ref()
        .and_then(|scene| scene.selected_object())
        .cloned()
    else {
        show_scene_wind(ui, state);
        show_scene_navigation(ui, state);
        ui.label("Объект не выбран");
        return;
    };
    let enabled = !state.is_playing();
    let selected = state
        .scene
        .as_ref()
        .map_or(0, |scene| scene.selected_ids().len());
    if selected > 1 {
        ui.label(format!(
            "Выделено объектов: {selected}; показан активный {}",
            object.display_name()
        ));
        ui.separator();
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_enabled_ui(enabled, |ui| show_object(ui, state, &object));
        });
}

fn show_scene_wind(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(scene) = state.scene.as_ref() else {
        return;
    };
    if scene.document().is_prefab() {
        return;
    }
    let wind = scene.document().wind;
    ui.add_enabled_ui(!state.is_playing(), |ui| {
        ui.heading("Scene → Wind");
        let Some(mut value) = wind else {
            if ui.button("Add Wind").clicked() {
                state.edit_scene(|scene| scene.set_wind(Some(Default::default()), None));
            }
            return;
        };
        if ui.button("Remove Wind").clicked() {
            state.edit_scene(|scene| scene.set_wind(None, None));
            return;
        }
        let mut changed = false;
        let mut finished = false;
        egui::Grid::new("scene_wind").num_columns(2).show(ui, |ui| {
            for (label, field, maximum) in [
                ("Direction", &mut value.direction, 360.0),
                ("Strength", &mut value.strength, 50.0),
                ("Gust Strength", &mut value.gust_strength, 1.0),
                ("Gust Frequency", &mut value.gust_frequency, 4.0),
            ] {
                ui.label(label);
                let response = ui.add(egui::DragValue::new(field).range(0.0..=maximum).speed(0.01));
                changed |= response.changed();
                finished |= response.drag_stopped() || response.lost_focus();
                ui.end_row();
            }
        });
        if changed {
            state.edit_scene(|scene| scene.set_wind(Some(value), Some("scene/wind")));
        }
        if finished && let Some(scene) = &mut state.scene {
            scene.end_continuous_edit();
        }
    });
}

fn show_scene_navigation(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(scene) = state.scene.as_ref() else {
        return;
    };
    if scene.document().is_prefab() {
        return;
    }
    let navigation = scene.document().navigation;
    ui.add_enabled_ui(!state.is_playing(), |ui| {
        ui.heading("Scene → Navigation");
        let Some(mut value) = navigation else {
            if ui.button("Add Navigation").clicked() {
                state.edit_scene(|scene| scene.set_navigation(Some(Default::default()), None));
            }
            return;
        };
        if ui.button("Remove Navigation").clicked() {
            state.edit_scene(|scene| scene.set_navigation(None, None));
            return;
        }
        let mut changed = false;
        let mut finished = false;
        egui::Grid::new("scene_navigation")
            .num_columns(2)
            .show(ui, |ui| {
                for (label, field, range) in [
                    ("Agent Radius", &mut value.agent_radius, 0.0..=10.0),
                    ("Agent Height", &mut value.agent_height, 0.1..=20.0),
                    ("Max Climb", &mut value.max_climb, 0.0..=5.0),
                    ("Max Slope", &mut value.max_slope, 0.0..=89.0),
                    ("Cell Size", &mut value.cell_size, 0.05..=10.0),
                    ("Cell Height", &mut value.cell_height, 0.01..=5.0),
                ] {
                    ui.label(label);
                    let response = ui.add(egui::DragValue::new(field).range(range).speed(0.01));
                    changed |= response.changed();
                    finished |= response.drag_stopped() || response.lost_focus();
                    ui.end_row();
                }
                ui.label("Layers");
                let names = state
                    .project
                    .as_ref()
                    .map(|project| project.settings.layers.names.as_slice())
                    .unwrap_or_default();
                let selected = match value.layer_mask {
                    u32::MAX => "All".to_owned(),
                    mask => format!("{} of 32", mask.count_ones()),
                };
                ui.menu_button(selected, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for layer in 0..32_u8 {
                                let mut included = value.layer_mask & (1 << layer) != 0;
                                if ui
                                    .checkbox(&mut included, layer_label(layer, names))
                                    .changed()
                                {
                                    value.layer_mask ^= 1 << layer;
                                    changed = true;
                                    finished = true;
                                }
                            }
                        });
                });
                ui.end_row();
            });
        if changed {
            state.edit_scene(|scene| scene.set_navigation(Some(value), Some("scene/navigation")));
        }
        if finished && let Some(scene) = &mut state.scene {
            scene.end_continuous_edit();
        }
        show_navigation_bake(ui, state);
    });
}

fn show_navigation_bake(ui: &mut egui::Ui, state: &mut EditorState) {
    use crate::nav_bake::NavBakeStatus;
    if state.nav_bake.is_running() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Baking navigation…");
            if ui.button("Cancel").clicked() {
                state.nav_bake.cancel();
            }
        });
        return;
    }
    if ui.button("Bake Navigation").clicked()
        && let Err(error) = crate::nav_bake::start(state)
    {
        state.log.error(format!("Navigation bake failed: {error}"));
    }
    match state.nav_bake.status() {
        NavBakeStatus::Succeeded(polygons) => {
            ui.label(format!("Navigation baked: {polygons} polygons"));
        }
        NavBakeStatus::Cancelled => {
            ui.label("Navigation bake cancelled");
        }
        NavBakeStatus::Failed(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        NavBakeStatus::Idle | NavBakeStatus::Running => {}
    }
}

/// Завершает непрерывную правку, когда пользователь отпустил значение.
fn finish_edit(state: &mut EditorState, response: &egui::Response) {
    if (response.drag_stopped() || response.lost_focus())
        && let Some(scene) = &mut state.scene
    {
        scene.end_continuous_edit();
    }
}

/// Применяет изменение копии компонента, если значение поменялось.
/// Флаг `static`; кнопка делает статическими всех собственных потомков сцены.
fn static_toggle(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let id = object.id.as_str();
    let mut is_static = object.is_static;
    let toggled = ui
        .checkbox(&mut is_static, "")
        .on_hover_text("Transform and parent never change at runtime")
        .changed();
    let has_children = state.scene.as_ref().is_some_and(|scene| {
        scene
            .document()
            .objects
            .iter()
            .any(|child| child.parent.as_deref() == Some(id))
    });
    let children = has_children
        && ui
            .add_enabled(
                object.is_static,
                egui::Button::new("Apply to children").small(),
            )
            .on_hover_text("Mark every child object static")
            .clicked();
    if toggled || children {
        state.edit_scene(|scene| scene.set_static(id, is_static, children));
    }
}

fn commit(
    state: &mut EditorState,
    id: &str,
    field: &str,
    response: &egui::Response,
    change: impl FnOnce(&mut SceneObject),
) {
    if response.changed() {
        let key = format!("{id}/{field}");
        state.edit_scene(|scene| {
            scene.edit_object(id, Some(&key), |object| {
                change(object);
                Ok(())
            })
        });
    }
    finish_edit(state, response);
}

fn commit_script_params(
    state: &mut EditorState,
    id: &str,
    field: &str,
    response: &egui::Response,
    index: usize,
    params: BTreeMap<String, ParamValue>,
    lite: bool,
) {
    if response.changed() {
        let key = format!("{id}/{field}");
        state.edit_scene(|scene| {
            if lite {
                scene.set_lite_script_params(id, index, params, Some(&key))
            } else {
                scene.set_heavy_script_params(id, index, params, Some(&key))
            }
        });
    }
    finish_edit(state, response);
}

fn show_object(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let id = object.id.as_str();
    show_prefab_bar(ui, state, id);
    let name_mark = mark(state, id, OverrideField::Name);
    let part = state
        .scene
        .as_ref()
        .is_some_and(|scene| scene.is_prefab_part(id));
    // Флаг static хранится только у собственных объектов сцены, не у частей и корней экземпляров.
    let own = state.scene.as_ref().is_some_and(|scene| {
        scene
            .document()
            .objects
            .iter()
            .any(|candidate| candidate.id == id)
    });
    let mut name_reverted = false;
    egui::Grid::new("object_fields")
        .num_columns(2)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(marked_text("Name", name_mark.overridden));
                if name_mark.overridden {
                    name_reverted = ui.small_button("↺").on_hover_text("Revert").clicked();
                }
            });
            let mut name = object.name.clone().unwrap_or_default();
            let response = ui.text_edit_singleline(&mut name);
            commit(state, id, "name", &response, |object| {
                object.name = (!name.is_empty()).then_some(name);
            });
            ui.end_row();

            ui.label("Id");
            let editor_id = ui.make_persistent_id(("object_id_edit", id));
            let mut text = ui
                .ctx()
                .data(|data| data.get_temp::<String>(editor_id))
                .unwrap_or_else(|| id.to_owned());
            let response = ui.add_enabled(!part, egui::TextEdit::singleline(&mut text));
            if response.lost_focus() {
                ui.ctx().data_mut(|data| data.remove::<String>(editor_id));
                state.edit_scene(|scene| scene.change_id(id, &text));
            } else if response.has_focus() {
                ui.ctx().data_mut(|data| data.insert_temp(editor_id, text));
            }
            ui.end_row();

            ui.label("Active");
            ui.add_enabled_ui(!part, |ui| {
                let mut active = object.active;
                let response = ui.checkbox(&mut active, "");
                commit(state, id, "active", &response, |object| {
                    object.active = active;
                });
            });
            ui.end_row();

            ui.label("Tag");
            ui.add_enabled_ui(!part, |ui| tag_combo(ui, state, object));
            ui.end_row();

            ui.label("Layer");
            ui.add_enabled_ui(!part, |ui| layer_combo(ui, state, object));
            ui.end_row();

            ui.label("Static");
            ui.add_enabled_ui(own, |ui| static_toggle(ui, state, object));
            ui.end_row();
        });
    if name_reverted {
        revert(state, id, OverrideField::Name);
        return;
    }

    ui.separator();
    show_transform(ui, state, object);
    if let Some(camera) = &object.camera {
        show_camera(ui, state, id, camera);
    }
    if object.mesh_renderer.is_some() {
        show_mesh(ui, state, object);
    }
    if let Some(terrain) = &object.terrain {
        show_terrain_physics(ui, state, id, terrain);
        show_terrain_chunks(ui, state, id);
        if let Some(path) = state
            .scene
            .as_ref()
            .and_then(|scene| scene.terrain_for_object(id))
            .map(|terrain| terrain.path().to_owned())
        {
            super::asset_inspector::show_terrain_manifest(ui, state, &path);
        }
    }
    if object.lod_group.is_some() {
        show_lod_group(ui, state, object);
    }
    if object.directional_light.is_some() {
        show_light(ui, state, object);
    }
    if let Some(decal) = &object.decal {
        show_decal(ui, state, id, decal.clone());
    }
    if let Some(probe) = object.reflection_probe {
        show_reflection_probe(ui, state, id, probe);
    }
    if let Some(light) = object.point_light {
        show_point_light(ui, state, id, light);
    }
    if let Some(light) = object.spot_light {
        show_spot_light(ui, state, id, light);
    }
    if let Some(projector) = &object.projector {
        show_projector(ui, state, id, projector);
    }
    if let Some(audio) = &object.audio_source {
        show_audio_source(ui, state, id, audio);
    }
    if let Some(zone) = &object.audio_zone {
        show_audio_zone(ui, state, id, zone);
    }
    if let Some(shape) = &object.acoustic_shape {
        show_acoustic_shape(ui, state, id, shape);
    }
    if let Some(probes) = object.acoustic_probes {
        show_acoustic_probes(ui, state, id, probes);
    }
    if let Some(animator) = &object.animator {
        show_animator(ui, state, id, animator);
    }
    if let Some(emitter) = &object.particle_emitter {
        show_particle_emitter(ui, state, id, emitter);
    }
    if let Some(fog) = object.volumetric_fog {
        show_volumetric_fog(ui, state, id, fog);
    }
    if let Some(spline) = &object.spline {
        show_spline(ui, state, id, spline);
    }
    if let Some(mesh) = &object.spline_mesh {
        show_spline_mesh(ui, state, id, mesh);
    }
    if let Some(trail) = &object.trail_renderer {
        show_trail_renderer(ui, state, id, trail);
    }
    if let Some(environment) = &object.environment {
        show_environment(ui, state, id, environment);
    }
    if let Some(collider) = object.collider.clone() {
        show_collider(ui, state, object, collider);
    }
    if let Some(body) = object.rigid_body {
        show_rigid_body(ui, state, id, body);
    }
    characters::show(ui, state, object);
    if let Some(controller) = object.character_controller {
        show_character_controller(
            ui,
            state,
            id,
            controller,
            own && object.player_controller.is_none() && object.npc_controller.is_none(),
        );
    }
    if let Some(joint) = &object.joint {
        show_joint(ui, state, id, joint);
    }
    if let Some(identity) = object.network_identity {
        show_network_identity(ui, state, id, identity);
    }
    if let Some(transform) = object.network_transform {
        show_network_transform(ui, state, id, transform);
    }
    if let Some(canvas) = &object.ui_canvas {
        show_ui_canvas(ui, state, id, canvas);
    }
    for index in 0..object.lite_scripts.len() {
        show_lite_script(ui, state, object, index);
    }
    for index in 0..object.heavy_scripts.len() {
        show_heavy_script(ui, state, object, index);
    }
    ui.separator();
    if !part {
        show_add_component(ui, state, object);
    }
}

/// Value shown when a custom stream distance is turned on, in metres.
const DEFAULT_STREAM_DISTANCE: f32 = 500.0;

fn show_terrain_physics(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    terrain: &engine_scene::TerrainComponent,
) {
    ui.add_enabled_ui(!state.is_playing(), |ui| {
        egui::Grid::new("terrain_physics")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Collides");
                let mut collides = terrain.collides;
                if ui.checkbox(&mut collides, "").changed() {
                    state.edit_scene(|scene| {
                        scene.set_terrain_physics(id, collides, terrain.physics_material.clone())
                    });
                }
                ui.end_row();
                ui.label("Physics Material");
                let mut options = vec!["Default".to_owned()];
                options.extend(state.assets_of_kind(AssetKind::PhysicsMaterial));
                let current = terrain
                    .physics_material
                    .as_ref()
                    .map(|path| path.as_str())
                    .unwrap_or("Default");
                if let Some(chosen) =
                    asset_picker(ui, "terrain_physics_material", current, &options)
                {
                    let material = if chosen == "Default" {
                        Some(None)
                    } else {
                        parse_path(state, &chosen).map(Some)
                    };
                    if let Some(material) = material {
                        state.edit_scene(|scene| {
                            scene.set_terrain_physics(id, terrain.collides, material)
                        });
                    }
                }
                ui.end_row();
                ui.label("Custom Stream Distance")
                    .on_hover_text("Off: rve-player derives it from the LOD and foliage distances");
                let mut custom = terrain.stream_distance.is_some();
                if ui.checkbox(&mut custom, "").changed() {
                    state.edit_scene(|scene| {
                        scene.edit_object(id, None, |object| {
                            if let Some(terrain) = &mut object.terrain {
                                terrain.stream_distance = custom.then_some(DEFAULT_STREAM_DISTANCE);
                            }
                            Ok(())
                        })
                    });
                }
                ui.end_row();
                if let Some(mut distance) = terrain.stream_distance {
                    ui.label("Stream Distance")
                        .on_hover_text("Full chunks are loaded within this distance of the camera");
                    let response = ui.add(
                        egui::DragValue::new(&mut distance)
                            .speed(1.0)
                            .range(1.0..=f32::MAX)
                            .suffix(" m"),
                    );
                    commit(state, id, "terrain_stream_distance", &response, |object| {
                        if let Some(terrain) = &mut object.terrain {
                            terrain.stream_distance = Some(distance);
                        }
                    });
                    ui.end_row();
                }
            });
    });
}

fn show_terrain_chunks(ui: &mut egui::Ui, state: &mut EditorState, object_id: &str) {
    let terrain = state
        .scene
        .as_ref()
        .and_then(|scene| scene.terrain_for_object(object_id))
        .map(|terrain| (terrain.path().to_owned(), terrain.data().clone()));
    let Some((path, data)) = terrain else {
        ui.colored_label(ui.visuals().error_fg_color, "Terrain asset is not loaded");
        return;
    };
    let chunks = &data.desc().chunks;
    ui.separator();
    ui.horizontal(|ui| {
        if let Some(texture) = component_icon(state, ComponentKind::Terrain) {
            let side = ui.spacing().interact_size.y;
            ui.image(egui::load::SizedTexture::new(
                texture,
                egui::Vec2::splat(side),
            ));
        }
        ui.label(format!("Terrain Chunks ({})", chunks.len()));
    });
    ui.horizontal(|ui| {
        ui.add(egui::DragValue::new(&mut state.terrain_chunk_coord[0]).prefix("X "));
        ui.add(egui::DragValue::new(&mut state.terrain_chunk_coord[1]).prefix("Z "));
        let coord = ChunkCoord::new(state.terrain_chunk_coord[0], state.terrain_chunk_coord[1]);
        if ui
            .add_enabled(
                !state.is_playing() && !data.contains(coord),
                egui::Button::new("+").small(),
            )
            .clicked()
        {
            state.edit_scene(|scene| scene.add_terrain_chunk(object_id, coord));
        }
    });
    egui::ScrollArea::vertical().max_height(300.).show_rows(
        ui,
        ui.spacing().interact_size.y,
        chunks.len(),
        |ui, range| {
            for &coord in &chunks[range] {
                ui.horizontal(|ui| {
                    let selected =
                        state.selected_terrain_chunk.as_ref() == Some(&(path.clone(), coord));
                    if ui
                        .selectable_label(selected, format!("({}, {})", coord.x, coord.z))
                        .clicked()
                    {
                        state.selected_terrain_chunk = Some((path.clone(), coord));
                        state.terrain_chunk_coord = [coord.x, coord.z];
                    }
                    if ui
                        .add_enabled(!state.is_playing(), egui::Button::new("×").small())
                        .clicked()
                    {
                        state.edit_scene(|scene| scene.remove_terrain_chunk(object_id, coord));
                        if state.selected_terrain_chunk.as_ref() == Some(&(path.clone(), coord)) {
                            state.selected_terrain_chunk = None;
                        }
                    }
                });
            }
        },
    );
}

#[derive(Clone, Copy, Default)]
struct Mark {
    locked: bool,
    overridden: bool,
}

const PREFAB_LOCKED: &str =
    "Компоненты объекта префаба меняются в самом префабе: Open Prefab или Unpack";
const OVERRIDE_COLOR: egui::Color32 = egui::Color32::from_rgb(110, 170, 255);

fn mark(state: &EditorState, id: &str, field: OverrideField) -> Mark {
    let Some(scene) = &state.scene else {
        return Mark::default();
    };
    Mark {
        locked: scene.origin(id).is_some(),
        overridden: scene.is_overridden(id, &field),
    }
}

fn revert(state: &mut EditorState, id: &str, field: OverrideField) {
    state.edit_scene(|scene| scene.revert_field(id, &field));
}

fn marked_text(text: &str, overridden: bool) -> egui::RichText {
    if overridden {
        egui::RichText::new(text).strong().color(OVERRIDE_COLOR)
    } else {
        egui::RichText::new(text)
    }
}

/// Тег объекта из `[tags]` проекта; пустой тег означает «Untagged».
fn tag_combo(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let names = state
        .project
        .as_ref()
        .map(|project| project.settings.tags.names.clone())
        .unwrap_or_default();
    let id = object.id.as_str();
    let before = object.tag.clone();
    let mut tag = before.clone();
    let selected = if tag.is_empty() {
        "Untagged".to_owned()
    } else {
        tag.clone()
    };
    egui::ComboBox::from_id_salt(("object_tag", id))
        .selected_text(selected)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut tag, String::new(), "Untagged");
            for name in &names {
                ui.selectable_value(&mut tag, name.clone(), name.as_str());
            }
        });
    if tag != before {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.tag = tag;
                Ok(())
            })
        });
    }
}

/// Слой объекта `0..32`; имя берётся из `[layers]` проекта по индексу.
fn layer_combo(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let names = state
        .project
        .as_ref()
        .map(|project| project.settings.layers.names.clone())
        .unwrap_or_default();
    let id = object.id.as_str();
    let before = object.layer;
    let mut layer = before;
    egui::ComboBox::from_id_salt(("object_layer", id))
        .selected_text(layer_label(before, &names))
        .show_ui(ui, |ui| {
            for (index, name) in names.iter().enumerate().take(usize::from(LAYER_COUNT)) {
                if !name.is_empty() {
                    ui.selectable_value(&mut layer, index as u8, name);
                }
            }
        });
    if layer != before {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.layer = layer;
                Ok(())
            })
        });
    }
}

fn layer_label(layer: u8, names: &[String]) -> String {
    match names.get(usize::from(layer)) {
        Some(name) if !name.is_empty() => name.clone(),
        _ => layer.to_string(),
    }
}

fn show_prefab_bar(ui: &mut egui::Ui, state: &mut EditorState, id: &str) {
    let Some(scene) = &state.scene else {
        return;
    };
    let Some(origin) = scene.origin(id) else {
        return;
    };
    let Some(prefab) = scene
        .instance(&origin.instance)
        .map(|instance| instance.prefab.as_str().to_owned())
    else {
        return;
    };
    let has_override = scene.object_override(id).is_some();
    let root_fields = scene
        .instance(id)
        .is_some_and(|instance| instance.name.is_some());
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(format!("Prefab /{prefab}")).color(OVERRIDE_COLOR));
        if ui
            .add_enabled(has_override, egui::Button::new("Apply to Prefab"))
            .on_hover_text("Перенести overrides объекта в файл префаба")
            .clicked()
        {
            state.apply_prompt = Some(id.to_owned());
        }
        if ui
            .add_enabled(has_override || root_fields, egui::Button::new("Revert All"))
            .clicked()
        {
            state.edit_scene(|scene| scene.revert_override(id));
        }
        if ui.button("Open Prefab").clicked() {
            state.action(Action::OpenAsset(prefab.clone()));
        }
    });
    ui.separator();
}

/// Подписи осей X, Y, Z; цвета совпадают с осями гизмо во вьюпорте.
const AXES: [&str; 3] = ["X", "Y", "Z"];

/// Подписи каналов перед числовыми полями цвета.
const CHANNELS: [&str; 4] = ["R ", "G ", "B ", "A "];

/// Три поля X/Y/Z с цветными подписями осей.
fn axis_fields(
    ui: &mut egui::Ui,
    value: &mut [f32; 3],
    speed: f64,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let mut combined = None;
        for ((component, axis), color) in value
            .iter_mut()
            .zip(AXES)
            .zip(super::scene_view::AXIS_COLORS)
        {
            ui.label(egui::RichText::new(axis).strong().color(color));
            let field = egui::DragValue::new(component)
                .speed(speed)
                .range(range.clone())
                .suffix(suffix);
            merge_response(&mut combined, ui.add(field));
        }
        combined.expect("вектор содержит три компонента")
    })
    .inner
}

fn vec3_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut [f32; 3],
    speed: f64,
    suffix: &str,
) -> egui::Response {
    ui.label(label);
    let response = axis_fields(ui, value, speed, f32::MIN..=f32::MAX, suffix);
    ui.end_row();
    response
}

/// Строка локальной позиции в метрах. Каждое поле меняет только свою ось и только на новое
/// значение, поэтому точные части остальных осей не проходят через округление.
fn position_row(ui: &mut egui::Ui, position: &mut ScenePosition) -> egui::Response {
    ui.label("Position");
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let mut combined = None;
            for (axis, color) in super::scene_view::AXIS_COLORS.into_iter().enumerate() {
                ui.label(egui::RichText::new(AXES[axis]).strong().color(color));
                let current = *position;
                let shown = std::cell::RefCell::new(String::new());
                let formatter = ui.style().number_formatter.clone();
                let field = egui::DragValue::from_get_set(|value| {
                    if let Some(value) = value.filter(|value| *value != position.to_meters()[axis])
                    {
                        *position = position.with_axis_meters(axis, value).unwrap_or(*position);
                    }
                    position.to_meters()[axis]
                })
                .speed(0.05)
                .range(f32::MIN..=f32::MAX)
                .custom_formatter(|value, decimals| {
                    let text = if current.needs_parts() {
                        precise_text(current, axis, value, *decimals.start())
                    } else {
                        formatter.format(value, decimals)
                    };
                    shown.borrow_mut().clone_from(&text);
                    text
                })
                // Поле разбирает текст и при потере фокуса: нетронутый текст не меняет значение,
                // хотя показывает его округлённо.
                .custom_parser(|text| {
                    if text == shown.borrow().as_str() {
                        return Some(current.to_meters()[axis]);
                    }
                    parse_meters(text)
                });
                merge_response(&mut combined, ui.add(field));
            }
            combined.expect("вектор содержит три компонента")
        })
        .inner;
    ui.end_row();
    response
}

/// Кратчайшая запись метров, из которой восстанавливаются части оси.
fn precise_text(position: ScenePosition, axis: usize, value: f64, decimals: usize) -> String {
    let target = position.with_axis_meters(axis, value);
    (decimals..=15)
        .map(|decimals| format!("{value:.decimals$}"))
        .find(|text| {
            text.parse()
                .is_ok_and(|meters| position.with_axis_meters(axis, meters) == target)
        })
        .unwrap_or_else(|| value.to_string())
}

/// Разбор числа по правилам egui: пробелы игнорируются, минус может быть типографским.
fn parse_meters(text: &str) -> Option<f64> {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .map(|character| if character == '−' { '-' } else { character })
        .collect::<String>()
        .parse()
        .ok()
}

/// Числовые поля каналов цвета с подписями R, G, B (и A).
fn channel_fields(
    ui: &mut egui::Ui,
    channels: &mut [f32],
    range: std::ops::RangeInclusive<f32>,
    combined: &mut Option<egui::Response>,
) {
    for (channel, prefix) in channels.iter_mut().zip(CHANNELS) {
        let field = egui::DragValue::new(channel)
            .speed(0.01)
            .range(range.clone())
            .prefix(prefix);
        merge_response(combined, ui.add(field));
    }
}

/// Строка цвета: палитра для выбора на глаз и поля для точных значений.
/// Поля не ограничены сверху: свет допускает HDR-значения, которые палитра не показывает.
/// Возвращает признак выбора в палитре и ответ полей.
fn color_row(ui: &mut egui::Ui, label: &str, value: &mut [f32; 3]) -> (bool, egui::Response) {
    ui.label(label);
    let (picked, response) = ui
        .horizontal(|ui| {
            // Палитра получает копию: её преобразование цвета не должно трогать HDR-значения.
            let mut shown = *value;
            let picked = ui
                .color_edit_button_rgb(&mut shown)
                .on_hover_text("Значения выше 1 (HDR) задаются в полях R, G, B")
                .changed();
            if picked {
                *value = shown.map(|channel| channel.max(0.0));
            }
            let mut combined = None;
            channel_fields(ui, value, 0.0..=f32::MAX, &mut combined);
            (picked, combined.expect("цвет содержит три компонента"))
        })
        .inner;
    ui.end_row();
    (picked, response)
}

/// Ширина полосы слайдера: в узкой панели поле значения справа остаётся видимым.
fn slider_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - 70.0).clamp(60.0, 160.0)
}

/// Слайдер для значения с известными границами. Поле справа принимает точный ввод
/// в тех же границах; ответ объединяет полосу и поле, поэтому `finish_edit` видит
/// и конец перетаскивания, и потерю фокуса.
fn slider(ui: &mut egui::Ui, slider: egui::Slider<'_>) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = slider_width(ui);
        ui.add(slider)
    })
    .inner
}

/// Показ значения слайдера с `count` знаками после запятой. В отличие от `Slider::max_decimals`,
/// не округляет само значение: иначе простой показ поля менял бы сцену.
fn decimals(count: usize) -> impl Fn(f64, std::ops::RangeInclusive<usize>) -> String {
    move |value, _| format!("{value:.count$}")
}

/// Строка сетки: метка и слайдер.
fn slider_row(ui: &mut egui::Ui, label: &str, widget: egui::Slider<'_>) -> egui::Response {
    ui.label(label);
    let response = slider(ui, widget);
    ui.end_row();
    response
}

/// Строка сетки с заголовком группы полей компонента.
fn section_row(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).strong());
    ui.end_row();
}

/// Применяет выбор в палитре. Палитра не сообщает об окончании перетаскивания, поэтому
/// её правки объединяются в одну запись истории, пока нажата кнопка мыши.
fn commit_picker(
    state: &mut EditorState,
    ui: &egui::Ui,
    id: &str,
    field: &str,
    picked: bool,
    change: impl FnOnce(&mut SceneObject),
) {
    let key = format!("{id}/{field}-picker");
    if picked {
        state.edit_scene(|scene| {
            scene.edit_object(id, Some(&key), |object| {
                change(object);
                Ok(())
            })
        });
    }
    if !ui.input(|input| input.pointer.any_down())
        && let Some(scene) = &mut state.scene
    {
        scene.end_continuous_edit_for(&key);
    }
}

fn show_transform(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let id = object.id.as_str();
    let field = OverrideField::Transform;
    let menu = component_menu(state, id, ComponentKind::Transform);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Transform",
            icon: component_icon(state, ComponentKind::Transform),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        false,
        |ui| {
            egui::Grid::new("transform").num_columns(2).show(ui, |ui| {
                let mut transform: SceneTransform = object.transform;
                let position = position_row(ui, &mut transform.position);
                let rotation = vec3_row(ui, "Rotation", &mut transform.rotation, 0.5, "°");
                let scale = vec3_row(ui, "Scale", &mut transform.scale, 0.02, "");
                let response = position | rotation | scale;
                if response.changed() {
                    let key = format!("{id}/transform");
                    state.edit_scene(|scene| scene.set_transform(id, transform, Some(&key)));
                }
                finish_edit(state, &response);
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    run_menu_action(state, id, ComponentKind::Transform, action);
}

/// Действие из заголовка компонента.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderAction {
    None,
    Remove,
    Revert,
    Reset,
    Copy,
    Paste,
}

/// Доступные пункты контекстного меню заголовка; Copy доступен всегда.
#[derive(Clone, Copy, Debug)]
struct ComponentMenu {
    reset: bool,
    paste: bool,
}

fn component_menu(state: &EditorState, id: &str, kind: ComponentKind) -> ComponentMenu {
    let object = state.scene.as_ref().and_then(|scene| scene.object(id));
    let locked_lod = kind == ComponentKind::LodGroup
        && state
            .scene
            .as_ref()
            .is_some_and(|scene| scene.is_prefab_part(id));
    ComponentMenu {
        reset: object.is_some_and(|object| Component::reset(object, kind).is_some()),
        paste: state
            .component_clipboard
            .as_ref()
            .is_some_and(|copied| copied.kind() == kind)
            && !locked_lod,
    }
}

/// Выполняет Reset/Copy/Paste; Remove обрабатывает сам компонент.
fn run_menu_action(state: &mut EditorState, id: &str, kind: ComponentKind, action: HeaderAction) {
    let Some(object) = state.scene.as_ref().and_then(|scene| scene.object(id)) else {
        return;
    };
    let component = match action {
        HeaderAction::Copy => {
            state.component_clipboard = Component::read(object, kind);
            return;
        }
        HeaderAction::Reset => Component::reset(object, kind),
        HeaderAction::Paste => state
            .component_clipboard
            .clone()
            .filter(|copied| copied.kind() == kind),
        HeaderAction::None | HeaderAction::Remove | HeaderAction::Revert => None,
    };
    if let Some(mut component) = component {
        // При переносе настроек между персонажами дочерние объекты остаются своими.
        if action == HeaderAction::Paste {
            match &mut component {
                Component::PlayerController(player) => {
                    let Some(target) = &object.player_controller else {
                        return;
                    };
                    player.camera.clone_from(&target.camera);
                    player.profile.model.clone_from(&target.profile.model);
                }
                Component::NpcController(npc) => {
                    let Some(target) = &object.npc_controller else {
                        return;
                    };
                    npc.profile.model.clone_from(&target.profile.model);
                }
                _ => {}
            }
        }
        state.edit_scene(|scene| scene.set_component(id, component));
    }
}

/// Подпись заголовка компонента и иконка перед ней.
#[derive(Clone, Copy)]
struct HeaderTitle<'a> {
    text: &'a str,
    icon: Option<egui::TextureId>,
}

/// Загруженная иконка компонента; без рисунка или до загрузки — `None`.
fn component_icon(state: &EditorState, kind: ComponentKind) -> Option<egui::TextureId> {
    state.icons.get(icons::component_icon(kind))
}

/// Заголовок компонента: иконка (если есть), кнопка удаления и контекстное меню Reset/Copy/Paste по щелчку ПКМ.
fn component_header(
    ui: &mut egui::Ui,
    title: HeaderTitle<'_>,
    salt: impl std::hash::Hash + std::fmt::Debug,
    mark: Mark,
    menu: Option<ComponentMenu>,
    removable: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> HeaderAction {
    let mut action = HeaderAction::None;
    let id = ui.make_persistent_id(("component", title.text, salt));
    egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
        .show_header(ui, |ui| {
            if let Some(texture) = title.icon {
                let size = ui.spacing().interact_size.y;
                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                    texture,
                    egui::vec2(size, size),
                )));
            }
            let label = ui.add(
                egui::Label::new(marked_text(title.text, mark.overridden))
                    .sense(egui::Sense::click()),
            );
            if let Some(menu) = menu
                && let Some(chosen) = super::context_menu::show(&label, || {
                    use super::context_menu::Entry::*;
                    vec![
                        if menu.reset {
                            Item("Reset", HeaderAction::Reset)
                        } else {
                            Disabled("Reset", "Cannot reset this component")
                        },
                        Separator,
                        Item("Copy", HeaderAction::Copy),
                        if menu.paste {
                            Item("Paste", HeaderAction::Paste)
                        } else {
                            Disabled("Paste", "Copy a compatible component first")
                        },
                    ]
                })
            {
                action = chosen;
            }
            if removable {
                let remove = ui
                    .add_enabled(!mark.locked, egui::Button::new("Remove").small())
                    .on_disabled_hover_text(PREFAB_LOCKED)
                    .clicked();
                if remove {
                    action = HeaderAction::Remove;
                }
            }
            if mark.overridden && ui.small_button("Revert").clicked() {
                action = HeaderAction::Revert;
            }
        })
        .body(body);
    action
}

fn show_camera(ui: &mut egui::Ui, state: &mut EditorState, id: &str, camera: &CameraComponent) {
    let field = OverrideField::Camera;
    let menu = component_menu(state, id, ComponentKind::Camera);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Camera",
            icon: component_icon(state, ComponentKind::Camera),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("camera").num_columns(2).show(ui, |ui| {
                ui.label("Settings");
                let mut options = vec!["Default".to_owned()];
                options.extend(state.assets_of_kind(AssetKind::CameraSettings));
                let current = camera
                    .settings
                    .as_ref()
                    .map(|path| path.as_str())
                    .unwrap_or("Default");
                if let Some(chosen) = asset_picker(ui, "camera_settings", current, &options) {
                    let settings = if chosen == "Default" {
                        Some(None)
                    } else {
                        parse_path(state, &chosen).map(Some)
                    };
                    if let Some(settings) = settings {
                        state.edit_scene(|scene| scene.set_camera_settings(id, settings));
                    }
                }
                ui.end_row();
                ui.label("Far").on_hover_text("Far clipping plane. Reset to inherit Camera Settings.");
                ui.horizontal(|ui| {
                    let projection = state.camera_settings_for(id).unwrap_or_default().projection;
                    let mut far = camera.far.unwrap_or(projection.far);
                    let response = ui.add(egui::DragValue::new(&mut far).speed(0.5).range(projection.near.next_up()..=f32::MAX));
                    let reset = camera.far.is_some() && ui.small_button("Reset").clicked();
                    if response.changed() || reset {
                        state.edit_scene(|scene| scene.edit_object(id, (!reset).then_some("camera/far"), |object| {
                            object.camera.as_mut().ok_or("Missing camera")?.far = (!reset).then_some(far);
                            Ok(())
                        }));
                    }
                    finish_edit(state, &response);
                });
                ui.end_row();
                ui.label("Post Process");
                let mut post_options = vec!["Default".to_owned()];
                post_options.extend(state.assets_of_kind(AssetKind::PostProcess));
                let current_post = camera
                    .post_process
                    .as_ref()
                    .map(|path| path.as_str())
                    .unwrap_or("Default");
                if let Some(chosen) =
                    asset_picker(ui, "camera_post_process", current_post, &post_options)
                {
                    let post = if chosen == "Default" {
                        Some(None)
                    } else {
                        parse_path(state, &chosen).map(Some)
                    };
                    if let Some(post) = post {
                        state.edit_scene(|scene| scene.set_camera_post_process(id, post));
                    }
                }
                ui.end_row();
                ui.label("Anti-Aliasing").on_hover_text(
                    "Immediately saves to the assigned .camerasettings asset; TOML comments and formatting are not preserved.",
                );
                if camera.settings.is_some() {
                    let current = state
                        .camera_settings_for(id)
                        .unwrap_or_default()
                        .render
                        .anti_aliasing;
                    let mut anti_aliasing = current;
                    egui::ComboBox::from_id_salt("camera_anti_aliasing")
                        .selected_text(anti_aliasing_label(anti_aliasing))
                        .show_ui(ui, |ui| {
                            for (value, label) in ANTI_ALIASING_OPTIONS {
                                ui.selectable_value(&mut anti_aliasing, value, label);
                            }
                        });
                    if anti_aliasing != current {
                        state.set_camera_anti_aliasing(id, anti_aliasing);
                    }
                } else {
                    ui.label("Assign a .camerasettings asset");
                }
                ui.end_row();
                ui.label("Active");
                let mut active = camera.active;
                let response = ui.checkbox(&mut active, "");
                if response.changed() {
                    state.edit_scene(|scene| scene.set_camera_active(id, active));
                }
                finish_edit(state, &response);
            });
            if let Some(path) = camera.post_process.clone() {
                show_post_process_editor(ui, state, &path);
            }
            show_screen_shaders(ui, state, id, &camera.screen_shaders);
            egui::CollapsingHeader::new("Cursor")
                .id_salt("camera_cursor")
                .default_open(false)
                .show(ui, |ui| {
                    let mut cursor = camera.cursor;
                    let hide = ui
                        .checkbox(&mut cursor.hide_on_start, "Hide on start")
                        .on_hover_text(CAMERA_CURSOR_TIP);
                    let lock = ui
                        .checkbox(&mut cursor.lock_on_start, "Lock on start")
                        .on_hover_text(CAMERA_CURSOR_TIP);
                    if hide.changed() || lock.changed() {
                        state.edit_scene(|scene| scene.set_camera_cursor(id, cursor));
                    }
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_camera(id));
    }
    run_menu_action(state, id, ComponentKind::Camera, action);
}

const CAMERA_CURSOR_TIP: &str = "Действует, если камера активна при старте сцены";

pub(super) const ANTI_ALIASING_OPTIONS: [(AntiAliasing, &str); 5] = [
    (AntiAliasing::Fxaa, "FXAA"),
    (AntiAliasing::None, "None"),
    (AntiAliasing::Taa, "TAA"),
    (AntiAliasing::Fsr, "FSR"),
    (AntiAliasing::Dlss, "DLSS"),
];

pub(super) const fn anti_aliasing_label(value: AntiAliasing) -> &'static str {
    match value {
        AntiAliasing::Fxaa => "FXAA",
        AntiAliasing::None => "None",
        AntiAliasing::Taa => "TAA",
        AntiAliasing::Fsr => "FSR",
        AntiAliasing::Dlss => "DLSS",
    }
}

/// Выбор ресурса из выпадающего списка или перетаскиванием из Project.
pub(super) fn asset_picker(
    ui: &mut egui::Ui,
    salt: &str,
    current: &str,
    options: &[String],
) -> Option<String> {
    let mut chosen = None;
    let response = egui::ComboBox::from_id_salt(salt)
        .selected_text(current)
        .width(ui.available_width().min(220.0))
        .show_ui(ui, |ui| {
            for option in options {
                if ui.selectable_label(option == current, option).clicked() {
                    chosen = Some(option.clone());
                }
            }
        })
        .response;
    if let Some(asset) = response.dnd_release_payload::<AssetDrag>() {
        chosen = Some(asset.0.clone());
    }
    chosen
}

fn parse_path(state: &mut EditorState, path: &str) -> Option<VirtualPath> {
    match VirtualPath::parse(path) {
        Ok(path) => Some(path),
        Err(_) => {
            state
                .log
                .error(format!("{path}: некорректный путь ресурса"));
            None
        }
    }
}

fn show_mesh(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let Some(mesh) = &object.mesh_renderer else {
        return;
    };
    let id = object.id.as_str();
    let models = state.assets_of_kind(AssetKind::Model);
    let mut textures = vec![String::new()];
    textures.extend(state.assets_of_kind(AssetKind::Texture));
    let mut model_choice = None;
    let mut texture_choice = None;
    let material_assets = state.assets_of_kind(AssetKind::Material);
    let part_count = state
        .models
        .get(mesh.model.as_str())
        .map_or(0, |model| model.meshes.len());
    let slot_count = part_count.max(mesh.materials.len());
    let mut slot_choice = None;
    let field = OverrideField::Mesh;
    let menu = component_menu(state, id, ComponentKind::MeshRenderer);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Mesh Renderer",
            icon: component_icon(state, ComponentKind::MeshRenderer),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("mesh").num_columns(2).show(ui, |ui| {
                ui.label("Model");
                model_choice = asset_picker(ui, "mesh_model", mesh.model.as_str(), &models);
                ui.end_row();
                ui.label("Texture");
                let current = mesh.texture.as_ref().map_or("", |texture| texture.as_str());
                texture_choice = asset_picker(ui, "mesh_texture", current, &textures);
                ui.end_row();
            });
            ui.separator();
            ui.label("Materials");
            if slot_count == 0 {
                ui.weak("Part slots appear after the model loads.");
            }
            for index in 0..slot_count {
                ui.horizontal(|ui| {
                    ui.label(format!("Element {index}"));
                    let current = mesh
                        .materials
                        .get(index)
                        .and_then(Option::as_ref)
                        .map_or_else(String::new, |path| path.as_str().to_owned());
                    let mut next = current.clone();
                    egui::ComboBox::from_id_salt(("mesh-material-slot", id, index))
                        .selected_text(if current.is_empty() {
                            "None (Model)"
                        } else {
                            &current
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut next, String::new(), "None (Model)");
                            for path in &material_assets {
                                ui.selectable_value(&mut next, path.clone(), path);
                            }
                        });
                    // Запись только по выбору пользователя: отображение не меняет документ.
                    if next != current {
                        slot_choice = Some((index, next));
                    }
                });
            }
            ui.separator();
            show_assigned_materials(ui, state, id, &mesh.materials, mesh.material.is_some());
        },
    );
    if model_choice.is_some() || texture_choice.is_some() {
        let model_changed = model_choice.is_some();
        let model = model_choice.map_or(Some(mesh.model.clone()), |path| parse_path(state, &path));
        let texture = match texture_choice {
            None => Some(mesh.texture.clone()),
            Some(path) if path.is_empty() => Some(None),
            Some(path) => parse_path(state, &path).map(Some),
        };
        if let (Some(model), Some(texture)) = (model, texture) {
            let changed = state.edit_scene(|scene| scene.set_mesh(id, model, texture));
            if changed.is_some() && model_changed {
                state.pending_frame = Some(id.to_owned());
            }
        }
    }
    if let Some((index, path)) = slot_choice {
        let slot = if path.is_empty() {
            Some(None)
        } else {
            parse_path(state, &path).map(Some)
        };
        if let Some(slot) = slot {
            state.edit_scene(|scene| scene.assign_mesh_material_part(id, index, slot));
        }
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_mesh_renderer(id));
    }
    run_menu_action(state, id, ComponentKind::MeshRenderer, action);
}

/// Общие свойства хранятся исключительно в назначенном .rvemat. Старый override
/// по-прежнему читается рендерером, но удаляется только явной командой с undo сцены.
fn show_assigned_materials(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    materials: &[Option<VirtualPath>],
    legacy_override: bool,
) {
    ui.label("Material Assets");
    if legacy_override {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Legacy override: this object may mask some values of the shared material.",
        );
        if ui.button("Clear legacy override on this object").clicked() {
            state.edit_scene(|scene| scene.set_material(id, None, None));
        }
    }
    let mut any = false;
    for (slot, asset) in materials.iter().enumerate() {
        let Some(asset) = asset else {
            continue;
        };
        any = true;
        let path = asset.as_str();
        egui::CollapsingHeader::new(format!("Element {slot}: {path}"))
            .id_salt((id, slot, path))
            .default_open(true)
            .show(ui, |ui| {
                ui.weak("Edits change this asset for every object that uses it.");
                super::asset_inspector::show_material(ui, state, path);
            });
    }
    if !any {
        ui.weak("Assign a .rvemat above to edit a shared asset. Built-in model materials have no editable asset file.");
    }
}

fn merge_response(combined: &mut Option<egui::Response>, response: egui::Response) {
    *combined = Some(match combined.take() {
        Some(previous) => previous | response,
        None => response,
    });
}

/// Порог уровня `rank` (1.. и отсечение после последнего) по умолчанию: каждый следующий вдвое
/// дальше прежнего.
fn default_lod_threshold(mode: LodMode, rank: usize) -> f32 {
    let step = (1 << (rank - 1)) as f32;
    match mode {
        LodMode::Distance => 10.0 * step,
        LodMode::ScreenSize => 0.5 / step,
    }
}

fn lod_mode_label(mode: LodMode) -> &'static str {
    match mode {
        LodMode::Distance => "Distance",
        LodMode::ScreenSize => "Screen Size",
    }
}

/// Порог уровня для режима `mode`.
fn lod_threshold(level: &mut LodLevel, mode: LodMode) -> &mut Option<f32> {
    match mode {
        LodMode::Distance => &mut level.distance,
        LodMode::ScreenSize => &mut level.screen_size,
    }
}

/// Порог отсечения группы для её режима.
fn lod_cull_threshold(group: &mut LodGroup) -> &mut Option<f32> {
    match group.mode {
        LodMode::Distance => &mut group.cull_distance,
        LodMode::ScreenSize => &mut group.cull_screen_size,
    }
}

/// Порог, вдвое более дальний, чем у последнего уровня.
fn next_lod_threshold(group: &mut LodGroup) -> f32 {
    let mode = group.mode;
    let last = group
        .levels
        .last_mut()
        .and_then(|level| *lod_threshold(level, mode));
    match (last, mode) {
        (Some(last), LodMode::Distance) => last * 2.0,
        (Some(last), LodMode::ScreenSize) => last * 0.5,
        (None, _) => default_lod_threshold(mode, 1),
    }
}

/// Меняет режим группы. Пороги разных режимов не переводятся друг в друга без размера модели,
/// поэтому уровни и включённое отсечение получают значения по умолчанию.
fn set_lod_mode(group: &mut LodGroup, mode: LodMode) {
    let culled = lod_cull_threshold(group).take().is_some();
    let old = std::mem::replace(&mut group.mode, mode);
    for (index, level) in group.levels.iter_mut().enumerate() {
        *lod_threshold(level, old) = None;
        *lod_threshold(level, mode) = Some(default_lod_threshold(mode, index + 1));
    }
    *lod_cull_threshold(group) =
        culled.then(|| default_lod_threshold(mode, group.levels.len() + 1));
}

/// Поле порога LOD в единицах режима.
fn lod_threshold_field(ui: &mut egui::Ui, mode: LodMode, value: &mut f32) -> egui::Response {
    ui.add(match mode {
        LodMode::Distance => egui::DragValue::new(value).speed(0.1).suffix(" m"),
        LodMode::ScreenSize => egui::DragValue::new(value).speed(0.005).max_decimals(4),
    })
}

fn show_lod_group(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let Some(mut group) = object.lod_group.clone() else {
        return;
    };
    let original = group.clone();
    let id = object.id.as_str();
    let base_model = object
        .mesh_renderer
        .as_ref()
        .expect("LOD Group requires Mesh Renderer")
        .model
        .as_str()
        .to_owned();
    let models = state.assets_of_kind(AssetKind::Model);
    let mut textures = vec![String::new()];
    textures.extend(state.assets_of_kind(AssetKind::Texture));
    let mut asset_changed = false;
    let mut structure_changed = false;
    let mut response = None;
    let locked = state
        .scene
        .as_ref()
        .is_some_and(|scene| scene.is_prefab_part(id));
    let menu = component_menu(state, id, ComponentKind::LodGroup);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "LOD Group",
            icon: component_icon(state, ComponentKind::LodGroup),
        },
        id,
        Mark {
            locked,
            overridden: false,
        },
        Some(menu),
        true,
        |ui| {
            ui.add_enabled_ui(!locked, |ui| {
                let mut mode = group.mode;
                ui.horizontal(|ui| {
                    ui.label("Mode");
                    egui::ComboBox::from_id_salt("lod_mode")
                        .selected_text(lod_mode_label(mode))
                        .show_ui(ui, |ui| {
                            for option in [LodMode::Distance, LodMode::ScreenSize] {
                                ui.selectable_value(&mut mode, option, lod_mode_label(option));
                            }
                        });
                });
                if mode != group.mode {
                    set_lod_mode(&mut group, mode);
                    structure_changed = true;
                }
                let can_remove_level = group.levels.len() > 1;
                let mut remove_level = None;
                for (index, level) in group.levels.iter_mut().enumerate() {
                    ui.push_id(("lod_level", index), |ui| {
                        ui.label(format!("LOD {}", index + 1));
                        egui::Grid::new("lod_level_fields")
                            .num_columns(2)
                            .show(ui, |ui| {
                                ui.label("Model");
                                let current = level.model.strip_prefix('/').unwrap_or(&level.model);
                                if let Some(choice) =
                                    asset_picker(ui, "lod_model", current, &models)
                                    && choice != current
                                    && let Some(path) = parse_path(state, &choice)
                                {
                                    level.model = path.as_str().to_owned();
                                    asset_changed = true;
                                }
                                ui.end_row();

                                ui.label("Texture");
                                let current = level
                                    .texture
                                    .as_deref()
                                    .map(|path| path.strip_prefix('/').unwrap_or(path))
                                    .unwrap_or("");
                                if let Some(choice) =
                                    asset_picker(ui, "lod_texture", current, &textures)
                                    && choice != current
                                {
                                    level.texture = if choice.is_empty() {
                                        None
                                    } else {
                                        parse_path(state, &choice)
                                            .map(|path| path.as_str().to_owned())
                                    };
                                    asset_changed = true;
                                }
                                ui.end_row();

                                if let Some(value) = lod_threshold(level, mode) {
                                    ui.label(lod_mode_label(mode));
                                    let field = lod_threshold_field(ui, mode, value);
                                    merge_response(&mut response, field);
                                    ui.end_row();
                                }
                            });
                        let remove =
                            ui.add_enabled(can_remove_level, egui::Button::new("Remove Level"));
                        if remove.clicked() {
                            remove_level = Some(index);
                        }
                        ui.separator();
                    });
                }
                if let Some(index) = remove_level {
                    group.levels.remove(index);
                    structure_changed = true;
                }

                let add = ui.add_enabled(
                    group.levels.len() < MAX_LOD_LEVELS,
                    egui::Button::new("Add Level"),
                );
                if add.clicked() {
                    let threshold = next_lod_threshold(&mut group);
                    let mut level = LodLevel {
                        model: base_model.clone(),
                        ..LodLevel::default()
                    };
                    *lod_threshold(&mut level, mode) = Some(threshold);
                    group.levels.push(level);
                    structure_changed = true;
                }

                ui.separator();
                let next_threshold = next_lod_threshold(&mut group);
                let cull = lod_cull_threshold(&mut group);
                let mut cull_enabled = cull.is_some();
                egui::Grid::new("lod_cull_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label(match mode {
                            LodMode::Distance => "Cull Distance",
                            LodMode::ScreenSize => "Cull Screen Size",
                        });
                        let toggle = ui.checkbox(&mut cull_enabled, "");
                        if toggle.changed() {
                            *cull = cull_enabled.then_some(next_threshold);
                        }
                        merge_response(&mut response, toggle);
                        ui.end_row();
                        if let Some(value) = cull {
                            ui.label(lod_mode_label(mode));
                            let field = lod_threshold_field(ui, mode, value);
                            merge_response(&mut response, field);
                            ui.end_row();
                        }
                    });
            });
        },
    );
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.set_lod_group(id, None));
        return;
    }
    if action != HeaderAction::None {
        run_menu_action(state, id, ComponentKind::LodGroup, action);
        return;
    }
    if group != original {
        if asset_changed || structure_changed {
            state.edit_scene(|scene| scene.set_lod_group(id, Some(group)));
            if let Some(scene) = &mut state.scene {
                scene.end_continuous_edit();
            }
        } else if let Some(response) = &response {
            commit(state, id, "lod_group", response, |object| {
                object.lod_group = Some(group);
            });
        }
    } else if let Some(response) = &response {
        finish_edit(state, response);
    }
}

fn show_light(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let Some(light) = object.directional_light else {
        return;
    };
    let id = object.id.as_str();
    let field = OverrideField::Light;
    let menu = component_menu(state, id, ComponentKind::DirectionalLight);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Directional Light",
            icon: component_icon(state, ComponentKind::DirectionalLight),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("light").num_columns(2).show(ui, |ui| {
                let mut value = light;
                let (color_picked, color) = color_row(ui, "Color", &mut value.color);
                let (ambient_picked, ambient) = color_row(ui, "Ambient", &mut value.ambient);
                ui.label("Shadows");
                let shadows = ui.checkbox(&mut value.shadows, "");
                ui.end_row();
                ui.label("Shadow Distance");
                let mut distance = value.shadow_distance;
                let distance_response = ui.add(
                    egui::DragValue::new(&mut distance)
                        .speed(0.1)
                        .range(0.01..=f32::MAX)
                        .suffix(" m"),
                );
                value.shadow_distance = if distance.is_finite() {
                    distance.max(0.01)
                } else {
                    100.0
                };
                ui.end_row();
                ui.label("Shadow Cascades");
                let mut cascades = value.shadow_cascades;
                let cascades_response = slider(ui, egui::Slider::new(&mut cascades, 1..=4));
                value.shadow_cascades = cascades;
                ui.end_row();
                let response = color | ambient | shadows | distance_response | cascades_response;
                let picked = color_picked || ambient_picked;
                commit_picker(state, ui, id, "light", picked, |object| {
                    object.directional_light = Some(value);
                });
                if !picked {
                    commit(state, id, "light", &response, |object| {
                        object.directional_light = Some(value);
                    });
                }
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.directional_light = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::DirectionalLight, action);
}

fn show_decal(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    mut value: engine_scene::DecalComponent,
) {
    let kind = ComponentKind::Decal;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Decal",
            icon: component_icon(state, kind),
        },
        id,
        mark(state, id, OverrideField::Decal),
        Some(component_menu(state, id, kind)),
        true,
        |ui| {
            egui::Grid::new("decal").num_columns(2).show(ui, |ui| {
                ui.label("Material");
                let previous = value.material.clone();
                egui::ComboBox::from_id_salt(("decal_material", id))
                    .selected_text(previous.as_str())
                    .show_ui(ui, |ui| {
                        for path in state.materials.decal_paths() {
                            let label = path.as_str().to_owned();
                            ui.selectable_value(&mut value.material, path, label);
                        }
                    });
                ui.end_row();
                if previous != value.material {
                    state.edit_scene(|scene| {
                        scene.set_component(id, Component::Decal(value.clone()))
                    });
                }
                let size = size_row(ui, "Size", &mut value.size);
                commit(state, id, "decal_size", &size, |o| {
                    o.decal = Some(value.clone())
                });
                ui.label("Order");
                let order = ui.add(egui::DragValue::new(&mut value.order));
                ui.end_row();
                commit(state, id, "decal_order", &order, |o| {
                    o.decal = Some(value.clone())
                });
                ui.label("Receiver layers");
                let names = state
                    .project
                    .as_ref()
                    .map(|p| p.settings.layers.names.as_slice())
                    .unwrap_or_default();
                let mask = value.layer_mask;
                ui.menu_button(format!("{} of 32", mask.count_ones()), |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("All").clicked() {
                            value.layer_mask = u32::MAX;
                        }
                        if ui.button("None").clicked() {
                            value.layer_mask = 0;
                        }
                    });
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for layer in 0..32_u8 {
                                let mut included = value.layer_mask & (1 << layer) != 0;
                                if ui
                                    .checkbox(&mut included, layer_label(layer, names))
                                    .changed()
                                {
                                    value.layer_mask ^= 1 << layer;
                                }
                            }
                        });
                });
                ui.end_row();
                if mask != value.layer_mask {
                    state.edit_scene(|scene| scene.set_component(id, Component::Decal(value)));
                }
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, OverrideField::Decal);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |o| {
                o.decal = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, kind, action);
}

fn show_reflection_probe(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    probe: engine_scene::ReflectionProbeComponent,
) {
    let field = OverrideField::ReflectionProbe;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Reflection Probe",
            icon: component_icon(state, ComponentKind::ReflectionProbe),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::ReflectionProbe)),
        true,
        |ui| {
            egui::Grid::new("reflection_probe")
                .num_columns(2)
                .show(ui, |ui| {
                    use engine_scene::ReflectionProbeComponent::{Box, Sphere};
                    let sphere = matches!(probe, Sphere { .. });
                    choice_row(
                        ui,
                        state,
                        id,
                        "Shape",
                        sphere,
                        &[(false, "Box"), (true, "Sphere")],
                        |object, _| {
                            object.reflection_probe = Some(match probe {
                                Box {
                                    size,
                                    blend_distance,
                                } => Sphere {
                                    radius: size.into_iter().fold(f32::MAX, f32::min) * 0.5,
                                    blend_distance,
                                },
                                Sphere {
                                    radius,
                                    blend_distance,
                                } => Box {
                                    size: [radius * 2.; 3],
                                    blend_distance,
                                },
                            });
                        },
                    );
                    let mut value = probe;
                    let (size, blend) = match &mut value {
                        Box {
                            size,
                            blend_distance,
                        } => (size_row(ui, "Size", size), blend_distance),
                        Sphere {
                            radius,
                            blend_distance,
                        } => (
                            drag_row(
                                ui,
                                "Radius",
                                radius,
                                0.02,
                                f32::MIN_POSITIVE..=f32::MAX,
                                " m",
                            ),
                            blend_distance,
                        ),
                    };
                    let response =
                        size | drag_row(ui, "Blend (world)", blend, 0.02, 0.0..=f32::MAX, " m");
                    commit(state, id, "reflection_probe", &response, |object| {
                        object.reflection_probe = Some(value)
                    });
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.reflection_probe = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::ReflectionProbe, action);
}

fn show_point_light(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    light: PointLightComponent,
) {
    let field = OverrideField::PointLight;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Point Light",
            icon: component_icon(state, ComponentKind::PointLight),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::PointLight)),
        true,
        |ui| {
            egui::Grid::new("point_light")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = light;
                    let (picked, color) = color_row(ui, "Color", &mut value.color);
                    ui.label("Intensity");
                    let intensity = ui.add(
                        egui::DragValue::new(&mut value.intensity)
                            .speed(0.05)
                            .range(0.0..=f32::MAX),
                    );
                    ui.end_row();
                    ui.label("Range");
                    let range = ui.add(
                        egui::DragValue::new(&mut value.range)
                            .speed(0.05)
                            .range(f32::MIN_POSITIVE..=f32::MAX)
                            .suffix(" m"),
                    );
                    ui.end_row();
                    ui.label("Shadows");
                    let shadows = ui.checkbox(&mut value.shadows, "");
                    ui.end_row();
                    let response = color | intensity | range | shadows;
                    commit_picker(state, ui, id, "point_light", picked, |object| {
                        object.point_light = Some(value);
                    });
                    if !picked {
                        commit(state, id, "point_light", &response, |object| {
                            object.point_light = Some(value);
                        });
                    }
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.point_light = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::PointLight, action);
}

/// Секция аниматора: поля компонента, клипы из FBX и glTF и одномерные blend tree.
///
/// Каждое изменение идёт через `commit`, поэтому правки попадают в историю и откатываются
/// при ошибке валидации, как у остальных компонентов.
fn show_animator(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    animator: &engine_scene::AnimatorComponent,
) {
    let field = OverrideField::Animator;
    // Клип из поля Add clip объявляется в [[assets]] сцены через set_component, а не правкой.
    let mut added_clip = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Animator",
            icon: component_icon(state, ComponentKind::Animator),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::Animator)),
        true,
        |ui| {
            let mut value = animator.clone();
            let mut response = ui.checkbox(&mut value.inherit_pose, "Inherit parent pose")
                .on_hover_text("Requires a direct parent with its own animator. Leave playback settings at their defaults.");
            if value.inherit_pose {
                ui.label("Control playback and bone corrections on the parent.");
                commit(state, id, "animator", &response, |object| {
                    object.animator = Some(value.clone());
                });
                return;
            }
            egui::Grid::new("animator").num_columns(2).show(ui, |ui| {
                ui.label("Default motion");
                let mut motion = value.default_motion.clone().unwrap_or_default();
                let edit = ui.text_edit_singleline(&mut motion);
                if edit.changed() {
                    value.default_motion = (!motion.is_empty()).then_some(motion);
                }
                response |= edit;
                ui.end_row();

                ui.label("Play on start");
                response |= ui.checkbox(&mut value.play_on_start, "");
                ui.end_row();

                ui.label("Loop");
                response |= ui.checkbox(&mut value.looping, "");
                ui.end_row();

                ui.label("Speed");
                response |= ui.add(
                    egui::DragValue::new(&mut value.speed)
                        .speed(0.01)
                        .range(0.0..=f32::MAX),
                );
                ui.end_row();
            });

            ui.separator();
            ui.label("Clips");
            let mut remove_clip = None;
            for (index, clip) in value.clips.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(format!("/{}", clip.as_str()));
                    if ui.small_button("×").clicked() {
                        remove_clip = Some(index);
                    }
                });
            }
            if let Some(index) = remove_clip {
                value.clips.remove(index);
                response.mark_changed();
            }
            let input_id = ui.make_persistent_id(("animator_clip_input", id));
            let mut input =
                ui.data_mut(|data| data.get_temp::<String>(input_id).unwrap_or_default());
            ui.horizontal(|ui| {
                ui.text_edit_singleline(&mut input);
                if ui.button("Add clip").clicked() && !input.is_empty() {
                    if let Ok(clip) = VirtualPath::parse(input.trim_start_matches('/')) {
                        added_clip = Some(clip);
                        input.clear();
                    } else {
                        state
                            .log
                            .error(format!("{input}: некорректный путь ресурса"));
                    }
                }
            });
            ui.data_mut(|data| data.insert_temp(input_id, input));

            ui.separator();
            ui.label("Markers");
            ui.horizontal(|ui| {
                ui.label("Marker min weight");
                response |= slider(
                    ui,
                    egui::Slider::new(&mut value.marker_min_weight, 0.0..=1.0),
                );
            });
            let mut remove_marker = None;
            for (marker_index, marker) in value.markers.iter_mut().enumerate() {
                ui.push_id(("animation_marker", marker_index), |ui| {
                    egui::Grid::new("animation_marker_fields")
                        .num_columns(2)
                        .show(ui, |ui| {
                            ui.label("Clip");
                            response |= ui.text_edit_singleline(&mut marker.clip);
                            ui.end_row();
                            ui.label("Name");
                            response |= ui.text_edit_singleline(&mut marker.name);
                            ui.end_row();
                            ui.label("Time");
                            ui.horizontal(|ui| {
                                response |= ui.add(
                                    egui::DragValue::new(&mut marker.time)
                                        .speed(0.01)
                                        .range(0.0..=f32::MAX),
                                );
                                if ui.small_button("×").clicked() {
                                    remove_marker = Some(marker_index);
                                }
                            });
                            ui.end_row();
                        });
                });
            }
            if let Some(index) = remove_marker {
                value.markers.remove(index);
                response.mark_changed();
            }
            if ui.button("Add marker").clicked() {
                let marker = new_animation_marker(&value);
                value.markers.push(marker);
                response.mark_changed();
            }

            ui.separator();
            ui.label("Blend trees");
            let mut remove_tree = None;
            for (tree_index, tree) in value.blend_trees.iter_mut().enumerate() {
                ui.push_id(("blend_tree", tree_index), |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        response |= ui.text_edit_singleline(&mut tree.name);
                        ui.label("Parameter");
                        response |= ui.text_edit_singleline(&mut tree.parameter);
                        if ui.small_button("Remove tree").clicked() {
                            remove_tree = Some(tree_index);
                        }
                    });
                    let mut remove_point = None;
                    for (point_index, point) in tree.points.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label("Clip");
                            response |= ui.text_edit_singleline(&mut point.clip);
                            response |=
                                ui.add(egui::DragValue::new(&mut point.threshold).speed(0.01));
                            if ui.small_button("×").clicked() {
                                remove_point = Some(point_index);
                            }
                        });
                    }
                    if let Some(index) = remove_point {
                        tree.points.remove(index);
                        response.mark_changed();
                    }
                    if ui.small_button("Add point").clicked() {
                        tree.points.push(engine_scene::BlendTreePoint {
                            clip: String::new(),
                            threshold: 0.0,
                        });
                        response.mark_changed();
                    }
                });
            }
            if let Some(index) = remove_tree {
                value.blend_trees.remove(index);
                response.mark_changed();
            }
            if ui.button("Add blend tree").clicked() {
                value.blend_trees.push(engine_scene::BlendTree {
                    name: format!("tree{}", value.blend_trees.len() + 1),
                    parameter: "speed".to_owned(),
                    points: Vec::new(),
                });
                response.mark_changed();
            }

            ui.separator();
            ui.label("Motion matching");
            let mut remove_matching = None;
            for (matching_index, matching) in value.matching.iter_mut().enumerate() {
                ui.push_id(("motion_matching", matching_index), |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        response |= ui.text_edit_singleline(&mut matching.name);
                        if ui.small_button("Remove matching").clicked() {
                            remove_matching = Some(matching_index);
                        }
                    });
                    show_motion_matching(ui, matching, &mut response);
                });
            }
            if let Some(index) = remove_matching {
                value.matching.remove(index);
                response.mark_changed();
            }
            if ui.button("Add motion matching").clicked() {
                let matching = new_motion_matching(&value);
                value.matching.push(matching);
                response.mark_changed();
            }

            if !state.is_playing() {
                ui.separator();
                show_animation_preview(ui, state, id, &value.blend_trees);
            }

            commit(state, id, "animator", &response, |object| {
                object.animator = Some(value.clone());
            });
        },
    );
    if let Some(clip) = added_clip {
        let mut next = animator.clone();
        next.clips.push(clip);
        state.edit_scene(|scene| scene.set_component(id, Component::Animator(next)));
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_animator(id));
    }
    run_menu_action(state, id, ComponentKind::Animator, action);
}

/// Настройки, кости и клипы одного движения motion matching.
fn show_motion_matching(
    ui: &mut egui::Ui,
    matching: &mut engine_scene::MotionMatching,
    response: &mut egui::Response,
) {
    egui::Grid::new("motion_matching_fields")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Search interval");
            *response |= ui.add(
                egui::DragValue::new(&mut matching.search_interval)
                    .speed(0.005)
                    .range(0.001..=f32::MAX)
                    .suffix(" s"),
            );
            ui.end_row();
            ui.label("Blend time");
            *response |= ui.add(
                egui::DragValue::new(&mut matching.blend_time)
                    .speed(0.005)
                    .range(0.0..=f32::MAX)
                    .suffix(" s"),
            );
            ui.end_row();
            for (label, weight) in [
                ("Pose weight", &mut matching.pose_weight),
                ("Velocity weight", &mut matching.velocity_weight),
                ("Trajectory weight", &mut matching.trajectory_weight),
            ] {
                ui.label(label);
                *response |= ui.add(
                    egui::DragValue::new(weight)
                        .speed(0.01)
                        .range(0.0..=f32::MAX),
                );
                ui.end_row();
            }
        });
    ui.label("Bones");
    let mut remove_bone = None;
    for (bone_index, bone) in matching.bones.iter_mut().enumerate() {
        ui.push_id(("matching_bone", bone_index), |ui| {
            ui.horizontal(|ui| {
                *response |= ui.text_edit_singleline(bone);
                if ui.small_button("×").clicked() {
                    remove_bone = Some(bone_index);
                }
            });
        });
    }
    if let Some(index) = remove_bone {
        matching.bones.remove(index);
        response.mark_changed();
    }
    if ui.small_button("Add bone").clicked() {
        matching.bones.push("bone".to_owned());
        response.mark_changed();
    }
    ui.label("Clips");
    let mut remove_clip = None;
    for (clip_index, clip) in matching.clips.iter_mut().enumerate() {
        ui.push_id(("matching_clip", clip_index), |ui| {
            egui::Grid::new("matching_clip_fields")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Clip");
                    ui.horizontal(|ui| {
                        *response |= ui.text_edit_singleline(&mut clip.clip);
                        if ui.small_button("×").clicked() {
                            remove_clip = Some(clip_index);
                        }
                    });
                    ui.end_row();
                    *response |= vec3_row(ui, "Velocity", &mut clip.velocity, 0.01, " m/s");
                    ui.label("Tag");
                    *response |= ui.text_edit_singleline(&mut clip.tag);
                    ui.end_row();
                    ui.label("Loop");
                    *response |= ui.checkbox(&mut clip.looping, "");
                    ui.end_row();
                });
        });
    }
    if let Some(index) = remove_clip {
        matching.clips.remove(index);
        response.mark_changed();
    }
    if ui.small_button("Add matching clip").clicked() {
        let clip = matching
            .clips
            .last()
            .map_or_else(|| "clip".to_owned(), |clip| clip.clip.clone());
        matching.clips.push(engine_scene::MatchingClip {
            clip,
            velocity: [0.0; 3],
            tag: String::new(),
            looping: true,
        });
        response.mark_changed();
    }
}

/// Новое движение motion matching: первое свободное имя и одна запись с первым клипом
/// компонента, чтобы правка сразу проходила проверку сцены.
fn new_motion_matching(animator: &engine_scene::AnimatorComponent) -> engine_scene::MotionMatching {
    let mut index = 1;
    let name = loop {
        let name = format!("matching{index}");
        let taken = animator.matching.iter().any(|other| other.name == name)
            || animator.blend_trees.iter().any(|tree| tree.name == name);
        if !taken {
            break name;
        }
        index += 1;
    };
    let clip = animator
        .clips
        .first()
        .map(|clip| engine_scene::animation::clip_stem(clip).to_owned())
        .unwrap_or_else(|| "clip".to_owned());
    engine_scene::MotionMatching {
        clips: vec![engine_scene::MatchingClip {
            clip,
            velocity: [0.0; 3],
            tag: String::new(),
            looping: true,
        }],
        ..engine_scene::MotionMatching::new(name)
    }
}

fn new_animation_marker(animator: &engine_scene::AnimatorComponent) -> AnimationMarker {
    let clip = animator
        .default_motion
        .as_deref()
        .and_then(|motion| {
            animator
                .blend_trees
                .iter()
                .find(|tree| tree.name == motion)
                .map(|tree| tree.points.first().map(|point| point.clip.clone()))
                .unwrap_or_else(|| Some(motion.to_owned()))
        })
        .or_else(|| {
            animator
                .clips
                .first()
                .map(|clip| engine_scene::animation::clip_stem(clip).to_owned())
        })
        .unwrap_or_else(|| "clip".to_owned());
    let mut index = 1;
    let name = loop {
        let name = format!("marker{index}");
        if !animator.markers.iter().any(|marker| marker.name == name) {
            break name;
        }
        index += 1;
    };
    AnimationMarker {
        clip,
        name,
        time: 0.0,
    }
}

/// Превью аниматора выбранного объекта: проигрывание, выбор движения, перемотка и параметры
/// blend tree. Меняет только настройки превью и не попадает в документ и историю.
fn show_animation_preview(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    blend_trees: &[engine_scene::BlendTree],
) {
    ui.label("Preview");
    if state.animation_status.object.as_deref() != Some(id) {
        // Кадр ещё не пересчитал превью для выбранного объекта.
        return;
    }
    let motions = state.animation_status.motions.clone();
    let (duration, time) = (state.animation_status.duration, state.animation_status.time);
    ui.horizontal(|ui| {
        let label = if state.animation_preview.playing {
            "Pause"
        } else {
            "Play"
        };
        if ui.button(label).clicked() {
            state.animation_preview.playing = !state.animation_preview.playing;
        }
        let selected_text = state
            .animation_preview
            .motion
            .clone()
            .unwrap_or_else(|| "Bind pose".to_owned());
        egui::ComboBox::from_id_salt(("animation_preview_motion", id))
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.animation_preview.motion.is_none(), "Bind pose")
                    .clicked()
                {
                    state.animation_preview.motion = None;
                }
                for motion in &motions {
                    let current = state.animation_preview.motion.as_deref() == Some(motion);
                    if ui.selectable_label(current, motion).clicked() {
                        state.animation_preview.motion = Some(motion.clone());
                    }
                }
            });
    });
    if state.animation_preview.motion.is_some() && duration > 0.0 {
        let mut scrub = time;
        let response = ui.add(
            egui::Slider::new(&mut scrub, 0.0..=duration)
                .text("Time")
                .suffix(" s"),
        );
        if response.changed() {
            state.animation_preview.seek = Some(scrub);
        }
    }
    let parameters: std::collections::BTreeSet<&str> = blend_trees
        .iter()
        .map(|tree| tree.parameter.as_str())
        .collect();
    for name in parameters {
        let mut value = state
            .animation_preview
            .parameters
            .get(name)
            .copied()
            .unwrap_or(0.0);
        ui.horizontal(|ui| {
            ui.label(name);
            if ui
                .add(egui::DragValue::new(&mut value).speed(0.01))
                .changed()
            {
                state
                    .animation_preview
                    .parameters
                    .insert(name.to_owned(), value);
            }
        });
    }
}

fn show_audio_source(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    audio: &AudioSourceComponent,
) {
    let field = OverrideField::AudioSource;
    let clips = state.assets_of_kind(AssetKind::Audio);
    let event_asset = audio_source_settings_overridden_by_event(audio.clip.as_str());
    let event = if event_asset {
        state.project.as_ref().map_or_else(
            || Err("проект не открыт".to_owned()),
            |project| project.sound_event(audio.clip.as_str()),
        )
    } else {
        Ok(None)
    };
    let mut clip_choice = None;
    let mut selection_changed = false;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Audio Source",
            icon: component_icon(state, ComponentKind::AudioSource),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::AudioSource)),
        true,
        |ui| {
            egui::Grid::new("audio_source")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = audio.clone();
                    ui.label("Clip");
                    clip_choice = asset_picker(ui, "audio_clip", audio.clip.as_str(), &clips);
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Group"));
                    let group = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            egui::ComboBox::from_id_salt("audio_group")
                                .selected_text(audio_group_label(value.group))
                                .show_ui(ui, |ui| {
                                    for option in [
                                        AudioGroup::Music,
                                        AudioGroup::Effects,
                                        AudioGroup::Ambient,
                                    ] {
                                        ui.selectable_value(
                                            &mut value.group,
                                            option,
                                            audio_group_label(option),
                                        );
                                    }
                                })
                                .response
                        })
                        .inner;
                    selection_changed |= value.group != audio.group;
                    ui.end_row();
                    let volume = slider_row(
                        ui,
                        "Volume",
                        egui::Slider::new(&mut value.volume, 0.0..=engine_scene::MAX_AUDIO_VOLUME),
                    );
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Pitch"));
                    let pitch = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            slider(
                                ui,
                                egui::Slider::new(
                                    &mut value.pitch,
                                    0.01..=engine_scene::MAX_AUDIO_PITCH,
                                ),
                            )
                        })
                        .inner;
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Loop"));
                    let looping = ui
                        .add_enabled_ui(!event_asset, |ui| ui.checkbox(&mut value.looping, ""))
                        .inner;
                    ui.end_row();
                    ui.label("Play on start");
                    let play_on_start = ui.checkbox(&mut value.play_on_start, "");
                    ui.end_row();
                    let fade_in = slider_row(
                        ui,
                        "Fade in",
                        egui::Slider::new(&mut value.fade_in, 0.0..=engine_scene::MAX_AUDIO_FADE)
                            .logarithmic(true)
                            .custom_formatter(decimals(2))
                            .suffix(" s"),
                    );
                    ui.add_enabled_ui(!event_asset, |ui| {
                        ui.label("Stream").on_hover_text(
                            "Декодировать клип по частям при воспроизведении: длинная музыка не \
                             держится в памяти целиком",
                        )
                    });
                    let stream = ui
                        .add_enabled_ui(!event_asset, |ui| ui.checkbox(&mut value.stream, ""))
                        .inner;
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Force mono"));
                    let force_mono = ui
                        .add_enabled_ui(!event_asset, |ui| ui.checkbox(&mut value.force_mono, ""))
                        .inner;
                    ui.end_row();

                    section_row(ui, "3D Sound");
                    ui.add_enabled_ui(!event_asset, |ui| {
                        ui.label("Spatial blend")
                            .on_hover_text("0 — звук без позиции (2D), 1 — полностью 3D")
                    });
                    let spatial = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            slider(ui, egui::Slider::new(&mut value.spatial_blend, 0.0..=1.0))
                        })
                        .inner;
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Rolloff"));
                    let rolloff = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            egui::ComboBox::from_id_salt(("audio_rolloff", id))
                                .selected_text(audio_rolloff_label(value.rolloff))
                                .show_ui(ui, |ui| {
                                    for option in [AudioRolloff::Inverse, AudioRolloff::Linear] {
                                        ui.selectable_value(
                                            &mut value.rolloff,
                                            option,
                                            audio_rolloff_label(option),
                                        );
                                    }
                                })
                                .response
                        })
                        .inner;
                    selection_changed |= value.rolloff != audio.rolloff;
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Min distance"));
                    let min = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut value.min_distance)
                                    .speed(0.05)
                                    .range(f32::MIN_POSITIVE..=f32::MAX)
                                    .suffix(" m"),
                            )
                        })
                        .inner;
                    ui.end_row();
                    ui.add_enabled_ui(!event_asset, |ui| ui.label("Max distance"));
                    let max = ui
                        .add_enabled_ui(!event_asset, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut value.max_distance)
                                    .speed(0.05)
                                    .range(f32::MIN_POSITIVE..=f32::MAX)
                                    .suffix(" m"),
                            )
                        })
                        .inner;
                    ui.end_row();
                    let response = group
                        | volume
                        | looping
                        | play_on_start
                        | spatial
                        | rolloff
                        | pitch
                        | force_mono
                        | stream
                        | fade_in
                        | min
                        | max;
                    if selection_changed {
                        state.edit_scene(|scene| {
                            scene.set_component(id, Component::AudioSource(value))
                        });
                    } else {
                        commit(state, id, "audio_source", &response, |object| {
                            object.audio_source = Some(value.clone());
                        });
                    }
                });
        },
    );
    if let Ok(Some(event)) = &event {
        let mut value = audio.clone();
        let mut params_response = None;
        ui.collapsing("Event parameters", |ui| {
            egui::Grid::new(("audio_event_parameters", id))
                .num_columns(2)
                .show(ui, |ui| {
                    for (name, parameter) in &event.parameters {
                        ui.label(format!(
                            "{name} ({:.3}..={:.3}, default {:.3})",
                            parameter.min, parameter.max, parameter.default
                        ));
                        let mut current =
                            value.params.get(name).copied().unwrap_or(parameter.default);
                        let response = ui.add(
                            egui::DragValue::new(&mut current)
                                .speed(((parameter.max - parameter.min) / 100.0).max(0.001))
                                .range(parameter.min..=parameter.max)
                                .clamp_existing_to_range(false),
                        );
                        if response.changed() {
                            value.params.insert(name.clone(), current);
                        }
                        merge_response(&mut params_response, response);
                        ui.end_row();
                    }
                });
        });
        if let Some(response) = params_response {
            commit(state, id, "audio_source_params", &response, |object| {
                object.audio_source = Some(value.clone());
            });
        }
    } else if let Err(error) = &event {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    if let Some(path) = clip_choice
        && let Some(clip) = parse_path(state, &path)
    {
        // set_component объявляет клип в [[assets]] сцены; прямая правка этого не делает.
        let mut updated = audio.clone();
        updated.clip = clip;
        let parameters = state
            .project
            .as_ref()
            .and_then(|project| project.sound_event(updated.clip.as_str()).ok().flatten())
            .map(|event| event.parameters);
        if let Some(parameters) = parameters {
            updated
                .params
                .retain(|name, _| parameters.contains_key(name));
        } else {
            updated.params.clear();
        }
        state.edit_scene(|scene| scene.set_component(id, Component::AudioSource(updated)));
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_audio_source(id));
    }
    run_menu_action(state, id, ComponentKind::AudioSource, action);
}

pub(super) fn audio_source_settings_overridden_by_event(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rvesound"))
}

fn show_audio_zone(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    original: &AudioZoneComponent,
) {
    let field = OverrideField::AudioZone;
    let mut zone = original.clone();
    let clips = state
        .assets_of_kind(AssetKind::Audio)
        .into_iter()
        .filter(|path| is_audio_clip_path(path))
        .collect::<Vec<_>>();
    let events = state
        .assets_of_kind(AssetKind::Audio)
        .into_iter()
        .filter(|path| audio_source_settings_overridden_by_event(path))
        .collect::<Vec<_>>();
    let mut asset_changed = false;
    let mut structure_changed = false;
    let mut response = None;
    let mut remove_rule = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Audio Zone",
            icon: component_icon(state, ComponentKind::AudioZone),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::AudioZone)),
        true,
        |ui| {
            egui::Grid::new(("audio_zone", id))
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Shape");
                    let box_shape = audio_zone_shape_option(
                        zone.shape,
                        AudioZoneShape::Box {
                            half_extents: [0.5; 3],
                        },
                    );
                    let sphere_shape =
                        audio_zone_shape_option(zone.shape, AudioZoneShape::Sphere { radius: 0.5 });
                    let line_shape = audio_zone_shape_option(
                        zone.shape,
                        AudioZoneShape::Line {
                            start: [0.0; 3],
                            end: [1.0, 0.0, 0.0],
                        },
                    );
                    let shape_name = audio_zone_shape_label(zone.shape);
                    let shape_response = egui::ComboBox::from_id_salt(("audio_zone_shape", id))
                        .selected_text(shape_name)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut zone.shape, box_shape, "Box");
                            ui.selectable_value(&mut zone.shape, sphere_shape, "Sphere");
                            ui.selectable_value(&mut zone.shape, line_shape, "Line");
                        })
                        .response;
                    merge_response(&mut response, shape_response);
                    structure_changed |= std::mem::discriminant(&zone.shape)
                        != std::mem::discriminant(&original.shape);
                    ui.end_row();

                    match &mut zone.shape {
                        AudioZoneShape::Box { half_extents } => {
                            for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                                ui.label(format!("Half extent {name}"));
                                let field = ui.add(
                                    egui::DragValue::new(&mut half_extents[axis])
                                        .speed(0.05)
                                        .range(0.0..=MAX_AUDIO_ZONE_EXTENT)
                                        .suffix(" m"),
                                );
                                merge_response(&mut response, field);
                                ui.end_row();
                            }
                        }
                        AudioZoneShape::Sphere { radius } => {
                            ui.label("Radius");
                            let field = ui.add(
                                egui::DragValue::new(radius)
                                    .speed(0.05)
                                    .range(0.0..=MAX_AUDIO_ZONE_EXTENT)
                                    .suffix(" m"),
                            );
                            merge_response(&mut response, field);
                            ui.end_row();
                        }
                        AudioZoneShape::Line { start, end } => {
                            for (label, point) in [("Start", start), ("End", end)] {
                                for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                                    ui.label(format!("{label} {name}"));
                                    let field = ui.add(
                                        egui::DragValue::new(&mut point[axis])
                                            .speed(0.05)
                                            .range(-MAX_AUDIO_ZONE_EXTENT..=MAX_AUDIO_ZONE_EXTENT)
                                            .suffix(" m"),
                                    );
                                    merge_response(&mut response, field);
                                    ui.end_row();
                                }
                            }
                        }
                    }

                    ui.label("Margin");
                    let margin = ui.add(
                        egui::DragValue::new(&mut zone.margin)
                            .speed(0.05)
                            .range(0.0..=MAX_AUDIO_ZONE_MARGIN)
                            .suffix(" m"),
                    );
                    merge_response(&mut response, margin);
                    ui.end_row();

                    let mut loop_options = vec![String::new()];
                    loop_options.extend(clips.iter().cloned());
                    ui.label("Loop");
                    let current = zone.loop_clip.as_ref().map_or("", |path| path.as_str());
                    if let Some(choice) =
                        asset_picker(ui, "audio_zone_loop", current, &loop_options)
                        && choice != current
                    {
                        zone.loop_clip = if choice.is_empty() {
                            None
                        } else {
                            parse_path(state, &choice)
                        };
                        asset_changed = true;
                    }
                    ui.end_row();
                });

            ui.separator();
            ui.label("Rules");
            for (index, rule) in zone.rules.iter_mut().enumerate() {
                ui.push_id(("audio_zone_rule", id, index), |ui| {
                    egui::Grid::new("audio_zone_rule_fields")
                        .num_columns(2)
                        .show(ui, |ui| {
                            ui.label("Event");
                            if let Some(choice) = asset_picker(
                                ui,
                                "audio_zone_rule_event",
                                rule.event.as_str(),
                                &events,
                            ) && choice != rule.event.as_str()
                                && let Some(path) = parse_path(state, &choice)
                            {
                                rule.event = path;
                                asset_changed = true;
                            }
                            ui.end_row();

                            ui.label("Per minute");
                            let per_minute = ui.add(
                                egui::DragValue::new(&mut rule.per_minute)
                                    .speed(0.1)
                                    .range(0.0..=MAX_AUDIO_ZONE_RATE_PER_MINUTE),
                            );
                            merge_response(&mut response, per_minute);
                            ui.end_row();

                            ui.label("Burst");
                            let burst = ui.add(
                                egui::DragValue::new(&mut rule.burst)
                                    .range(0..=MAX_AUDIO_ZONE_BURST),
                            );
                            merge_response(&mut response, burst);
                            ui.end_row();

                            ui.label("Height");
                            let height = ui.add(
                                egui::DragValue::new(&mut rule.height)
                                    .speed(0.05)
                                    .range(0.0..=MAX_AUDIO_ZONE_HEIGHT)
                                    .suffix(" m"),
                            );
                            merge_response(&mut response, height);
                            ui.end_row();
                        });
                    if ui.small_button("Remove Rule").clicked() {
                        remove_rule = Some(index);
                    }
                    ui.separator();
                });
            }
            if let Some(index) = remove_rule.take() {
                zone.rules.remove(index);
                structure_changed = true;
            }
            let can_add_rule = zone.rules.len() < MAX_AUDIO_ZONE_RULES && !events.is_empty();
            let add = ui.add_enabled(can_add_rule, egui::Button::new("Add Rule"));
            if add.clicked()
                && let Some(event) = events.first().and_then(|path| parse_path(state, path))
            {
                zone.rules.push(AudioZoneRule {
                    event,
                    per_minute: 1.0,
                    burst: 1,
                    height: 0.0,
                });
                structure_changed = true;
            }
            if events.is_empty() {
                ui.label("Нет .rvesound в проекте");
            }
        },
    );

    if asset_changed || structure_changed {
        state.edit_scene(|scene| scene.set_component(id, Component::AudioZone(zone)));
    } else if let Some(response) = response {
        commit(state, id, "audio_zone", &response, |object| {
            object.audio_zone = Some(zone.clone());
        });
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_audio_zone(id));
    }
    run_menu_action(state, id, ComponentKind::AudioZone, action);
}

const DEFAULT_ACOUSTIC_MATERIAL: &str = "Steam Audio Generic (built-in)";

fn show_acoustic_shape(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    original: &AcousticShapeComponent,
) {
    let field = OverrideField::AcousticShape;
    let mut shape = original.clone();
    let mut material_changed = false;
    let mut selection_changed = false;
    let mut response = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Acoustic Shape",
            icon: component_icon(state, ComponentKind::AcousticShape),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::AcousticShape)),
        true,
        |ui| {
            egui::Grid::new(("acoustic_shape", id))
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Shape");
                    let original_shape = shape.shape;
                    let selected = acoustic_shape_kind_label(shape.shape);
                    let kind_response = egui::ComboBox::from_id_salt(("acoustic_shape_kind", id))
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut shape.shape, AcousticShapeKind::Box, "Box");
                            ui.selectable_value(
                                &mut shape.shape,
                                AcousticShapeKind::Sphere,
                                "Sphere",
                            );
                            ui.selectable_value(
                                &mut shape.shape,
                                AcousticShapeKind::Capsule,
                                "Capsule",
                            );
                        })
                        .response;
                    selection_changed |= shape.shape != original_shape;
                    merge_response(&mut response, kind_response);
                    ui.end_row();

                    match shape.shape {
                        AcousticShapeKind::Box => {
                            for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                                ui.label(format!("Half extent {name}"));
                                merge_response(
                                    &mut response,
                                    ui.add(
                                        egui::DragValue::new(&mut shape.half_extents[axis])
                                            .speed(0.05)
                                            .range(0.001..=MAX_ACOUSTIC_SHAPE_EXTENT)
                                            .suffix(" m"),
                                    ),
                                );
                                ui.end_row();
                            }
                        }
                        AcousticShapeKind::Sphere => {
                            ui.label("Radius");
                            merge_response(
                                &mut response,
                                ui.add(
                                    egui::DragValue::new(&mut shape.radius)
                                        .speed(0.05)
                                        .range(0.001..=MAX_ACOUSTIC_SHAPE_EXTENT)
                                        .suffix(" m"),
                                ),
                            );
                            ui.end_row();
                        }
                        AcousticShapeKind::Capsule => {
                            for (label, value) in [
                                ("Radius", &mut shape.radius),
                                ("Cylinder height", &mut shape.height),
                            ] {
                                ui.label(label);
                                merge_response(
                                    &mut response,
                                    ui.add(
                                        egui::DragValue::new(value)
                                            .speed(0.05)
                                            .range(0.001..=MAX_ACOUSTIC_SHAPE_EXTENT)
                                            .suffix(" m"),
                                    ),
                                );
                                ui.end_row();
                            }
                        }
                    }

                    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                        ui.label(format!("Offset {name}"));
                        merge_response(
                            &mut response,
                            ui.add(
                                egui::DragValue::new(&mut shape.offset[axis])
                                    .speed(0.05)
                                    .range(-MAX_ACOUSTIC_SHAPE_EXTENT..=MAX_ACOUSTIC_SHAPE_EXTENT)
                                    .suffix(" m"),
                            ),
                        );
                        ui.end_row();
                    }

                    ui.label("Material");
                    let current = shape
                        .material
                        .as_ref()
                        .map_or(DEFAULT_ACOUSTIC_MATERIAL, |path| path.as_str());
                    let mut material_options = acoustic_material_options(state);
                    if let Some(path) = shape.material.as_ref().map(|path| path.as_str())
                        && !material_options.iter().any(|option| option == path)
                    {
                        material_options.push(path.to_owned());
                        material_options[1..].sort();
                    }
                    if let Some(choice) =
                        asset_picker(ui, "acoustic_shape_material", current, &material_options)
                        && choice != current
                    {
                        if choice == DEFAULT_ACOUSTIC_MATERIAL {
                            shape.material = None;
                            material_changed = true;
                        } else if is_acoustic_material_path(&choice)
                            && let Some(path) = parse_path(state, &choice)
                        {
                            shape.material = Some(path);
                            material_changed = true;
                        }
                    }
                    if ui
                        .add_enabled(
                            state.project.is_some(),
                            egui::Button::new("Create…").small(),
                        )
                        .on_disabled_hover_text("Откройте проект, чтобы создать материал")
                        .clicked()
                    {
                        state.project_dialog =
                            Some(super::project_panel::ProjectDialog::NewAcousticMaterial {
                                folder: state.current_folder.clone(),
                                name: "Acoustic Material".to_owned(),
                                draft: super::asset_inspector::AcousticMaterialDraft::Preset(
                                    AcousticMaterialPreset::Generic,
                                ),
                            });
                    }
                    ui.end_row();

                    ui.label("Group");
                    merge_response(&mut response, ui.text_edit_singleline(&mut shape.group));
                    ui.end_row();
                    if shape.group.is_empty() {
                        shape.role = None;
                    } else {
                        ui.label("Role");
                        let original_role = shape.role;
                        let selected = match shape.role {
                            None | Some(AcousticShapeRole::Detail) => "Detail",
                            Some(AcousticShapeRole::Proxy) => "Proxy",
                        };
                        let role_response =
                            egui::ComboBox::from_id_salt(("acoustic_shape_role", id))
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut shape.role,
                                        Some(AcousticShapeRole::Detail),
                                        "Detail",
                                    );
                                    ui.selectable_value(
                                        &mut shape.role,
                                        Some(AcousticShapeRole::Proxy),
                                        "Proxy",
                                    );
                                })
                                .response;
                        selection_changed |= shape.role != original_role;
                        merge_response(&mut response, role_response);
                        ui.end_row();
                    }
                });

            if let Some(problem) = acoustic_shape_problem(&shape) {
                ui.colored_label(ui.visuals().warn_fg_color, problem);
            }
        },
    );

    if material_changed || selection_changed {
        state.edit_scene(|scene| scene.set_component(id, Component::AcousticShape(shape)));
    } else if let Some(response) = response {
        commit(state, id, "acoustic_shape", &response, |object| {
            object.acoustic_shape = Some(shape.clone());
        });
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_acoustic_shape(id));
    }
    run_menu_action(state, id, ComponentKind::AcousticShape, action);
}

fn acoustic_shape_kind_label(kind: AcousticShapeKind) -> &'static str {
    match kind {
        AcousticShapeKind::Box => "Box",
        AcousticShapeKind::Sphere => "Sphere",
        AcousticShapeKind::Capsule => "Capsule",
    }
}

fn acoustic_material_options(state: &EditorState) -> Vec<String> {
    let mut options = vec![DEFAULT_ACOUSTIC_MATERIAL.to_owned()];
    options.extend(
        state
            .assets_of_kind(AssetKind::Other)
            .into_iter()
            .filter(|path| is_acoustic_material_path(path)),
    );
    options
}

fn is_acoustic_material_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rveacoustic"))
}

fn show_acoustic_probes(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    original: AcousticProbesComponent,
) {
    let field = OverrideField::AcousticProbes;
    let mut probes = original;
    let mut response = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Acoustic Probes",
            icon: component_icon(state, ComponentKind::AcousticProbes),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::AcousticProbes)),
        true,
        |ui| {
            egui::Grid::new(("acoustic_probes", id))
                .num_columns(2)
                .show(ui, |ui| {
                    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                        ui.label(format!("Half extent {name}"));
                        merge_response(
                            &mut response,
                            ui.add(
                                egui::DragValue::new(&mut probes.half_extents[axis])
                                    .speed(0.05)
                                    .range(0.001..=MAX_ACOUSTIC_PROBE_EXTENT)
                                    .suffix(" m"),
                            ),
                        );
                        ui.end_row();
                    }
                    ui.label("Spacing");
                    merge_response(
                        &mut response,
                        ui.add(
                            egui::DragValue::new(&mut probes.spacing)
                                .speed(0.05)
                                .range(0.001..=MAX_ACOUSTIC_PROBE_SPACING)
                                .suffix(" m"),
                        ),
                    );
                    ui.end_row();
                    ui.label("Height");
                    merge_response(
                        &mut response,
                        ui.add(
                            egui::DragValue::new(&mut probes.height)
                                .speed(0.05)
                                .range(0.0..=MAX_ACOUSTIC_PROBE_HEIGHT)
                                .suffix(" m"),
                        ),
                    );
                    ui.end_row();
                });
            let estimate = estimated_probe_count(&probes);
            match estimate {
                Some(count) => {
                    ui.label(format!("Estimated probes: {count}"));
                    if count > MAX_ACOUSTIC_PROBE_COUNT {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            format!(
                                "Estimated count exceeds the limit of {MAX_ACOUSTIC_PROBE_COUNT}; increase spacing or reduce the volume"
                            ),
                        );
                    }
                }
                None => {
                    ui.label("Estimated probes: unavailable");
                }
            };
            if let Some(problem) = acoustic_probes_problem(&probes)
                && estimate.is_none_or(|count| count <= MAX_ACOUSTIC_PROBE_COUNT)
            {
                ui.colored_label(ui.visuals().warn_fg_color, problem);
            }
        },
    );

    if let Some(response) = response {
        commit(state, id, "acoustic_probes", &response, |object| {
            object.acoustic_probes = Some(probes);
        });
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_acoustic_probes(id));
    }
    run_menu_action(state, id, ComponentKind::AcousticProbes, action);
}

fn estimated_probe_count(probes: &AcousticProbesComponent) -> Option<usize> {
    if !probes.spacing.is_finite()
        || probes.spacing <= 0.0
        || probes.half_extents.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let spacing = f64::from(probes.spacing);
    let axis_count = |extent: f32| ((2.0 * f64::from(extent) / spacing).ceil() + 1.0).max(0.0);
    let estimate = axis_count(probes.half_extents[0]) * axis_count(probes.half_extents[2]);
    if !estimate.is_finite() {
        None
    } else {
        Some(estimate.min(usize::MAX as f64) as usize)
    }
}

fn audio_zone_shape_label(shape: AudioZoneShape) -> &'static str {
    match shape {
        AudioZoneShape::Box { .. } => "Box",
        AudioZoneShape::Sphere { .. } => "Sphere",
        AudioZoneShape::Line { .. } => "Line",
    }
}

fn audio_zone_shape_option(current: AudioZoneShape, option: AudioZoneShape) -> AudioZoneShape {
    if std::mem::discriminant(&current) == std::mem::discriminant(&option) {
        current
    } else {
        option
    }
}

fn is_audio_clip_path(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("wav")
            || extension.eq_ignore_ascii_case("ogg")
            || extension.eq_ignore_ascii_case("rvesound")
    })
}

fn show_network_identity(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    identity: NetworkIdentityComponent,
) {
    let field = OverrideField::NetworkIdentity;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Network Identity",
            icon: component_icon(state, ComponentKind::NetworkIdentity),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::NetworkIdentity)),
        true,
        |ui| {
            egui::Grid::new("network_identity")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = identity;
                    ui.label("Authority");
                    let authority = egui::ComboBox::from_id_salt("network_authority")
                        .selected_text(net_authority_label(value.authority))
                        .show_ui(ui, |ui| {
                            for option in [NetAuthority::Server, NetAuthority::Owner] {
                                ui.selectable_value(
                                    &mut value.authority,
                                    option,
                                    net_authority_label(option),
                                );
                            }
                        })
                        .response;
                    let authority_changed = value.authority != identity.authority;
                    ui.end_row();
                    ui.label("Always relevant");
                    let always = ui.checkbox(&mut value.always_relevant, "");
                    ui.end_row();
                    if authority_changed {
                        state.edit_scene(|scene| {
                            scene.set_component(id, Component::NetworkIdentity(value))
                        });
                    } else {
                        commit(state, id, "network_identity", &authority, |object| {
                            object.network_identity = Some(value);
                        });
                        commit(state, id, "network_identity", &always, |object| {
                            object.network_identity = Some(value);
                        });
                    }
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    // Идентификатор без трансформации не бывает: удаление уносит и `network_transform`.
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_network_identity(id));
    }
    run_menu_action(state, id, ComponentKind::NetworkIdentity, action);
}

fn show_network_transform(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    transform: NetworkTransformComponent,
) {
    let field = OverrideField::NetworkTransform;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Network Transform",
            icon: component_icon(state, ComponentKind::NetworkTransform),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::NetworkTransform)),
        true,
        |ui| {
            egui::Grid::new("network_transform")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = transform;
                    ui.label("Sync position");
                    let position = ui.checkbox(&mut value.sync_position, "");
                    ui.end_row();
                    ui.label("Sync rotation");
                    let rotation = ui.checkbox(&mut value.sync_rotation, "");
                    ui.end_row();
                    ui.label("Sync scale");
                    let scale = ui.checkbox(&mut value.sync_scale, "");
                    ui.end_row();
                    let rate = slider_row(
                        ui,
                        "Send rate",
                        egui::Slider::new(
                            &mut value.send_rate_hz,
                            1..=engine_scene::MAX_SEND_RATE_HZ,
                        )
                        .suffix(" Hz"),
                    );
                    ui.label("Interpolate");
                    let interpolate = ui.checkbox(&mut value.interpolate, "");
                    ui.end_row();
                    ui.label("Interpolation delay");
                    let delay = slider(
                        ui,
                        egui::Slider::new(
                            &mut value.interpolation_delay_ms,
                            0..=engine_scene::MAX_INTERPOLATION_DELAY_MS,
                        )
                        .suffix(" ms"),
                    );
                    ui.end_row();
                    ui.label("Snap distance").on_hover_text(
                        "При большем расхождении объект переносится без сглаживания",
                    );
                    let snap = ui.add(
                        egui::DragValue::new(&mut value.snap_distance)
                            .speed(0.05)
                            .range(f32::MIN_POSITIVE..=f32::MAX)
                            .suffix(" m"),
                    );
                    ui.end_row();
                    let response = position | rotation | scale | rate | interpolate | delay | snap;
                    commit(state, id, "network_transform", &response, |object| {
                        object.network_transform = Some(value);
                    });
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_network_transform(id));
    }
    run_menu_action(state, id, ComponentKind::NetworkTransform, action);
}

fn show_ui_canvas(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    canvas: &engine_scene::UiCanvasComponent,
) {
    let action = component_header(
        ui,
        HeaderTitle {
            text: "UI Canvas",
            icon: component_icon(state, ComponentKind::UiCanvas),
        },
        id,
        mark(state, id, OverrideField::UiCanvas),
        Some(component_menu(state, id, ComponentKind::UiCanvas)),
        true,
        |ui| {
            let mut value = canvas.clone();
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("Document");
                let selected = value.document.as_str().to_owned();
                egui::ComboBox::from_id_salt(("ui_canvas_document", id))
                    .selected_text(&selected)
                    .show_ui(ui, |ui| {
                        for path in state.assets_of_kind(AssetKind::Ui) {
                            if let Some(document) = parse_path(state, &path)
                                && ui
                                    .selectable_value(&mut value.document, document, &path)
                                    .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            changed |= ui.checkbox(&mut value.visible, "Visible").changed();
            ui.horizontal(|ui| {
                ui.label("Layer");
                let mut layer = value.layer.unwrap_or(0);
                if ui.add(egui::DragValue::new(&mut layer)).changed() {
                    value.layer = Some(layer);
                    changed = true;
                }
            });
            if changed {
                state.edit_scene(|scene| {
                    scene.edit_object(id, Some(&format!("{id}/ui_canvas")), |object| {
                        object.ui_canvas = Some(value);
                        Ok(())
                    })
                });
            }
        },
    );
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.ui_canvas = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::UiCanvas, action);
}

fn net_authority_label(authority: NetAuthority) -> &'static str {
    match authority {
        NetAuthority::Server => "Server",
        NetAuthority::Owner => "Owner",
    }
}

fn show_particle_emitter(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    emitter: &engine_scene::ParticleEmitterComponent,
) {
    let field = OverrideField::ParticleEmitter;
    let mesh_problem = state
        .scene
        .as_ref()
        .and_then(|scene| scene.object(id))
        .and_then(particle_mesh_problem);
    let textures = state.assets_of_kind(AssetKind::Texture);
    let mut texture_choice = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Particle Emitter",
            icon: component_icon(state, ComponentKind::ParticleEmitter),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::ParticleEmitter)),
        true,
        |ui| {
            egui::Grid::new("particle_emitter")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = emitter.clone();
                    let mut responses = Vec::new();
                    // Добавление и удаление элементов списков — отдельная запись истории;
                    // выбор в палитре объединяется, пока нажата кнопка мыши.
                    let mut discrete = false;
                    let mut picked = false;
                    section_row(ui, "Rendering");
                    ui.label("Render mode");
                    responses.push(
                        egui::ComboBox::from_id_salt("particle_render_mode")
                            .selected_text(particle_render_mode_label(value.render_mode))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut value.render_mode,
                                    ParticleRenderMode::Billboard,
                                    particle_render_mode_label(ParticleRenderMode::Billboard),
                                );
                                ui.add_enabled_ui(mesh_problem.is_none(), |ui| {
                                    ui.selectable_value(
                                        &mut value.render_mode,
                                        ParticleRenderMode::Mesh,
                                        particle_render_mode_label(ParticleRenderMode::Mesh),
                                    )
                                    .on_hover_text("Частицы рисуют модель Mesh Renderer объекта, сам объект не рисуется")
                                    .on_disabled_hover_text(mesh_problem.unwrap_or_default());
                                });
                            })
                            .response,
                    );
                    ui.end_row();
                    let mesh = value.render_mode == ParticleRenderMode::Mesh;
                    value.capacity = value.capacity.min(if mesh {
                        engine_scene::MAX_MESH_PARTICLE_CAPACITY
                    } else {
                        u32::MAX
                    });
                    if mesh {
                        ui.label("Casts shadow");
                        responses.push(ui.checkbox(&mut value.casts_shadow, ""));
                        ui.end_row();
                    } else {
                        ui.label("Blend");
                        responses.push(
                            egui::ComboBox::from_id_salt("particle_blend")
                                .selected_text(particle_blend_label(value.blend))
                                .show_ui(ui, |ui| {
                                    for option in [
                                        engine_scene::ParticleBlendMode::Additive,
                                        engine_scene::ParticleBlendMode::Alpha,
                                    ] {
                                        ui.selectable_value(
                                            &mut value.blend,
                                            option,
                                            particle_blend_label(option),
                                        );
                                    }
                                })
                                .response,
                        );
                        ui.end_row();
                        ui.label("Texture");
                        texture_choice = asset_picker(
                            ui,
                            "particle_texture",
                            value.texture.as_ref().map_or("", |path| path.as_str()),
                            &textures,
                        );
                        ui.end_row();
                        ui.label("Soft distance")
                            .on_hover_text("Мягкое затухание у геометрии; 0 — выключено");
                        responses.push(
                            ui.add(
                                egui::DragValue::new(&mut value.soft_distance)
                                    .speed(0.01)
                                    .range(0.0..=f32::MAX)
                                    .suffix(" m"),
                            ),
                        );
                        ui.end_row();
                        responses.push(slider_row(
                            ui,
                            "Flipbook columns",
                            egui::Slider::new(&mut value.flipbook.columns, 1..=16),
                        ));
                        responses.push(slider_row(
                            ui,
                            "Flipbook rows",
                            egui::Slider::new(&mut value.flipbook.rows, 1..=16),
                        ));
                        ui.label("Flipbook speed");
                        responses.push(
                            ui.add(
                                egui::DragValue::new(&mut value.flipbook.frames_per_second)
                                    .speed(0.1)
                                    .range(0.0..=f32::MAX)
                                    .suffix(" fps"),
                            ),
                        );
                        ui.end_row();
                    }

                    section_row(ui, "Emission");
                    ui.label("Capacity");
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut value.capacity)
                                .range(1..=if mesh {
                                    engine_scene::MAX_MESH_PARTICLE_CAPACITY
                                } else {
                                    engine_scene::MAX_ADDITIVE_PARTICLE_CAPACITY
                                }),
                        ),
                    );
                    ui.end_row();
                    ui.label("Rate");
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut value.rate)
                                .speed(0.5)
                                .range(0.0..=f32::MAX)
                                .suffix(" /s"),
                        ),
                    );
                    ui.end_row();
                    ui.label("Duration");
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut value.duration)
                                .speed(0.05)
                                .range(particle_duration_min(&value.bursts)..=f32::MAX)
                                .suffix(" s"),
                        ),
                    );
                    ui.end_row();
                    ui.label("Loop");
                    responses.push(ui.checkbox(&mut value.looping, ""));
                    ui.end_row();
                    ui.label("Bursts");
                    if ui.small_button("+").on_hover_text("Add burst").clicked() {
                        add_particle_burst(&mut value);
                        discrete = true;
                    }
                    ui.end_row();
                    let burst_time_max = particle_burst_time_max(value.duration);
                    let mut removed_burst = None;
                    for (index, burst) in value.bursts.iter_mut().enumerate() {
                        ui.label(format!("  #{}", index + 1));
                        ui.horizontal(|ui| {
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(&mut burst.time)
                                        .speed(0.01)
                                        .range(0.0..=burst_time_max)
                                        .prefix("t "),
                                )
                                .on_hover_text("Time in cycle, s"),
                            );
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(&mut burst.count)
                                        .range(1..=u32::MAX)
                                        .prefix("× "),
                                )
                                .on_hover_text("Particle count"),
                            );
                            if ui.small_button("×").on_hover_text("Remove burst").clicked() {
                                removed_burst = Some(index);
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(index) = removed_burst {
                        value.bursts.remove(index);
                        discrete = true;
                    }
                    section_row(ui, "Particles");
                    responses.push(range_row(ui, "Lifetime", &mut value.lifetime, 0.05, " s"));
                    responses.push(range_row(ui, "Speed", &mut value.speed, 0.05, " m/s"));
                    responses.push(range_row(ui, "Size", &mut value.size, 0.01, ""));
                    responses.push(range_row(ui, "Rotation", &mut value.rotation, 0.05, " rad"));
                    responses.push(range_row(
                        ui,
                        "Angular velocity",
                        &mut value.angular_velocity,
                        0.05,
                        " rad/s",
                    ));
                    ui.label("Color over life");
                    if ui
                        .add_enabled(
                            value.color_over_life.len() < engine_scene::MAX_PARTICLE_CURVE_KEYS,
                            egui::Button::new("+").small(),
                        )
                        .on_hover_text("Add color key")
                        .clicked()
                        && add_particle_color_key(&mut value.color_over_life)
                    {
                        discrete = true;
                    }
                    ui.end_row();
                    let mut removed_key = None;
                    for index in 0..value.color_over_life.len() {
                        let time_range =
                            particle_color_key_time_range(&value.color_over_life, index);
                        let key = &mut value.color_over_life[index];
                        ui.label(format!("  #{}", index + 1));
                        ui.horizontal(|ui| {
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(&mut key.time)
                                        .speed(0.01)
                                        .range(time_range)
                                        .prefix("t "),
                                )
                                .on_hover_text("Normalized lifetime, 0..1"),
                            );
                            // Палитра получает копию: она не показывает HDR-значения выше 1.
                            let mut shown = key.color;
                            let palette = if mesh {
                                // У мешей альфа не действует.
                                let [red, green, blue, _] = &mut shown;
                                let mut rgb = [*red, *green, *blue];
                                let response = ui.color_edit_button_rgb(&mut rgb);
                                [*red, *green, *blue] = rgb;
                                response
                            } else {
                                ui.color_edit_button_rgba_unmultiplied(&mut shown)
                            };
                            if palette
                                .on_hover_text("Значения выше 1 (HDR) задаются в полях R, G, B")
                                .changed()
                            {
                                key.color = clamp_particle_color(shown);
                                picked = true;
                            }
                            if ui
                                .small_button("×")
                                .on_hover_text("Remove color key")
                                .clicked()
                            {
                                removed_key = Some(index);
                            }
                        });
                        ui.end_row();
                        // Точные значения каналов — отдельной строкой, чтобы ключ помещался в узкую панель.
                        ui.label("");
                        ui.horizontal(|ui| {
                            let (rgb, alpha) = key.color.split_at_mut(3);
                            let mut combined = None;
                            channel_fields(ui, rgb, 0.0..=f32::MAX, &mut combined);
                            if !mesh {
                                let alpha_field = egui::DragValue::new(&mut alpha[0])
                                    .speed(0.01)
                                    .range(0.0..=1.0)
                                    .prefix(CHANNELS[3]);
                                merge_response(&mut combined, ui.add(alpha_field));
                            }
                            responses.extend(combined);
                        });
                        ui.end_row();
                    }
                    if let Some(index) = removed_key {
                        value.color_over_life.remove(index);
                        discrete = true;
                    }
                    ui.label("Size over life")
                        .on_hover_text("Множитель размера; 0 — частица не видна");
                    if ui
                        .add_enabled(
                            value.size_over_life.len() < engine_scene::MAX_PARTICLE_CURVE_KEYS,
                            egui::Button::new("+").small(),
                        )
                        .on_hover_text("Add size key")
                        .clicked()
                    {
                        add_particle_size_key(&mut value.size_over_life);
                        discrete = true;
                    }
                    ui.end_row();
                    let mut removed_key = None;
                    for index in 0..value.size_over_life.len() {
                        let time_range = particle_key_time_range(
                            index
                                .checked_sub(1)
                                .map(|previous| value.size_over_life[previous].time),
                            value.size_over_life.get(index + 1).map(|next| next.time),
                        );
                        let key = &mut value.size_over_life[index];
                        ui.label(format!("  #{}", index + 1));
                        ui.horizontal(|ui| {
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(&mut key.time)
                                        .speed(0.01)
                                        .range(time_range)
                                        .prefix("t "),
                                )
                                .on_hover_text("Normalized lifetime, 0..1"),
                            );
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(&mut key.size)
                                        .speed(0.01)
                                        .range(0.0..=f32::MAX)
                                        .prefix("× "),
                                ),
                            );
                            if ui
                                .small_button("×")
                                .on_hover_text("Remove size key")
                                .clicked()
                            {
                                removed_key = Some(index);
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(index) = removed_key {
                        value.size_over_life.remove(index);
                        discrete = true;
                    }
                    section_row(ui, "Motion");
                    responses.push(vec3_row(ui, "Gravity", &mut value.gravity, 0.05, ""));
                    ui.label("Wind Influence");
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut value.wind_influence)
                                .speed(0.01)
                                .range(0.0..=4.0),
                        ),
                    );
                    ui.end_row();
                    ui.label("Drag");
                    responses.push(
                        ui.add(
                            egui::DragValue::new(&mut value.drag)
                                .speed(0.01)
                                .range(0.0..=f32::MAX)
                                .suffix(" 1/s"),
                        ),
                    );
                    ui.end_row();

                    section_row(ui, "Shape");
                    ui.label("Shape");
                    responses.push(
                        egui::ComboBox::from_id_salt("particle_shape")
                            .selected_text(particle_shape_label(&value.shape))
                            .show_ui(ui, |ui| {
                                for option in particle_shape_options() {
                                    let label = particle_shape_label(&option);
                                    if ui
                                        .selectable_label(
                                            particle_shape_label(&value.shape) == label,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        value.shape = option;
                                    }
                                }
                            })
                            .response,
                    );
                    ui.end_row();
                    match &mut value.shape {
                        engine_scene::ParticleShapeComponent::Point {} => {}
                        engine_scene::ParticleShapeComponent::Sphere { radius } => {
                            ui.label("Radius");
                            responses.push(
                                ui.add(egui::DragValue::new(radius).speed(0.01).suffix(" m")),
                            );
                            ui.end_row();
                        }
                        engine_scene::ParticleShapeComponent::Cone { angle, radius } => {
                            // Угол хранится в радианах, слайдер показывает градусы.
                            // Значение пишется только при правке, чтобы перевод туда-обратно
                            // не менял сцену при простом показе.
                            let mut degrees = angle.to_degrees();
                            let response = slider_row(
                                ui,
                                "Angle",
                                egui::Slider::new(&mut degrees, 0.0..=90.0)
                                    .custom_formatter(decimals(1))
                                    .suffix("°"),
                            );
                            if response.changed() {
                                *angle = degrees.to_radians().min(std::f32::consts::FRAC_PI_2);
                            }
                            responses.push(response);
                            ui.label("Radius");
                            responses.push(
                                ui.add(egui::DragValue::new(radius).speed(0.01).suffix(" m")),
                            );
                            ui.end_row();
                        }
                        engine_scene::ParticleShapeComponent::Box { half_extents } => {
                            ui.label("Half extents");
                            responses.push(axis_fields(ui, half_extents, 0.01, 0.0..=f32::MAX, ""));
                            ui.end_row();
                        }
                        engine_scene::ParticleShapeComponent::Segment { length, angle } => {
                            ui.label("Length").on_hover_text(
                                "Отрезок вдоль локальной X с центром в объекте; масштаб X удлиняет его",
                            );
                            responses.push(
                                ui.add(
                                    egui::DragValue::new(length)
                                        .speed(0.01)
                                        .range(0.0..=f32::MAX)
                                        .suffix(" m"),
                                ),
                            );
                            ui.end_row();
                            let mut degrees = angle.to_degrees();
                            let response = slider_row(
                                ui,
                                "Angle",
                                egui::Slider::new(&mut degrees, 0.0..=90.0)
                                    .custom_formatter(decimals(1))
                                    .suffix("°"),
                            );
                            if response.changed() {
                                *angle = degrees.to_radians().min(std::f32::consts::FRAC_PI_2);
                            }
                            responses.push(response);
                        }
                    }
                    let mut collision_enabled = value.collision.is_some();
                    section_row(ui, "Collision");
                    ui.label("Enabled");
                    responses.push(ui.checkbox(&mut collision_enabled, ""));
                    ui.end_row();
                    if collision_enabled {
                        let collision = value.collision.get_or_insert_with(Default::default);
                        responses.push(slider_row(
                            ui,
                            "Restitution",
                            egui::Slider::new(&mut collision.restitution, 0.0..=1.0),
                        ));
                        responses.push(slider_row(
                            ui,
                            "Friction",
                            egui::Slider::new(&mut collision.friction, 0.0..=1.0),
                        ));
                        ui.label("Thickness");
                        responses.push(
                            ui.add(
                                egui::DragValue::new(&mut collision.thickness)
                                    .speed(0.005)
                                    .range(0.0..=f32::MAX)
                                    .suffix(" m"),
                            ),
                        );
                        ui.end_row();
                    } else {
                        value.collision = None;
                    }
                    let response = responses
                        .into_iter()
                        .reduce(|left, right| left | right)
                        .expect("particle emitter has fields");
                    let apply = |object: &mut SceneObject| {
                        object.particle_emitter = Some(value.clone());
                    };
                    if discrete {
                        commit_list_change(state, id, apply);
                    } else {
                        commit_picker(state, ui, id, "particle_emitter", picked, apply);
                        commit(state, id, "particle_emitter", &response, apply);
                    }
                });
        },
    );
    if let Some(path) = texture_choice
        && let Some(texture) = parse_path(state, &path)
    {
        // set_component объявляет текстуру в [[assets]] сцены; прямая правка этого не делает.
        state.edit_scene(|scene| {
            scene.set_component(
                id,
                Component::ParticleEmitter(engine_scene::ParticleEmitterComponent {
                    texture: Some(texture.clone()),
                    ..emitter.clone()
                }),
            )
        });
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_particle_emitter(id));
    }
    run_menu_action(state, id, ComponentKind::ParticleEmitter, action);
}

fn show_volumetric_fog(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    fog: engine_scene::VolumetricFogComponent,
) {
    let field = OverrideField::VolumetricFog;
    let global_quality = state
        .project
        .as_ref()
        .map(|project| project.fog_quality)
        .unwrap_or_default();
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Volumetric Fog",
            icon: component_icon(state, ComponentKind::VolumetricFog),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::VolumetricFog)),
        true,
        |ui| {
            egui::Grid::new("volumetric_fog")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = fog;
                    let mut responses = Vec::new();
                    let drag = |ui: &mut egui::Ui,
                                label: &str,
                                hover: &str,
                                value: &mut f32,
                                min: f32,
                                suffix: &str| {
                        ui.label(label).on_hover_text(hover);
                        let response = ui.add(
                            egui::DragValue::new(value)
                                .speed(0.01)
                                .range(min..=f32::MAX)
                                .suffix(suffix),
                        );
                        ui.end_row();
                        response
                    };

                    section_row(ui, "Volume");
                    ui.label("Size").on_hover_text(
                        "Полный размер объёма; Y — высота. Центр — в позиции объекта",
                    );
                    responses.push(axis_fields(
                        ui,
                        &mut value.size,
                        0.05,
                        engine_scene::MIN_FOG_EXTENT..=engine_scene::MAX_FOG_EXTENT,
                        " m",
                    ));
                    ui.end_row();
                    responses.push(drag(
                        ui,
                        "Edge softness",
                        "Расстояние от граней, на котором туман сходит на нет",
                        &mut value.edge_softness,
                        0.0,
                        " m",
                    ));
                    responses.push(drag(
                        ui,
                        "Height falloff",
                        "Насколько быстро туман редеет вверх; 0 — одинаковая плотность по высоте",
                        &mut value.height_falloff,
                        0.0,
                        " 1/m",
                    ));

                    section_row(ui, "Appearance");
                    ui.label("Color");
                    let mut picked = false;
                    let color = ui
                        .horizontal(|ui| {
                            picked = ui.color_edit_button_rgb(&mut value.color).changed();
                            let mut combined = None;
                            channel_fields(ui, &mut value.color, 0.0..=1.0, &mut combined);
                            combined.expect("цвет содержит три компонента")
                        })
                        .inner;
                    responses.push(color);
                    ui.end_row();
                    responses.push(drag(
                        ui,
                        "Density",
                        "Ослабление света на метр: как быстро туман скрывает то, что за ним",
                        &mut value.density,
                        0.0,
                        " 1/m",
                    ));
                    ui.label("Opacity")
                        .on_hover_text("Наибольшая доля фона, которую может закрыть туман");
                    responses.push(slider(ui, egui::Slider::new(&mut value.opacity, 0.0..=1.0)));
                    ui.end_row();

                    section_row(ui, "Animation");
                    responses.push(drag(
                        ui,
                        "Noise scale",
                        "Размер клубов",
                        &mut value.noise_scale,
                        engine_scene::MIN_FOG_EXTENT,
                        " m",
                    ));
                    ui.label("Noise strength")
                        .on_hover_text("0 — без клубов и видимого движения");
                    responses.push(slider(
                        ui,
                        egui::Slider::new(&mut value.noise_strength, 0.0..=1.0),
                    ));
                    ui.end_row();
                    responses.push(vec3_row(ui, "Wind", &mut value.wind, 0.01, " m/s"));
                    responses.push(drag(
                        ui,
                        "Turbulence",
                        "Скорость изменения формы клубов",
                        &mut value.turbulence,
                        0.0,
                        " m/s",
                    ));

                    section_row(ui, "Lighting");
                    responses.push(drag(
                        ui,
                        "Scattering",
                        "Яркость света солнца и ламп внутри тумана",
                        &mut value.scattering,
                        0.0,
                        "",
                    ));
                    let limit = engine_scene::MAX_FOG_ANISOTROPY;
                    ui.label("Anisotropy")
                        .on_hover_text("Больше нуля — туман светится в сторону источника");
                    responses.push(slider(
                        ui,
                        egui::Slider::new(&mut value.anisotropy, -limit..=limit),
                    ));
                    ui.end_row();
                    ui.label("Receive shadows")
                        .on_hover_text("Лучи солнца в тумане; не действует при качестве Low");
                    responses.push(ui.checkbox(&mut value.receive_shadows, ""));
                    ui.end_row();

                    section_row(ui, "Performance");
                    ui.label("Quality").on_hover_text(
                        "Global берёт Fog quality из Project Settings > General; остальные значения действуют только на этот объект",
                    );
                    let mut selected = false;
                    egui::ComboBox::from_id_salt("fog_quality")
                        .selected_text(fog_quality_mode_label(value.quality, global_quality))
                        .show_ui(ui, |ui| {
                            for option in [
                                engine_scene::FogQualityMode::Global,
                                engine_scene::FogQualityMode::Low,
                                engine_scene::FogQualityMode::Medium,
                                engine_scene::FogQualityMode::High,
                            ] {
                                selected |= ui
                                    .selectable_value(
                                        &mut value.quality,
                                        option,
                                        fog_quality_mode_label(option, global_quality),
                                    )
                                    .changed();
                            }
                        });
                    ui.end_row();

                    let response = responses
                        .into_iter()
                        .reduce(|left, right| left | right)
                        .expect("volumetric fog has fields");
                    let apply = |object: &mut SceneObject| object.volumetric_fog = Some(value);
                    if selected {
                        commit_list_change(state, id, apply);
                    } else {
                        commit_picker(state, ui, id, "volumetric_fog", picked, apply);
                        if !picked {
                            commit(state, id, "volumetric_fog", &response, apply);
                        }
                    }
                });
            if global_quality == engine_scene::FogQuality::Off {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Fog quality is Off in Project Settings > General: no fog is rendered",
                );
            }
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_volumetric_fog(id));
    }
    run_menu_action(state, id, ComponentKind::VolumetricFog, action);
}

fn fog_quality_mode_label(
    mode: engine_scene::FogQualityMode,
    global: engine_scene::FogQuality,
) -> &'static str {
    use engine_scene::{FogQuality, FogQualityMode};
    match (mode, global) {
        (FogQualityMode::Low, _) => "Low",
        (FogQualityMode::Medium, _) => "Medium",
        (FogQualityMode::High, _) => "High",
        (FogQualityMode::Global, FogQuality::Off) => "Global (Off)",
        (FogQualityMode::Global, FogQuality::Low) => "Global (Low)",
        (FogQualityMode::Global, FogQuality::Medium) => "Global (Medium)",
        (FogQualityMode::Global, FogQuality::High) => "Global (High)",
    }
}

const SPLINE_KINDS: [(SplineKind, &str); 3] = [
    (SplineKind::Linear, "Linear"),
    (SplineKind::CatmullRom, "Catmull-Rom"),
    (SplineKind::Bezier, "Bezier"),
];

/// Высота видимой части списка точек; остальные строки не строятся.
const SPLINE_LIST_HEIGHT: f32 = 220.0;

fn show_spline(ui: &mut egui::Ui, state: &mut EditorState, id: &str, spline: &SplineComponent) {
    let field = OverrideField::Spline;
    let menu = component_menu(state, id, ComponentKind::Spline);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Spline",
            icon: component_icon(state, ComponentKind::Spline),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("spline").num_columns(2).show(ui, |ui| {
                choice_row(
                    ui,
                    state,
                    id,
                    "Kind",
                    spline.kind,
                    &SPLINE_KINDS,
                    |object, kind| {
                        if let Some(spline) = &mut object.spline {
                            spline.convert_kind(kind);
                        }
                    },
                );
                ui.label("Closed");
                let mut closed = spline.closed;
                if ui.checkbox(&mut closed, "").changed() {
                    edit_spline(state, id, |spline| spline.closed = closed);
                }
                ui.end_row();
                ui.label("Length");
                let length = state.world_mut().and_then(|world| {
                    let handle = world.object_by_id(id)?.handle;
                    spline.length(world.world_matrix(handle)?).ok()?
                });
                ui.label(length.map_or_else(|| "—".to_owned(), |length| format!("{length:.3} m")))
                    .on_hover_text("World length, with the scale of the object and its parents");
                ui.end_row();
            });
            ui.horizontal(|ui| {
                let editing = scene_view::spline_tools::active(state);
                let button = egui::Button::new("Edit Points").selected(editing);
                if ui
                    .add(button)
                    .on_hover_text("Move, insert and delete points in Scene. Needs a visible Scene tab. Esc leaves the mode")
                    .clicked()
                {
                    scene_view::spline_tools::toggle(state);
                }
                if ui
                    .button("Add")
                    .on_hover_text("Add a point to the end")
                    .clicked()
                {
                    edit_spline(state, id, |spline| {
                        let point = next_spline_point(spline);
                        spline.points.push(point);
                    });
                }
                ui.weak(format!("{} points", spline.points.len()));
            });
            show_spline_points(ui, state, id, spline);
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_spline(id));
    }
    run_menu_action(state, id, ComponentKind::Spline, action);
}

/// Список точек. У Bézier точка занимает три строки: положение и две ручки.
fn show_spline_points(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    spline: &SplineComponent,
) {
    let lines = if spline.kind == SplineKind::Bezier {
        3
    } else {
        1
    };
    let height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt("spline_points")
        .max_height(SPLINE_LIST_HEIGHT)
        .auto_shrink([false, true])
        .show_rows(ui, height, spline.points.len() * lines, |ui, rows| {
            for row in rows {
                let (index, line) = (row / lines, row % lines);
                ui.push_id(row, |ui| {
                    ui.horizontal(|ui| {
                        let mut point = spline.points[index];
                        let (label, value) = match line {
                            0 => (format!("{index}"), &mut point.position),
                            1 => ("In".to_owned(), &mut point.in_tangent),
                            _ => ("Out".to_owned(), &mut point.out_tangent),
                        };
                        ui.add_sized([24.0, height], egui::Label::new(label));
                        let response = axis_fields(ui, value, 0.02, f32::MIN..=f32::MAX, "");
                        commit(state, id, "spline", &response, |object| {
                            if let Some(spline) = &mut object.spline {
                                spline.points[index] = point;
                            }
                        });
                        if line > 0 {
                            return;
                        }
                        let insert = egui::Button::new("+").small();
                        if ui
                            .add_enabled(index < spline.segment_count(), insert)
                            .on_hover_text("Insert a point after this one")
                            .clicked()
                        {
                            edit_spline(state, id, |spline| {
                                spline.split_segment(index, 0.5);
                            });
                        }
                        if ui.small_button("×").on_hover_text("Delete point").clicked() {
                            edit_spline(state, id, |spline| {
                                spline.points.remove(index);
                            });
                        }
                    });
                });
            }
        });
}

/// Отдельная запись истории с правкой сплайна объекта.
fn edit_spline(state: &mut EditorState, id: &str, change: impl FnOnce(&mut SplineComponent)) {
    commit_list_change(state, id, |object| {
        if let Some(spline) = &mut object.spline {
            change(spline);
        }
    });
}

/// Точка для кнопки Add: продолжает последний отрезок, у Bézier — с ручками вдоль него.
fn next_spline_point(spline: &SplineComponent) -> SplinePoint {
    let position = |index: usize| glam::Vec3::from_array(spline.points[index].position);
    let count = spline.points.len();
    if count == 0 {
        return SplinePoint::default();
    }
    let step = if count > 1 {
        position(count - 1) - position(count - 2)
    } else {
        glam::Vec3::X
    };
    let mut point = SplinePoint::new((position(count - 1) + step).to_array());
    if spline.kind == SplineKind::Bezier {
        point.in_tangent = (step / -3.0).to_array();
        point.out_tangent = (step / 3.0).to_array();
    }
    point
}

/// Строка материала ленты. Пустой вариант убирает материал; `Some(None)` — выбран он.
fn ribbon_material_row(
    ui: &mut egui::Ui,
    state: &EditorState,
    salt: &str,
    material: Option<&VirtualPath>,
) -> Option<String> {
    let mut options = vec![String::new()];
    options.extend(state.assets_of_kind(AssetKind::Material));
    ui.label("Material")
        .on_hover_text("Lit .rvemat; ribbons ignore custom shaders. Empty: white Lit");
    let choice = asset_picker(
        ui,
        salt,
        material.map_or("", |path| path.as_str()),
        &options,
    );
    ui.end_row();
    choice
}

/// Строка цвета ленты с альфой. Возвращает признак выбора в палитре и ответ полей.
fn ribbon_color_rows(ui: &mut egui::Ui, color: &mut [f32; 4]) -> (bool, egui::Response) {
    let [red, green, blue, alpha] = color;
    let mut rgb = [*red, *green, *blue];
    let (picked, response) = color_row(ui, "Color", &mut rgb);
    [*red, *green, *blue] = rgb;
    let alpha = slider_row(ui, "Alpha", egui::Slider::new(alpha, 0.0..=1.0));
    (picked, response | alpha)
}

fn show_spline_mesh(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    mesh: &SplineMeshComponent,
) {
    let field = OverrideField::SplineMesh;
    let menu = component_menu(state, id, ComponentKind::SplineMesh);
    let mut material = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Spline Mesh",
            icon: component_icon(state, ComponentKind::SplineMesh),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("spline_mesh")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = mesh.clone();
                    material = ribbon_material_row(
                        ui,
                        state,
                        "spline_mesh_material",
                        mesh.material.as_ref(),
                    );
                    ui.label("Visible");
                    let visible = ui.checkbox(&mut value.visible, "");
                    ui.end_row();
                    let size = drag_row(
                        ui,
                        "Width",
                        &mut value.width,
                        0.01,
                        f32::MIN_POSITIVE..=f32::MAX,
                        " m",
                    ) | drag_row(
                        ui,
                        "Segment length",
                        &mut value.segment_length,
                        0.01,
                        0.02..=10.0,
                        " m",
                    ) | drag_row(
                        ui,
                        "Tile length",
                        &mut value.tile_length,
                        0.01,
                        0.0..=f32::MAX,
                        " m",
                    )
                    .on_hover_text("Metres per texture repeat; 0 stretches it over the ribbon");
                    let (picked, color) = ribbon_color_rows(ui, &mut value.color);
                    let apply = |object: &mut SceneObject| object.spline_mesh = Some(value.clone());
                    commit_picker(state, ui, id, "spline_mesh", picked, apply);
                    commit(state, id, "spline_mesh", &(visible | size | color), apply);
                });
        },
    );
    if let Some(material) = material
        && let Some(material) = chosen_material(state, &material)
    {
        let mesh = SplineMeshComponent {
            material,
            ..mesh.clone()
        };
        state.edit_scene(|scene| scene.set_component(id, Component::SplineMesh(mesh)));
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_spline_mesh(id));
    }
    run_menu_action(state, id, ComponentKind::SplineMesh, action);
}

/// Выбор материала: пустой путь убирает его; `None` — путь некорректен.
fn chosen_material(state: &mut EditorState, path: &str) -> Option<Option<VirtualPath>> {
    if path.is_empty() {
        return Some(None);
    }
    parse_path(state, path).map(Some)
}

const TRAIL_SOURCES: [(TrailSource, &str); 2] = [
    (TrailSource::Points, "Points"),
    (TrailSource::Blade, "Blade"),
];

fn show_trail_renderer(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    trail: &TrailRendererComponent,
) {
    let field = OverrideField::TrailRenderer;
    let menu = component_menu(state, id, ComponentKind::TrailRenderer);
    let mut material = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Trail Renderer",
            icon: component_icon(state, ComponentKind::TrailRenderer),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("trail_renderer")
                .num_columns(2)
                .show(ui, |ui| {
                    choice_row(
                        ui,
                        state,
                        id,
                        "Source",
                        trail.source,
                        &TRAIL_SOURCES,
                        |object, source| {
                            if let Some(trail) = &mut object.trail_renderer {
                                trail.source = source;
                            }
                        },
                    );
                    let mut value = trail.clone();
                    material =
                        ribbon_material_row(ui, state, "trail_material", trail.material.as_ref());
                    ui.label("Emitting");
                    let mut response = ui.checkbox(&mut value.emitting, "");
                    ui.end_row();
                    if trail.source == TrailSource::Blade {
                        response |= vec3_row(ui, "Blade start", &mut value.blade_start, 0.01, "");
                        response |= vec3_row(ui, "Blade end", &mut value.blade_end, 0.01, "");
                    } else {
                        response |= drag_row(
                            ui,
                            "Width",
                            &mut value.width,
                            0.005,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        );
                        response |= drag_row(
                            ui,
                            "Surface offset",
                            &mut value.surface_offset,
                            0.001,
                            0.0..=f32::MAX,
                            " m",
                        );
                    }
                    let farthest = value.break_distance.next_down().min(10.0);
                    response |= drag_row(
                        ui,
                        "Min distance",
                        &mut value.min_distance,
                        0.005,
                        0.001..=farthest,
                        " m",
                    );
                    response |= drag_row(
                        ui,
                        "Break distance",
                        &mut value.break_distance,
                        0.05,
                        value.min_distance.next_up()..=f32::MAX,
                        " m",
                    );
                    response |= drag_row(
                        ui,
                        "Lifetime",
                        &mut value.lifetime,
                        0.05,
                        f32::MIN_POSITIVE..=f32::MAX,
                        " s",
                    );
                    response |= drag_row(
                        ui,
                        "Fade time",
                        &mut value.fade_time,
                        0.05,
                        0.0..=value.lifetime,
                        " s",
                    );
                    ui.label("Max points");
                    response |= ui.add(
                        egui::DragValue::new(&mut value.max_points)
                            .range(2..=engine_scene::MAX_TRAIL_POINTS),
                    );
                    ui.end_row();
                    response |= drag_row(
                        ui,
                        "Tile length",
                        &mut value.tile_length,
                        0.01,
                        0.0..=f32::MAX,
                        " m",
                    )
                    .on_hover_text("Metres per texture repeat; 0 stretches it over the section");
                    let (picked, color) = ribbon_color_rows(ui, &mut value.color);
                    response |= color;
                    let apply =
                        |object: &mut SceneObject| object.trail_renderer = Some(value.clone());
                    commit_picker(state, ui, id, "trail_renderer", picked, apply);
                    commit(state, id, "trail_renderer", &response, apply);
                });
        },
    );
    if let Some(material) = material
        && let Some(material) = chosen_material(state, &material)
    {
        let trail = TrailRendererComponent {
            material,
            ..trail.clone()
        };
        state.edit_scene(|scene| scene.set_component(id, Component::TrailRenderer(trail)));
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_trail_renderer(id));
    }
    run_menu_action(state, id, ComponentKind::TrailRenderer, action);
}

/// Применяет добавление или удаление элемента отдельной записью истории: правка без ключа
/// объединения не сливается с предыдущим перетаскиванием и завершает его.
fn commit_list_change(state: &mut EditorState, id: &str, change: impl FnOnce(&mut SceneObject)) {
    state.edit_scene(|scene| {
        scene.edit_object(id, None, |object| {
            change(object);
            Ok(())
        })
    });
}

/// Наименьшая длительность цикла, при которой все выбросы остаются внутри него (`time < duration`).
fn particle_duration_min(bursts: &[engine_scene::ParticleBurstComponent]) -> f32 {
    bursts
        .iter()
        .map(|burst| burst.time.next_up())
        .fold(0.001, f32::max)
}

/// Наибольшее время выброса: engine-scene требует `time < duration`.
fn particle_burst_time_max(duration: f32) -> f32 {
    duration.next_down().max(0.0)
}

/// Новый выброс в начале цикла.
fn add_particle_burst(emitter: &mut engine_scene::ParticleEmitterComponent) {
    emitter.bursts.push(engine_scene::ParticleBurstComponent {
        time: 0.0,
        count: 10,
    });
}

/// Допустимое время ключа `index`: строго между соседями и внутри [0, 1].
fn particle_color_key_time_range(
    keys: &[engine_scene::ParticleColorKeyComponent],
    index: usize,
) -> std::ops::RangeInclusive<f32> {
    particle_key_time_range(
        index.checked_sub(1).map(|previous| keys[previous].time),
        keys.get(index + 1).map(|next| next.time),
    )
}

/// Допустимое время ключа кривой между временами его соседей.
fn particle_key_time_range(
    previous: Option<f32>,
    next: Option<f32>,
) -> std::ops::RangeInclusive<f32> {
    previous.map_or(0.0, f32::next_up)..=next.map_or(1.0, f32::next_down)
}

/// Добавляет ключ размера, если их меньше [`engine_scene::MAX_PARTICLE_CURVE_KEYS`]: в самый
/// широкий промежуток кривой, как [`add_particle_color_key`]. Размер берётся с кривой, поэтому
/// новый ключ её не меняет; пустая кривая получает 1 в начале.
fn add_particle_size_key(keys: &mut Vec<engine_scene::ParticleSizeKeyComponent>) {
    if keys.len() >= engine_scene::MAX_PARTICLE_CURVE_KEYS {
        return;
    }
    let (Some(first), Some(last)) = (keys.first().copied(), keys.last().copied()) else {
        keys.push(engine_scene::ParticleSizeKeyComponent {
            time: 0.0,
            size: 1.0,
        });
        return;
    };
    // (ширина промежутка, позиция вставки, время, размер)
    let mut best = (first.time, 0, 0.0, first.size);
    for (index, pair) in keys.windows(2).enumerate() {
        let width = pair[1].time - pair[0].time;
        if width > best.0 {
            best = (
                width,
                index + 1,
                pair[0].time + width * 0.5,
                (pair[0].size + pair[1].size) * 0.5,
            );
        }
    }
    if 1.0 - last.time > best.0 {
        best = (1.0 - last.time, keys.len(), 1.0, last.size);
    }
    let (_, index, time, size) = best;
    keys.insert(index, engine_scene::ParticleSizeKeyComponent { time, size });
}

/// Почему частицы объекта не могут рисовать его модель; `None` — могут.
fn particle_mesh_problem(object: &SceneObject) -> Option<&'static str> {
    if object.mesh_renderer.is_none() {
        Some("Добавьте объекту Mesh Renderer: частицы рисуют его модель")
    } else if object.animator.is_some() {
        Some("Частицы-меши несовместимы с Animator")
    } else if object.lod_group.is_some() {
        Some("Частицы-меши несовместимы с LOD Group")
    } else {
        None
    }
}

/// Добавляет ключ цвета в самый широкий промежуток кривой: на край [0, 1] с цветом
/// ближайшего ключа или в середину между ключами с их средним цветом. Пустая кривая получает
/// белый непрозрачный ключ в 0. Возвращает `false`, если ключей уже максимум.
fn add_particle_color_key(keys: &mut Vec<engine_scene::ParticleColorKeyComponent>) -> bool {
    if keys.len() >= engine_scene::MAX_PARTICLE_CURVE_KEYS {
        return false;
    }
    let (Some(first), Some(last)) = (keys.first().copied(), keys.last().copied()) else {
        keys.push(engine_scene::ParticleColorKeyComponent {
            time: 0.0,
            color: [1.0; 4],
        });
        return true;
    };
    // (ширина промежутка, позиция вставки, ключ)
    let mut best = (
        first.time,
        0,
        engine_scene::ParticleColorKeyComponent {
            time: 0.0,
            color: first.color,
        },
    );
    for (index, pair) in keys.windows(2).enumerate() {
        let width = pair[1].time - pair[0].time;
        if width > best.0 {
            let mut color = [0.0; 4];
            for (channel, value) in color.iter_mut().enumerate() {
                *value = (pair[0].color[channel] + pair[1].color[channel]) * 0.5;
            }
            best = (
                width,
                index + 1,
                engine_scene::ParticleColorKeyComponent {
                    time: (pair[0].time + pair[1].time) * 0.5,
                    color,
                },
            );
        }
    }
    if 1.0 - last.time > best.0 {
        best = (
            1.0 - last.time,
            keys.len(),
            engine_scene::ParticleColorKeyComponent {
                time: 1.0,
                color: last.color,
            },
        );
    }
    // У проверенной кривой из ≤ 3 ключей в [0, 1] самый широкий промежуток не уже 1/3,
    // поэтому новый ключ строго отделён от соседей.
    let (_, index, key) = best;
    keys.insert(index, key);
    true
}

/// Цвет из палитры в пределах engine-scene: каналы не отрицательные, альфа в [0, 1].
fn clamp_particle_color([red, green, blue, alpha]: [f32; 4]) -> [f32; 4] {
    [
        red.max(0.0),
        green.max(0.0),
        blue.max(0.0),
        alpha.clamp(0.0, 1.0),
    ]
}

/// Строка диапазона `[min, max]` в сетке инспектора: значение выбирается случайно между границами.
fn range_row(
    ui: &mut egui::Ui,
    label: &str,
    range: &mut [f32; 2],
    speed: f64,
    suffix: &str,
) -> egui::Response {
    ui.label(label)
        .on_hover_text("Случайное значение между min и max");
    let response = ui
        .horizontal(|ui| {
            let [low, high] = range;
            let low = ui.add(
                egui::DragValue::new(low)
                    .speed(speed)
                    .prefix("min ")
                    .suffix(suffix),
            );
            let high = ui.add(
                egui::DragValue::new(high)
                    .speed(speed)
                    .prefix("max ")
                    .suffix(suffix),
            );
            low | high
        })
        .inner;
    ui.end_row();
    response
}

fn particle_blend_label(blend: engine_scene::ParticleBlendMode) -> &'static str {
    match blend {
        engine_scene::ParticleBlendMode::Additive => "Additive",
        engine_scene::ParticleBlendMode::Alpha => "Alpha",
    }
}

fn particle_render_mode_label(mode: ParticleRenderMode) -> &'static str {
    match mode {
        ParticleRenderMode::Billboard => "Billboard",
        ParticleRenderMode::Mesh => "Mesh",
    }
}

fn particle_shape_options() -> [engine_scene::ParticleShapeComponent; 5] {
    [
        engine_scene::ParticleShapeComponent::Point {},
        engine_scene::ParticleShapeComponent::Sphere { radius: 0.5 },
        engine_scene::ParticleShapeComponent::Cone {
            angle: 0.3,
            radius: 0.1,
        },
        engine_scene::ParticleShapeComponent::Box {
            half_extents: [0.5; 3],
        },
        engine_scene::ParticleShapeComponent::Segment {
            length: 2.0,
            angle: 0.3,
        },
    ]
}

fn particle_shape_label(shape: &engine_scene::ParticleShapeComponent) -> &'static str {
    match shape {
        engine_scene::ParticleShapeComponent::Point {} => "Point",
        engine_scene::ParticleShapeComponent::Sphere { .. } => "Sphere",
        engine_scene::ParticleShapeComponent::Cone { .. } => "Cone",
        engine_scene::ParticleShapeComponent::Box { .. } => "Box",
        engine_scene::ParticleShapeComponent::Segment { .. } => "Segment",
    }
}

fn audio_group_label(group: AudioGroup) -> &'static str {
    match group {
        AudioGroup::Master => "Master",
        AudioGroup::Music => "Music",
        AudioGroup::Effects => "Effects",
        AudioGroup::Ambient => "Ambient",
    }
}

fn audio_rolloff_label(rolloff: AudioRolloff) -> &'static str {
    match rolloff {
        AudioRolloff::Inverse => "Inverse",
        AudioRolloff::Linear => "Linear",
    }
}

fn show_spot_light(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    light: SpotLightComponent,
) {
    let field = OverrideField::SpotLight;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Spot Light",
            icon: component_icon(state, ComponentKind::SpotLight),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::SpotLight)),
        true,
        |ui| {
            egui::Grid::new("spot_light").num_columns(2).show(ui, |ui| {
                let mut value = light;
                let (picked, color) = color_row(ui, "Color", &mut value.color);
                ui.label("Intensity");
                let intensity = ui.add(
                    egui::DragValue::new(&mut value.intensity)
                        .speed(0.05)
                        .range(0.0..=f32::MAX),
                );
                ui.end_row();
                ui.label("Range");
                let range = ui.add(
                    egui::DragValue::new(&mut value.range)
                        .speed(0.05)
                        .range(f32::MIN_POSITIVE..=f32::MAX)
                        .suffix(" m"),
                );
                ui.end_row();
                // Внутренний конус не шире внешнего: границы слайдеров зависят друг от друга.
                let outer_angle = value.outer_angle_deg;
                let inner = slider_row(
                    ui,
                    "Inner Angle",
                    egui::Slider::new(&mut value.inner_angle_deg, 0.01..=outer_angle).suffix("°"),
                );
                let inner_angle = value.inner_angle_deg;
                let outer = slider_row(
                    ui,
                    "Outer Angle",
                    egui::Slider::new(&mut value.outer_angle_deg, inner_angle..=90.0).suffix("°"),
                );
                ui.label("Shadows");
                let shadows = ui.checkbox(&mut value.shadows, "");
                ui.end_row();
                let response = color | intensity | range | inner | outer | shadows;
                commit_picker(state, ui, id, "spot_light", picked, |object| {
                    object.spot_light = Some(value);
                });
                if !picked {
                    commit(state, id, "spot_light", &response, |object| {
                        object.spot_light = Some(value);
                    });
                }
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_spot_light(id));
    }
    run_menu_action(state, id, ComponentKind::SpotLight, action);
}

fn show_projector(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    projector: &ProjectorComponent,
) {
    let field = OverrideField::Projector;
    // Выбранный вид источника без файла в сцене не хранится: его помнит Inspector.
    let source_id = egui::Id::new(("projector_source", id));
    let mut source = match projector.source() {
        ProjectorSourceKind::None => ui
            .data(|data| data.get_temp(source_id))
            .unwrap_or(ProjectorSourceKind::None),
        source => source,
    };
    let shown_source = source;
    let mut files = vec![String::new()];
    match source {
        ProjectorSourceKind::None => {}
        ProjectorSourceKind::Image => files.extend(
            state
                .assets_of_kind(AssetKind::Texture)
                .into_iter()
                .filter(|path| path.to_ascii_lowercase().ends_with(".png")),
        ),
        ProjectorSourceKind::Video => files.extend(
            state
                .assets_of_kind(AssetKind::Other)
                .into_iter()
                .filter(|path| engine_scene::is_video_path(path)),
        ),
    }
    let mut value = projector.clone();
    let mut file_choice = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Projector",
            icon: component_icon(state, ComponentKind::Projector),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::Projector)),
        true,
        |ui| {
            egui::Grid::new("projector").num_columns(2).show(ui, |ui| {
                ui.label("Shape");
                egui::ComboBox::from_id_salt("projector_shape")
                    .selected_text(projector_shape_label(value.shape))
                    .show_ui(ui, |ui| {
                        for shape in [ProjectorShape::Cone, ProjectorShape::Rect] {
                            ui.selectable_value(
                                &mut value.shape,
                                shape,
                                projector_shape_label(shape),
                            );
                        }
                    });
                ui.end_row();
                ui.label("Source")
                    .on_hover_text("Картинка или видео; без файла луч белый");
                egui::ComboBox::from_id_salt("projector_source")
                    .selected_text(projector_source_label(source))
                    .show_ui(ui, |ui| {
                        for kind in [
                            ProjectorSourceKind::None,
                            ProjectorSourceKind::Image,
                            ProjectorSourceKind::Video,
                        ] {
                            ui.selectable_value(&mut source, kind, projector_source_label(kind));
                        }
                    });
                ui.end_row();
                if shown_source == ProjectorSourceKind::None {
                    return;
                }
                let current = projector.file().map_or("", |path| path.as_str());
                if shown_source == ProjectorSourceKind::Image {
                    ui.label("Image").on_hover_text("PNG");
                    file_choice = asset_picker(ui, "projector_image", current, &files);
                    ui.end_row();
                    return;
                }
                ui.label("Video")
                    .on_hover_text("MP4, M4V или MOV без звука; вне Play виден первый кадр");
                file_choice = asset_picker(ui, "projector_video", current, &files);
                ui.end_row();
                ui.label("Loop")
                    .on_hover_text("Без повтора остаётся последний кадр");
                ui.checkbox(&mut value.looped, "");
                ui.end_row();
                ui.label("Playing")
                    .on_hover_text("Выключенное видео стоит на текущем кадре");
                ui.checkbox(&mut value.playing, "");
                ui.end_row();
            });
        },
    );
    if source != shown_source {
        value = ProjectorComponent {
            shape: value.shape,
            ..Default::default()
        };
        ui.data_mut(|data| data.insert_temp(source_id, source));
    } else if let Some(path) = file_choice {
        let file = if path.is_empty() {
            None
        } else {
            parse_path(state, &path).or_else(|| projector.file().cloned())
        };
        match source {
            ProjectorSourceKind::Video => value.video = file,
            _ => value.image = file,
        }
        // После очистки файла поле остаётся на месте.
        ui.data_mut(|data| data.insert_temp(source_id, source));
    }
    if value != *projector {
        // set_component объявляет файл в [[assets]] сцены; прямая правка этого не делает.
        state.edit_scene(|scene| scene.set_component(id, Component::Projector(value)));
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.projector = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::Projector, action);
}

fn projector_shape_label(shape: ProjectorShape) -> &'static str {
    match shape {
        ProjectorShape::Cone => "Cone",
        ProjectorShape::Rect => "Rect",
    }
}

fn projector_source_label(source: ProjectorSourceKind) -> &'static str {
    match source {
        ProjectorSourceKind::None => "None",
        ProjectorSourceKind::Image => "Image",
        ProjectorSourceKind::Video => "Video",
    }
}

const COLLIDER_SHAPES: [(ColliderShape, &str); 5] = [
    (ColliderShape::Box, "Box"),
    (ColliderShape::Sphere, "Sphere"),
    (ColliderShape::Capsule, "Capsule"),
    (ColliderShape::ConvexMesh, "Convex Mesh"),
    (ColliderShape::TriangleMesh, "Triangle Mesh"),
];

const BODY_KINDS: [(RigidBodyKind, &str); 3] = [
    (RigidBodyKind::Static, "Static"),
    (RigidBodyKind::Kinematic, "Kinematic"),
    (RigidBodyKind::Dynamic, "Dynamic"),
];

/// Одна строка метки и числового поля; диапазон совпадает с проверкой документа.
fn drag_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    speed: f64,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) -> egui::Response {
    ui.label(label);
    let response = ui.add(
        egui::DragValue::new(value)
            .speed(speed)
            .range(range)
            .suffix(suffix),
    );
    ui.end_row();
    response
}

/// Вектор размеров: все компоненты должны быть больше нуля.
fn size_row(ui: &mut egui::Ui, label: &str, value: &mut [f32; 3]) -> egui::Response {
    ui.label(label);
    let response = axis_fields(ui, value, 0.02, f32::MIN_POSITIVE..=f32::MAX, "");
    ui.end_row();
    response
}

/// Выбор варианта перечисления. Это дискретная правка: применяется сразу, без объединения.
fn choice_row<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    label: &str,
    current: T,
    options: &[(T, &str)],
    change: impl FnOnce(&mut SceneObject, T),
) {
    ui.label(label);
    let mut chosen = current;
    let current_text = options
        .iter()
        .find(|(value, _)| *value == current)
        .map_or("", |(_, text)| *text);
    egui::ComboBox::from_id_salt((id, label))
        .selected_text(current_text)
        .show_ui(ui, |ui| {
            for (value, text) in options {
                ui.selectable_value(&mut chosen, *value, *text);
            }
        });
    ui.end_row();
    if chosen != current {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                change(object, chosen);
                Ok(())
            })
        });
    }
}

fn show_collider(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    object: &SceneObject,
    collider: ColliderComponent,
) {
    let id = object.id.as_str();
    let field = OverrideField::Collider;
    let menu = component_menu(state, id, ComponentKind::Collider);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Collider",
            icon: component_icon(state, ComponentKind::Collider),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("collider").num_columns(2).show(ui, |ui| {
                choice_row(
                    ui,
                    state,
                    id,
                    "Shape",
                    collider.shape,
                    &COLLIDER_SHAPES,
                    |object, shape| {
                        object.collider = Some(ColliderComponent {
                            shape,
                            ..collider.clone()
                        })
                    },
                );
                let mut value = collider.clone();
                let mut combined: Option<egui::Response> = None;
                match collider.shape {
                    ColliderShape::Box => {
                        let response = size_row(ui, "Half Extents", &mut value.half_extents);
                        merge_response(&mut combined, response);
                    }
                    ColliderShape::Sphere => {
                        let response = drag_row(
                            ui,
                            "Radius",
                            &mut value.radius,
                            0.01,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        );
                        merge_response(&mut combined, response);
                    }
                    ColliderShape::Capsule => {
                        let radius = drag_row(
                            ui,
                            "Radius",
                            &mut value.radius,
                            0.01,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        );
                        let height = drag_row(
                            ui,
                            "Height",
                            &mut value.height,
                            0.01,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        );
                        merge_response(&mut combined, radius | height);
                    }
                    ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => {}
                }
                let offset = vec3_row(ui, "Offset", &mut value.offset, 0.02, "");
                merge_response(&mut combined, offset);
                ui.label("Trigger");
                let trigger = ui.checkbox(&mut value.trigger, "");
                ui.end_row();
                merge_response(&mut combined, trigger);
                ui.label("Material").on_hover_text(
                    "Physics material asset (.rvephysmat). When assigned, it replaces Friction and Restitution.",
                );
                let mut options = vec!["Inline".to_owned()];
                options.extend(state.assets_of_kind(AssetKind::PhysicsMaterial));
                let current = collider
                    .material
                    .as_ref()
                    .map(|path| path.as_str())
                    .unwrap_or("Inline");
                if let Some(chosen) = asset_picker(ui, "collider_material", current, &options) {
                    let material = if chosen == "Inline" {
                        Some(None)
                    } else {
                        parse_path(state, &chosen).map(Some)
                    };
                    if let Some(material) = material {
                        state.edit_scene(|scene| scene.set_collider_material(id, material));
                    }
                }
                ui.end_row();
                if value.material.is_none() {
                    let friction =
                        drag_row(ui, "Friction", &mut value.friction, 0.01, 0.0..=f32::MAX, "");
                    merge_response(&mut combined, friction);
                    let restitution = slider_row(
                        ui,
                        "Restitution",
                        egui::Slider::new(&mut value.restitution, 0.0..=1.0),
                    )
                    .on_hover_text("Упругость: 0 — без отскока, 1 — без потери скорости");
                    merge_response(&mut combined, restitution);
                }
                if let Some(response) = combined {
                    commit(state, id, "collider", &response, |object| {
                        object.collider = Some(value);
                    });
                }
            });
            if let Some(error) = mesh_geometry_error(state, object, collider.shape) {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    format!("Геометрия коллайдера не строится: {error}"),
                );
            }
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_physics_component(id, ComponentKind::Collider));
    }
    run_menu_action(state, id, ComponentKind::Collider, action);
}

/// Ошибка построения выпуклой оболочки или trimesh по модели; `None`, если форма строится
/// или модель ещё загружается.
fn mesh_geometry_error(
    state: &mut EditorState,
    object: &SceneObject,
    shape: ColliderShape,
) -> Option<String> {
    if !matches!(
        shape,
        ColliderShape::ConvexMesh | ColliderShape::TriangleMesh
    ) {
        return None;
    }
    let path = object.mesh_renderer.as_ref()?.model.as_str().to_owned();
    let model = state.models.get(&path).cloned()?;
    let built = if shape == ColliderShape::ConvexMesh {
        state.collider_cache.hull(&path, &model).map(|_| ())
    } else {
        state.collider_cache.mesh(&path, &model).map(|_| ())
    };
    built.err()
}

fn show_rigid_body(ui: &mut egui::Ui, state: &mut EditorState, id: &str, body: RigidBodyComponent) {
    let field = OverrideField::RigidBody;
    let menu = component_menu(state, id, ComponentKind::RigidBody);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Rigid Body",
            icon: component_icon(state, ComponentKind::RigidBody),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("rigid_body").num_columns(2).show(ui, |ui| {
                choice_row(
                    ui,
                    state,
                    id,
                    "Kind",
                    body.kind,
                    &BODY_KINDS,
                    |object, kind| object.rigid_body = Some(RigidBodyComponent { kind, ..body }),
                );
                use engine_scene::CcdMode;
                choice_row(
                    ui,
                    state,
                    id,
                    "CCD",
                    body.ccd,
                    &[
                        (CcdMode::Auto, "Auto (fast motion)"),
                        (CcdMode::Off, "Off (target only)"),
                        (CcdMode::On, "On (any motion)"),
                    ],
                    |object, ccd| object.rigid_body = Some(RigidBodyComponent { ccd, ..body }),
                );
                let mut value = body;
                let mut combined: Option<egui::Response> = None;
                let mass = drag_row(
                    ui,
                    "Mass",
                    &mut value.mass,
                    0.05,
                    f32::MIN_POSITIVE..=f32::MAX,
                    " kg",
                );
                merge_response(&mut combined, mass);
                let linear = drag_row(
                    ui,
                    "Linear Damping",
                    &mut value.linear_damping,
                    0.01,
                    0.0..=f32::MAX,
                    "",
                );
                merge_response(&mut combined, linear);
                let angular = drag_row(
                    ui,
                    "Angular Damping",
                    &mut value.angular_damping,
                    0.01,
                    0.0..=f32::MAX,
                    "",
                );
                merge_response(&mut combined, angular);
                let gravity = drag_row(
                    ui,
                    "Gravity Scale",
                    &mut value.gravity_scale,
                    0.01,
                    -f32::MAX..=f32::MAX,
                    "",
                );
                merge_response(&mut combined, gravity);
                ui.label("Lock Rotation");
                let lock = ui.checkbox(&mut value.lock_rotation, "");
                ui.end_row();
                merge_response(&mut combined, lock);
                if let Some(response) = combined {
                    commit(state, id, "rigid_body", &response, |object| {
                        object.rigid_body = Some(value);
                    });
                }
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_physics_component(id, ComponentKind::RigidBody));
    }
    run_menu_action(state, id, ComponentKind::RigidBody, action);
}

const JOINT_KINDS: [(JointType, &str); 5] = [
    (JointType::Fixed, "Fixed"),
    (JointType::BallSocket, "Ball Socket"),
    (JointType::Hinge, "Hinge"),
    (JointType::Distance, "Distance"),
    (JointType::Spring, "Spring"),
];

/// Необязательное число больше нуля: флажок включает поле со значением `default`.
fn optional_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<f32>,
    default: f32,
    suffix: &str,
) -> egui::Response {
    ui.label(label);
    let response = ui
        .horizontal(|ui| {
            let mut enabled = value.is_some();
            let mut response = ui.checkbox(&mut enabled, "");
            if enabled != value.is_some() {
                *value = enabled.then_some(default);
            }
            if let Some(value) = value {
                response |= ui.add(
                    egui::DragValue::new(value)
                        .speed(1.0)
                        .range(f32::MIN_POSITIVE..=f32::MAX)
                        .suffix(suffix),
                );
            }
            response
        })
        .inner;
    ui.end_row();
    response
}

fn show_joint(ui: &mut egui::Ui, state: &mut EditorState, id: &str, joint: &JointComponent) {
    let field = OverrideField::Joint;
    let menu = component_menu(state, id, ComponentKind::Joint);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Joint",
            icon: component_icon(state, ComponentKind::Joint),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        true,
        |ui| {
            egui::Grid::new("joint").num_columns(2).show(ui, |ui| {
                choice_row(
                    ui,
                    state,
                    id,
                    "Kind",
                    joint.kind,
                    &JOINT_KINDS,
                    |object, kind| {
                        object.joint = Some(JointComponent {
                            kind,
                            ..joint.clone()
                        })
                    },
                );
                let mut value = joint.clone();
                let mut combined: Option<egui::Response> = None;

                ui.label("Connected").on_hover_text(
                    "Second object with a Collider. None attaches the joint to the world.",
                );
                let spec = ParamSpec {
                    name: "connected".to_owned(),
                    kind: ParamKind::Component(ScriptComponentKind::Collider),
                    default: ParamValue::Object(String::new()),
                    min: None,
                    max: None,
                    label: None,
                };
                let mut target = ParamValue::Object(joint.connected.clone().unwrap_or_default());
                let connected = ui
                    .horizontal(|ui| ref_field(ui, state, id, &spec, &mut target))
                    .inner;
                ui.end_row();
                if let ParamValue::Object(target) = target {
                    value.connected = (!target.is_empty()).then_some(target);
                }
                merge_response(&mut combined, connected);

                let anchor = vec3_row(ui, "Anchor", &mut value.anchor, 0.02, "");
                merge_response(&mut combined, anchor);
                ui.label("Connected Anchor").on_hover_text(
                    "Local to the connected object, or a world position without one. Off: the point where Anchor is when the joint is created.",
                );
                ui.horizontal(|ui| {
                    let mut enabled = value.connected_anchor.is_some();
                    merge_response(&mut combined, ui.checkbox(&mut enabled, ""));
                    if enabled != value.connected_anchor.is_some() {
                        value.connected_anchor = enabled.then_some([0.0; 3]);
                    }
                    if let Some(point) = &mut value.connected_anchor {
                        let response = axis_fields(ui, point, 0.02, f32::MIN..=f32::MAX, "");
                        merge_response(&mut combined, response);
                    }
                });
                ui.end_row();

                match joint.kind {
                    JointType::Fixed | JointType::BallSocket => {}
                    JointType::Hinge => {
                        let axis = vec3_row(ui, "Axis", &mut value.axis, 0.02, "");
                        merge_response(&mut combined, axis);
                        ui.label("Limits");
                        ui.horizontal(|ui| {
                            let mut enabled = value.limits_deg.is_some();
                            merge_response(&mut combined, ui.checkbox(&mut enabled, ""));
                            if enabled != value.limits_deg.is_some() {
                                value.limits_deg = enabled.then_some([-45.0, 45.0]);
                            }
                            if let Some([min, max]) = &mut value.limits_deg {
                                let lower = egui::DragValue::new(min)
                                    .speed(0.5)
                                    .range(-180.0..=*max)
                                    .suffix("°");
                                merge_response(&mut combined, ui.add(lower));
                                let upper = egui::DragValue::new(max)
                                    .speed(0.5)
                                    .range(*min..=180.0)
                                    .suffix("°");
                                merge_response(&mut combined, ui.add(upper));
                            }
                        });
                        ui.end_row();
                        let speed = drag_row(
                            ui,
                            "Motor Speed",
                            &mut value.motor_speed_deg,
                            1.0,
                            -f32::MAX..=f32::MAX,
                            " °/s",
                        );
                        let torque = drag_row(
                            ui,
                            "Motor Max Torque",
                            &mut value.motor_max_torque,
                            0.1,
                            0.0..=f32::MAX,
                            " N·m",
                        )
                        .on_hover_text("0 turns the motor off");
                        merge_response(&mut combined, speed | torque);
                    }
                    JointType::Distance => {
                        let max = value.max_distance;
                        let lower = drag_row(
                            ui,
                            "Min Distance",
                            &mut value.min_distance,
                            0.02,
                            0.0..=max,
                            " m",
                        );
                        let min = value.min_distance;
                        let upper = drag_row(
                            ui,
                            "Max Distance",
                            &mut value.max_distance,
                            0.02,
                            min..=f32::MAX,
                            " m",
                        );
                        merge_response(&mut combined, lower | upper);
                    }
                    JointType::Spring => {
                        for (label, number, speed, suffix) in [
                            ("Rest Length", &mut value.rest_length, 0.02, " m"),
                            ("Stiffness", &mut value.stiffness, 1.0, " N/m"),
                            ("Damping", &mut value.damping, 0.1, " N·s/m"),
                        ] {
                            let response =
                                drag_row(ui, label, number, speed, 0.0..=f32::MAX, suffix);
                            merge_response(&mut combined, response);
                        }
                    }
                }

                ui.label("Collide Connected");
                let collide = ui.checkbox(&mut value.collide_connected, "");
                ui.end_row();
                merge_response(&mut combined, collide);
                let force = optional_row(ui, "Break Force", &mut value.break_force, 1000.0, " N");
                let torque =
                    optional_row(ui, "Break Torque", &mut value.break_torque, 1000.0, " N·m");
                merge_response(&mut combined, force | torque);
                if let Some(response) = combined {
                    commit(state, id, "joint", &response, |object| {
                        object.joint = Some(value);
                    });
                }
            });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| scene.remove_physics_component(id, ComponentKind::Joint));
    }
    run_menu_action(state, id, ComponentKind::Joint, action);
}

fn show_character_controller(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    controller: CharacterControllerComponent,
    removable: bool,
) {
    let field = OverrideField::CharacterController;
    let menu = component_menu(state, id, ComponentKind::CharacterController);
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Character Controller",
            icon: component_icon(state, ComponentKind::CharacterController),
        },
        id,
        mark(state, id, field.clone()),
        Some(menu),
        removable,
        |ui| {
            egui::Grid::new("character_controller")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut value = controller;
                    let mut combined: Option<egui::Response> = None;
                    type Field<'a> = (
                        &'a str,
                        &'a mut f32,
                        f64,
                        std::ops::RangeInclusive<f32>,
                        &'a str,
                    );
                    section_row(ui, "Capsule");
                    let capsule: [Field; 3] = [
                        (
                            "Radius",
                            &mut value.radius,
                            0.01,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        ),
                        (
                            "Height",
                            &mut value.height,
                            0.01,
                            f32::MIN_POSITIVE..=f32::MAX,
                            " m",
                        ),
                        ("Skin", &mut value.skin, 0.001, 0.0..=f32::MAX, " m"),
                    ];
                    for (label, field, speed, range, suffix) in capsule {
                        merge_response(
                            &mut combined,
                            drag_row(ui, label, field, speed, range, suffix),
                        );
                    }
                    section_row(ui, "Movement");
                    merge_response(
                        &mut combined,
                        slider_row(
                            ui,
                            "Max Slope",
                            egui::Slider::new(&mut value.max_slope_deg, 0.01..=89.99).suffix("°"),
                        ),
                    );
                    let movement: [Field; 4] = [
                        (
                            "Step Height",
                            &mut value.step_height,
                            0.01,
                            0.0..=f32::MAX,
                            " m",
                        ),
                        (
                            "Snap Distance",
                            &mut value.snap_distance,
                            0.01,
                            0.0..=f32::MAX,
                            " m",
                        ),
                        (
                            "Jump Height",
                            &mut value.jump_height,
                            0.05,
                            0.0..=f32::MAX,
                            " m",
                        ),
                        (
                            "Push Strength",
                            &mut value.push_strength,
                            0.05,
                            0.0..=f32::MAX,
                            "",
                        ),
                    ];
                    for (label, field, speed, range, suffix) in movement {
                        merge_response(
                            &mut combined,
                            drag_row(ui, label, field, speed, range, suffix),
                        );
                    }
                    section_row(ui, "Gravity");
                    ui.label("Use Gravity");
                    let use_gravity = ui.checkbox(&mut value.use_gravity, "");
                    ui.end_row();
                    merge_response(&mut combined, use_gravity);
                    merge_response(
                        &mut combined,
                        drag_row(
                            ui,
                            "Gravity Scale",
                            &mut value.gravity_scale,
                            0.01,
                            0.0..=f32::MAX,
                            "",
                        ),
                    );
                    if let Some(response) = combined {
                        commit(state, id, "character_controller", &response, |object| {
                            object.character_controller = Some(value);
                        });
                    }
                });
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.remove_physics_component(id, ComponentKind::CharacterController)
        });
    }
    run_menu_action(state, id, ComponentKind::CharacterController, action);
}

fn show_environment(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    environment: &EnvironmentComponent,
) {
    let field = OverrideField::Environment;
    let action = component_header(
        ui,
        HeaderTitle {
            text: "Environment",
            icon: component_icon(state, ComponentKind::Environment),
        },
        id,
        mark(state, id, field.clone()),
        Some(component_menu(state, id, ComponentKind::Environment)),
        true,
        |ui| {
            let mut value = environment.clone();
            let mut procedural = value.procedural.is_some();
            let mut hdr = value
                .hdr
                .as_ref()
                .map(|path| path.as_str().to_owned())
                .unwrap_or_default();
            let mut changed = false;
            let mut hdr_assets = state.assets_of_kind(AssetKind::Hdr);
            if !hdr.is_empty() && !hdr_assets.contains(&hdr) {
                hdr_assets.push(hdr.clone());
            }
            ui.horizontal(|ui| {
                changed |= ui
                    .radio_value(&mut procedural, true, "Procedural")
                    .changed();
                if ui
                    .add_enabled(
                        !hdr_assets.is_empty(),
                        egui::RadioButton::new(!procedural, "Radiance HDR"),
                    )
                    .clicked()
                {
                    procedural = false;
                    changed = true;
                }
                if !procedural && hdr_assets.is_empty() {
                    ui.label("Нет .hdr ресурсов");
                }
            });
            egui::Grid::new("environment_component")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Intensity");
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut value.intensity)
                                .speed(0.05)
                                .range(0.0..=f32::MAX),
                        )
                        .changed();
                    ui.end_row();
                    ui.label("Skybox");
                    changed |= ui.checkbox(&mut value.skybox, "").changed();
                    ui.end_row();
                    if procedural {
                        let sky = value.procedural.get_or_insert(ProceduralSkyComponent {
                            zenith_color: [0.18, 0.32, 0.58],
                            horizon_color: [0.68, 0.74, 0.82],
                            ground_color: [0.12, 0.11, 0.10],
                            sun_size_deg: 1.0,
                            sun_intensity: 1.0,
                        });
                        let (picked, zenith) = color_row(ui, "Zenith", &mut sky.zenith_color);
                        changed |= picked || zenith.changed();
                        let (picked, horizon) = color_row(ui, "Horizon", &mut sky.horizon_color);
                        changed |= picked || horizon.changed();
                        let (picked, ground) = color_row(ui, "Ground", &mut sky.ground_color);
                        changed |= picked || ground.changed();
                        // Логарифмическая шкала: типичные размеры солнца — единицы градусов.
                        changed |= slider_row(
                            ui,
                            "Sun Size",
                            egui::Slider::new(&mut sky.sun_size_deg, 0.001..=180.0)
                                .logarithmic(true)
                                .custom_formatter(decimals(3))
                                .suffix("°"),
                        )
                        .changed();
                        ui.label("Sun Intensity");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut sky.sun_intensity)
                                    .speed(0.05)
                                    .range(0.0..=f32::MAX),
                            )
                            .changed();
                        ui.end_row();
                    } else {
                        ui.label("HDR Panorama");
                        if let Some(path) = asset_picker(ui, "environment_hdr", &hdr, &hdr_assets) {
                            hdr = path;
                            changed = true;
                        }
                        ui.end_row();
                    }
                });
            value.procedural =
                procedural.then_some(value.procedural.unwrap_or(ProceduralSkyComponent {
                    zenith_color: [0.18, 0.32, 0.58],
                    horizon_color: [0.68, 0.74, 0.82],
                    ground_color: [0.12, 0.11, 0.10],
                    sun_size_deg: 1.0,
                    sun_intensity: 1.0,
                }));
            value.hdr = if procedural || hdr.is_empty() {
                None
            } else {
                parse_path(state, &hdr)
            };
            if changed {
                value.intensity = if value.intensity.is_finite() {
                    value.intensity.max(0.0)
                } else {
                    0.0
                };
                if let Some(sky) = &mut value.procedural {
                    for color in [
                        &mut sky.zenith_color,
                        &mut sky.horizon_color,
                        &mut sky.ground_color,
                    ] {
                        for channel in color {
                            *channel = if channel.is_finite() {
                                channel.max(0.0)
                            } else {
                                0.0
                            };
                        }
                    }
                    sky.sun_size_deg = sky.sun_size_deg.clamp(0.001, 180.0);
                    sky.sun_intensity = if sky.sun_intensity.is_finite() {
                        sky.sun_intensity.max(0.0)
                    } else {
                        0.0
                    };
                }
                if procedural || value.hdr.is_some() {
                    let key = format!("{id}/environment");
                    state.edit_scene(|scene| {
                        scene.edit_object(id, Some(&key), |object| {
                            object.environment = Some(value);
                            Ok(())
                        })
                    });
                }
            }
        },
    );
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.environment = None;
                Ok(())
            })
        });
    }
    run_menu_action(state, id, ComponentKind::Environment, action);
}

fn show_lite_script(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    object: &SceneObject,
    index: usize,
) {
    let id = object.id.as_str();
    let script = &object.lite_scripts[index];
    let title = format!("Lua: {}", script.path.as_str());
    let schema = state.lite_schema(script.path.as_str());
    let field = OverrideField::LiteParams(script.path.clone());
    let mut params = script.params.clone();
    let mut params_response = None;
    let mut reset = None;
    let mut enabled = script.enabled;
    let mut enabled_response = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: &title,
            icon: state.icons.get(icons::SCRIPT_ICON),
        },
        (id, index),
        mark(state, id, field.clone()),
        None,
        true,
        |ui| {
            enabled_response = Some(ui.checkbox(&mut enabled, "Enabled"));
            match &schema {
                Ok(Some(schema)) => {
                    params_response = schema_params_ui(
                        ui,
                        state,
                        id,
                        ("lite", id, index),
                        schema,
                        &mut params,
                        &mut reset,
                    );
                }
                Ok(None) => params_response = params_ui(ui, ("lite", id, index), &mut params),
                Err(_) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Ошибка схемы properties, см. Console",
                    );
                    params_response = params_ui(ui, ("lite", id, index), &mut params);
                }
            }
        },
    );
    if let Some(response) = &enabled_response {
        let key = format!("lite-enabled-{index}");
        commit(state, id, &key, response, |object| {
            object.lite_scripts[index].enabled = enabled;
        });
    }
    if let Some((name, default)) = reset {
        let base_has_param = default.is_some()
            && prefab_base_object(state, id).is_some_and(|base| {
                base.lite_scripts.get(index).is_some_and(|base_script| {
                    base_script.path == script.path && base_script.params.contains_key(&name)
                })
            });
        reset_schema_param(&mut params, &name, default, base_has_param);
    }
    if let Some(response) = &params_response {
        let key = format!("lite-{index}");
        commit_script_params(state, id, &key, response, index, params, true);
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.lite_scripts.remove(index);
                Ok(())
            })
        });
    }
}

fn show_heavy_script(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    object: &SceneObject,
    index: usize,
) {
    let id = object.id.as_str();
    let script = &object.heavy_scripts[index];
    let title = format!("Rust: {}", script.name);
    let schema = state.heavy_schema(&script.name);
    let field = OverrideField::HeavyParams(script.name.clone());
    let mut params = script.params.clone();
    let mut params_response = None;
    let mut reset = None;
    let mut enabled = script.enabled;
    let mut enabled_response = None;
    let action = component_header(
        ui,
        HeaderTitle {
            text: &title,
            icon: state.icons.get(icons::SCRIPT_ICON),
        },
        (id, index),
        mark(state, id, field.clone()),
        None,
        true,
        |ui| {
            enabled_response = Some(ui.checkbox(&mut enabled, "Enabled"));
            match &schema {
                Some(schema) => {
                    params_response = schema_params_ui(
                        ui,
                        state,
                        id,
                        ("heavy", id, index),
                        schema,
                        &mut params,
                        &mut reset,
                    );
                }
                None => params_response = params_ui(ui, ("heavy", id, index), &mut params),
            }
        },
    );
    if let Some(response) = &enabled_response {
        let key = format!("heavy-enabled-{index}");
        commit(state, id, &key, response, |object| {
            object.heavy_scripts[index].enabled = enabled;
        });
    }
    if let Some((name, default)) = reset {
        let base_has_param = default.is_some()
            && prefab_base_object(state, id).is_some_and(|base| {
                base.heavy_scripts.get(index).is_some_and(|base_script| {
                    base_script.name == script.name && base_script.params.contains_key(&name)
                })
            });
        reset_schema_param(&mut params, &name, default, base_has_param);
    }
    if let Some(response) = &params_response {
        let key = format!("heavy-{index}");
        commit_script_params(state, id, &key, response, index, params, false);
    }
    if action == HeaderAction::Revert {
        revert(state, id, field);
        return;
    }
    if action == HeaderAction::Remove {
        state.edit_scene(|scene| {
            scene.edit_object(id, None, |object| {
                object.heavy_scripts.remove(index);
                Ok(())
            })
        });
    }
}

/// Редактор параметров скрипта. Массивы показываются только для чтения.
fn params_ui(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    params: &mut BTreeMap<String, ParamValue>,
) -> Option<egui::Response> {
    let mut combined: Option<egui::Response> = None;
    let mut remove = None;
    egui::Grid::new(("params", salt))
        .num_columns(3)
        .show(ui, |ui| {
            for (name, value) in params.iter_mut() {
                ui.label(name.as_str());
                let response = match value {
                    ParamValue::Bool(value) => ui.checkbox(value, ""),
                    ParamValue::Int(value) => ui.add(egui::DragValue::new(value)),
                    ParamValue::Float(value) => ui.add(egui::DragValue::new(value).speed(0.05)),
                    ParamValue::String(value) => ui.text_edit_singleline(value),
                    ParamValue::Array(values) => ui.label(format!("[{} значений]", values.len())),
                    ParamValue::Object(id) => ui.label(id.as_str()),
                    ParamValue::Asset(path) => ui.label(path.as_str()),
                };
                combined = Some(match combined.take() {
                    Some(previous) => previous | response,
                    None => response,
                });
                if ui.small_button("x").clicked() {
                    remove = Some(name.clone());
                }
                ui.end_row();
            }
        });
    let mut structure_changed = false;
    if let Some(name) = remove {
        params.remove(&name);
        structure_changed = true;
    }
    let add_id = ui.make_persistent_id("new_param_name");
    let mut new_name = ui
        .ctx()
        .data(|data| data.get_temp::<String>(add_id))
        .unwrap_or_default();
    let added = ui
        .horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut new_name)
                    .desired_width(100.0)
                    .hint_text("param"),
            );
            ui.menu_button("Add", |ui| {
                let options: [(&str, ParamValue); 4] = [
                    ("Float", ParamValue::Float(0.0)),
                    ("Int", ParamValue::Int(0)),
                    ("Bool", ParamValue::Bool(false)),
                    ("String", ParamValue::String(String::new())),
                ];
                let mut chosen = None;
                for (label, value) in options {
                    if ui.button(label).clicked() {
                        chosen = Some(value);
                    }
                }
                chosen
            })
            .inner
            .flatten()
        })
        .inner;
    if let Some(value) = added
        && !new_name.is_empty()
    {
        params.insert(std::mem::take(&mut new_name), value);
        structure_changed = true;
    }
    ui.ctx().data_mut(|data| data.insert_temp(add_id, new_name));
    if structure_changed {
        let mut response = combined.unwrap_or_else(|| ui.label(""));
        response.mark_changed();
        return Some(response);
    }
    combined
}

fn schema_params_ui(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    owner: &str,
    salt: impl std::hash::Hash + std::fmt::Debug,
    schema: &ParamSchema,
    params: &mut BTreeMap<String, ParamValue>,
    reset: &mut Option<(String, Option<ParamValue>)>,
) -> Option<egui::Response> {
    let mut combined: Option<egui::Response> = None;
    egui::Grid::new(("schema_params", salt))
        .num_columns(3)
        .show(ui, |ui| {
            for spec in schema.specs() {
                let stored = params.get(&spec.name).cloned();
                let label = spec.label.as_deref().unwrap_or(&spec.name);
                let label = match stored {
                    Some(_) => egui::RichText::new(label),
                    None => egui::RichText::new(label).weak(),
                };
                ui.label(label).on_hover_text(&spec.name);
                let current = stored.as_ref().map(|value| spec.coerce(value));
                let mut value = match &current {
                    Some(Ok(value)) => value.clone(),
                    Some(Err(_)) | None => spec.default.clone(),
                };
                let response = param_widget(ui, state, owner, spec, &mut value);
                if response.changed() {
                    let empty_reference = matches!(
                        (&spec.kind, &value),
                        (
                            ParamKind::Object | ParamKind::Component(_),
                            ParamValue::Object(id)
                        ) if id.is_empty()
                    ) || matches!(
                        (&spec.kind, &value),
                        (ParamKind::Asset(_), ParamValue::String(path)) if path.is_empty()
                    );
                    if empty_reference {
                        params.remove(&spec.name);
                    } else {
                        params.insert(spec.name.clone(), value);
                    }
                }
                merge_response(&mut combined, response);
                ui.horizontal(|ui| {
                    if stored.is_some() && ui.small_button("↺").on_hover_text("Default").clicked()
                    {
                        *reset = Some((spec.name.clone(), Some(spec.default.clone())));
                    }
                    if let Some(Err(error)) = &current {
                        ui.colored_label(ui.visuals().error_fg_color, "⚠")
                            .on_hover_text(error);
                    }
                });
                ui.end_row();
            }
            for name in params.keys() {
                if schema.get(name).is_some() {
                    continue;
                }
                ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {name}"))
                    .on_hover_text("Параметр не объявлен скриптом");
                ui.label("не объявлен");
                if ui.small_button("x").clicked() {
                    *reset = Some((name.clone(), None));
                }
                ui.end_row();
            }
        });
    if reset.is_some() {
        let mut response = combined.unwrap_or_else(|| ui.label(""));
        response.mark_changed();
        return Some(response);
    }
    combined
}

fn prefab_base_object(state: &EditorState, id: &str) -> Option<SceneObject> {
    let scene = state.scene.as_ref()?;
    let origin = scene.origin(id)?;
    scene.base_object(&origin.instance, id).ok()
}

fn reset_schema_param(
    params: &mut BTreeMap<String, ParamValue>,
    name: &str,
    default: Option<ParamValue>,
    base_has_param: bool,
) {
    if base_has_param && let Some(default) = default {
        params.insert(name.to_owned(), default);
    } else {
        params.remove(name);
    }
}

fn integer_bounds(min: f64, max: f64) -> Option<std::ops::RangeInclusive<i64>> {
    const I64_LOWER: f64 = -9_223_372_036_854_775_808.0;
    const I64_UPPER: f64 = 9_223_372_036_854_775_808.0;

    let lower = if min == f64::NEG_INFINITY {
        i64::MIN
    } else {
        let min = min.ceil();
        if !min.is_finite() || min >= I64_UPPER {
            return None;
        }
        if min <= I64_LOWER {
            i64::MIN
        } else {
            min as i64
        }
    };
    let upper = if max == f64::INFINITY {
        i64::MAX
    } else {
        let max = max.floor();
        if !max.is_finite() || max < I64_LOWER {
            return None;
        }
        if max >= I64_UPPER {
            i64::MAX
        } else {
            max as i64
        }
    };
    (lower <= upper).then_some(lower..=upper)
}

/// Границы слайдера параметра скрипта: только если схема задала обе конечные границы
/// и они не совпадают. Иначе параметр редактируется числовым полем.
fn slider_bounds(min: Option<f64>, max: Option<f64>) -> Option<std::ops::RangeInclusive<f64>> {
    let (min, max) = (min?, max?);
    (min.is_finite() && max.is_finite() && min < max).then_some(min..=max)
}

fn param_widget(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    owner: &str,
    spec: &ParamSpec,
    value: &mut ParamValue,
) -> egui::Response {
    match &spec.kind {
        ParamKind::Object | ParamKind::Component(_) | ParamKind::Asset(_) => {
            return ref_field(ui, state, owner, spec, value);
        }
        ParamKind::Enum(values) => {
            let ParamValue::String(current) = value else {
                return ui.label("некорректное enum значение");
            };
            let mut changed = false;
            let mut response = egui::ComboBox::from_id_salt((owner, &spec.name, "enum"))
                .selected_text(current.as_str())
                .show_ui(ui, |ui| {
                    for option in values {
                        if ui.selectable_label(option == current, option).clicked() {
                            *current = option.clone();
                            changed = true;
                        }
                    }
                })
                .response;
            if changed {
                response.mark_changed();
            }
            return response;
        }
        ParamKind::Color => {
            let ParamValue::Array(values) = value else {
                return ui.label("некорректный цвет");
            };
            if values.len() != 3 {
                *values = vec![ParamValue::Float(0.0); 3];
            }
            let mut rgb = std::array::from_fn(|index| match &values[index] {
                ParamValue::Float(value) => *value as f32,
                ParamValue::Int(value) => *value as f32,
                _ => 0.0,
            });
            // Каналы цвета скрипта лежат в [0, 1]: палитра покрывает все значения.
            let response = ui.color_edit_button_rgb(&mut rgb);
            if response.changed() {
                for (target, channel) in values.iter_mut().zip(rgb) {
                    *target = ParamValue::Float(channel as f64);
                }
            }
            return response;
        }
        ParamKind::Array(element) => {
            let ParamValue::Array(values) = value else {
                return ui.label("некорректный массив");
            };
            let mut combined = None;
            let mut remove = None;
            ui.vertical(|ui| {
                for (index, value) in values.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        let element_spec = ParamSpec {
                            name: format!("{}[{index}]", spec.name),
                            kind: (**element).clone(),
                            default: element.zero(),
                            min: None,
                            max: None,
                            label: None,
                        };
                        merge_response(
                            &mut combined,
                            param_widget(ui, state, owner, &element_spec, value),
                        );
                        if ui.small_button("−").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    let mut add = ui.small_button("+").on_hover_text("Добавить элемент");
                    if add.clicked() {
                        values.push(element.zero());
                    }
                    if add.clicked() || remove.is_some() {
                        add.mark_changed();
                    }
                    merge_response(&mut combined, add);
                });
            });
            if let Some(index) = remove {
                values.remove(index);
                if let Some(response) = &mut combined {
                    response.mark_changed();
                }
            }
            return combined.unwrap_or_else(|| ui.label(""));
        }
        _ => {}
    }
    let min = spec.min.unwrap_or(f64::NEG_INFINITY);
    let max = spec.max.unwrap_or(f64::INFINITY);
    let bounded = slider_bounds(spec.min, spec.max).is_some();
    match value {
        ParamValue::Bool(value) => ui.checkbox(value, ""),
        ParamValue::Int(value) => match integer_bounds(min, max) {
            Some(bounds) if bounded => slider(ui, egui::Slider::new(value, bounds)),
            Some(bounds) => ui.add(egui::DragValue::new(value).range(bounds)),
            None => ui.label("нет целых значений в диапазоне"),
        },
        ParamValue::Float(value) => match slider_bounds(spec.min, spec.max) {
            Some(bounds) => slider(ui, egui::Slider::new(value, bounds)),
            None => ui.add(egui::DragValue::new(value).speed(0.05).range(min..=max)),
        },
        ParamValue::String(value) => ui.text_edit_singleline(value),
        ParamValue::Array(values) => {
            ui.horizontal(|ui| {
                let mut combined: Option<egui::Response> = None;
                for value in values.iter_mut() {
                    if let ParamValue::Float(value) = value {
                        merge_response(
                            &mut combined,
                            ui.add(egui::DragValue::new(value).speed(0.05)),
                        );
                    }
                }
                combined.unwrap_or_else(|| ui.label(""))
            })
            .inner
        }
        ParamValue::Object(id) => ui.label(id.as_str()),
        ParamValue::Asset(path) => ui.label(path.as_str()),
    }
}

fn ref_field(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    owner: &str,
    spec: &ParamSpec,
    value: &mut ParamValue,
) -> egui::Response {
    let (current, icon, mut missing) = match (&spec.kind, &*value) {
        (ParamKind::Object | ParamKind::Component(_), ParamValue::Object(id)) => {
            let target = (!id.is_empty())
                .then(|| state.scene.as_ref()?.object(id))
                .flatten();
            let valid = target.is_some_and(|object| reference_matches(&spec.kind, object));
            (Some(id.clone()), "◉", !id.is_empty() && !valid)
        }
        (ParamKind::Asset(_), ParamValue::Asset(path)) => {
            (Some(path.as_str().to_owned()), "▧", false)
        }
        (ParamKind::Asset(_), ParamValue::String(path)) => (Some(path.clone()), "▧", false),
        _ => (None, "?", true),
    };
    let asset_kind = match &spec.kind {
        ParamKind::Asset(kind) => *kind,
        _ => None,
    };
    if matches!(&spec.kind, ParamKind::Asset(_))
        && let Some(path) = current.as_deref().filter(|path| !path.is_empty())
    {
        missing = !all_assets(&state.asset_tree)
            .iter()
            .any(|asset| asset == path);
    }
    let target_text = match &spec.kind {
        ParamKind::Object | ParamKind::Component(_) => current
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| state.scene.as_ref()?.object(id))
            .map(|object| object.display_name().to_owned())
            .unwrap_or_else(|| {
                current
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .map_or_else(|| "None".to_owned(), str::to_owned)
            }),
        ParamKind::Asset(_) => current
            .as_deref()
            .filter(|path| !path.is_empty())
            .map_or_else(|| "None".to_owned(), str::to_owned),
        _ => String::new(),
    };
    let target_text = if missing {
        format!("Missing: {target_text}")
    } else {
        target_text
    };
    let button_text = if missing {
        egui::RichText::new(format!("{icon} {target_text}")).color(ui.visuals().error_fg_color)
    } else {
        egui::RichText::new(format!("{icon} {target_text}"))
    };
    let field = ui.add_sized(
        [
            ui.available_width().min(180.0),
            ui.spacing().interact_size.y,
        ],
        egui::Button::new(button_text).sense(egui::Sense::click_and_drag()),
    );
    if field.clicked() {
        match &spec.kind {
            ParamKind::Object | ParamKind::Component(_) => {
                if let Some(id) = current.as_deref().filter(|id| !id.is_empty())
                    && let Some(scene) = &mut state.scene
                {
                    scene.select(Some(id));
                }
            }
            ParamKind::Asset(_) => {
                if let Some(path) = current.as_deref().filter(|path| !path.is_empty()) {
                    navigate_asset(state, path);
                }
            }
            _ => {}
        }
    }
    let object_payload = field.dnd_hover_payload::<ObjectDrag>().map(|payload| {
        let valid = matches!(&spec.kind, ParamKind::Object | ParamKind::Component(_))
            && state
                .scene
                .as_ref()
                .and_then(|scene| scene.object(&payload.0))
                .is_some_and(|object| reference_matches(&spec.kind, object));
        (payload.0.clone(), valid)
    });
    let asset_payload = field.dnd_hover_payload::<AssetDrag>().map(|payload| {
        let valid = matches!(&spec.kind, ParamKind::Asset(_))
            && asset_kind.is_none_or(|kind| AssetKind::of(&payload.0) == kind);
        (payload.0.clone(), valid)
    });
    if let Some((_, valid)) = object_payload.as_ref().or(asset_payload.as_ref()) {
        ui.painter().rect_stroke(
            field.rect,
            3.0,
            egui::Stroke::new(
                1.5,
                if *valid {
                    ui.visuals().selection.stroke.color
                } else {
                    ui.visuals().error_fg_color
                },
            ),
            egui::StrokeKind::Inside,
        );
    }

    let mut selected = None;
    ui.push_id((owner, &spec.name), |ui| {
        ui.menu_button("⊙", |ui| match &spec.kind {
            ParamKind::Object | ParamKind::Component(_) => {
                let objects = state
                    .scene
                    .as_ref()
                    .map(|scene| scene.view().objects.clone())
                    .unwrap_or_default();
                for object in objects
                    .iter()
                    .filter(|object| reference_matches(&spec.kind, object))
                {
                    if ui
                        .selectable_label(
                            current.as_deref() == Some(object.id.as_str()),
                            object.display_name(),
                        )
                        .on_hover_text(&object.id)
                        .clicked()
                    {
                        selected = Some(ParamValue::Object(object.id.clone()));
                    }
                }
            }
            ParamKind::Asset(_) => {
                let assets = asset_kind.map_or_else(
                    || all_assets(&state.asset_tree),
                    |kind| state.assets_of_kind(kind),
                );
                for path in assets {
                    if ui
                        .selectable_label(current.as_deref() == Some(path.as_str()), &path)
                        .clicked()
                    {
                        selected = VirtualPath::parse(&path).ok().map(ParamValue::Asset);
                    }
                }
            }
            _ => {}
        })
    });
    let clear = ui.small_button("✕").on_hover_text("Очистить ссылку");
    if clear.clicked() {
        selected = Some(match &spec.kind {
            ParamKind::Asset(_) => ParamValue::String(String::new()),
            _ => ParamValue::Object(String::new()),
        });
    }
    if let Some((path, true)) = asset_payload {
        selected = VirtualPath::parse(&path).ok().map(ParamValue::Asset);
    }
    if let Some((id, true)) = object_payload {
        selected = Some(ParamValue::Object(id));
    }
    let mut response = field | clear;
    if let Some(selected) = selected {
        if let ParamValue::Asset(path) = &selected {
            navigate_asset(state, path.as_str());
        }
        *value = selected;
        response.mark_changed();
    }
    response
}

fn reference_matches(kind: &ParamKind, object: &SceneObject) -> bool {
    let Some(component) = (match kind {
        ParamKind::Object => return true,
        ParamKind::Component(component) => Some(component),
        _ => None,
    }) else {
        return false;
    };
    match component {
        ScriptComponentKind::Transform => true,
        ScriptComponentKind::Camera => object.camera.is_some(),
        ScriptComponentKind::MeshRenderer => object.mesh_renderer.is_some(),
        ScriptComponentKind::LodGroup => object.lod_group.is_some(),
        ScriptComponentKind::DirectionalLight => object.directional_light.is_some(),
        ScriptComponentKind::PointLight => object.point_light.is_some(),
        ScriptComponentKind::SpotLight => object.spot_light.is_some(),
        ScriptComponentKind::Projector => object.projector.is_some(),
        ScriptComponentKind::Environment => object.environment.is_some(),
        ScriptComponentKind::Collider => object.collider.is_some(),
        ScriptComponentKind::RigidBody => object.rigid_body.is_some(),
        ScriptComponentKind::CharacterController => object.character_controller.is_some(),
        ScriptComponentKind::PlayerController => object.player_controller.is_some(),
        ScriptComponentKind::NpcController => object.npc_controller.is_some(),
        ScriptComponentKind::Vision => object.vision.is_some(),
        ScriptComponentKind::Hearing => object.hearing.is_some(),
        ScriptComponentKind::Joint => object.joint.is_some(),
        ScriptComponentKind::AudioSource => object.audio_source.is_some(),
        ScriptComponentKind::AudioZone => object.audio_zone.is_some(),
        ScriptComponentKind::AcousticShape => object.acoustic_shape.is_some(),
        ScriptComponentKind::AcousticProbes => object.acoustic_probes.is_some(),
        ScriptComponentKind::Animator => object.animator.is_some(),
        ScriptComponentKind::ParticleEmitter => object.particle_emitter.is_some(),
        ScriptComponentKind::VolumetricFog => object.volumetric_fog.is_some(),
        ScriptComponentKind::ReflectionProbe => object.reflection_probe.is_some(),
        ScriptComponentKind::NetworkIdentity => object.network_identity.is_some(),
        ScriptComponentKind::NetworkTransform => object.network_transform.is_some(),
        ScriptComponentKind::UiCanvas => object.ui_canvas.is_some(),
        ScriptComponentKind::Spline => object.spline.is_some(),
        ScriptComponentKind::SplineMesh => object.spline_mesh.is_some(),
        ScriptComponentKind::TrailRenderer => object.trail_renderer.is_some(),
        ScriptComponentKind::Script(script) => {
            object
                .lite_scripts
                .iter()
                .any(|item| item.path.as_str() == script)
                || object.heavy_scripts.iter().any(|item| item.name == *script)
        }
    }
}

fn all_assets(entries: &[crate::assets_fs::AssetEntry]) -> Vec<String> {
    let mut paths = Vec::new();
    for entry in entries {
        if entry.is_dir {
            paths.extend(all_assets(&entry.children));
        } else {
            paths.push(entry.path.clone());
        }
    }
    paths
}

fn navigate_asset(state: &mut EditorState, path: &str) {
    state.project_files = Default::default();
    state.project_files.paths.insert(path.to_owned());
    state.project_selection = Some(path.to_owned());
    super::project_panel::navigate(
        state,
        path.rsplit_once('/').map_or("", |(folder, _)| folder),
    );
}

fn show_add_component(ui: &mut egui::Ui, state: &mut EditorState, object: &SceneObject) {
    let id = object.id.as_str();
    ui.menu_button("Add Component", |ui| {
        if object.camera.is_none() && ui.button("Camera").clicked() {
            state.edit_scene(|scene| scene.add_camera(id));
        }
        if object.mesh_renderer.is_none() {
            ui.menu_button("Mesh Renderer", |ui| {
                for model in state.assets_of_kind(AssetKind::Model) {
                    if ui.button(&model).clicked()
                        && let Some(path) = parse_path(state, &model)
                        && state
                            .edit_scene(|scene| scene.set_mesh(id, path, None))
                            .is_some()
                    {
                        state.pending_frame = Some(id.to_owned());
                    }
                }
            });
        }
        if object.mesh_renderer.is_some() && object.lod_group.is_none() {
            ui.menu_button("LOD Group", |ui| {
                for model in state.assets_of_kind(AssetKind::Model) {
                    if ui.button(&model).clicked()
                        && let Some(path) = parse_path(state, &model)
                    {
                        state.edit_scene(|scene| {
                            scene.set_lod_group(
                                id,
                                Some(LodGroup {
                                    levels: vec![LodLevel {
                                        model: path.as_str().to_owned(),
                                        distance: Some(default_lod_threshold(LodMode::Distance, 1)),
                                        ..LodLevel::default()
                                    }],
                                    ..LodGroup::default()
                                }),
                            )
                        });
                    }
                }
            });
        }
        if object.directional_light.is_none() && ui.button("Directional Light").clicked() {
            state.edit_scene(|scene| {
                scene.edit_object(id, None, |object| {
                    object.directional_light = Some(default_light());
                    Ok(())
                })
            });
        }
        // Тело требует коллайдер, а контроллер — отсутствия коллайдера и тела; документ проверяет
        // это же, меню просто не предлагает заведомо неверные варианты.
        if object.collider.is_none()
            && object.character_controller.is_none()
            && ui.button("Collider").clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::Collider(ColliderComponent::default()))
            });
        }
        if object.collider.is_some()
            && object.rigid_body.is_none()
            && ui.button("Rigid Body").clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::RigidBody(RigidBodyComponent::default()))
            });
        }
        if object.collider.is_none()
            && object.rigid_body.is_none()
            && object.character_controller.is_none()
            && ui.button("Character Controller").clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::CharacterController(CharacterControllerComponent::default()),
                )
            });
        }
        if object.vision.is_none() && ui.button("Vision").clicked() {
            state
                .edit_scene(|scene| scene.set_component(id, Component::Vision(Default::default())));
        }
        if object.hearing.is_none() && ui.button("Hearing").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::Hearing(Default::default()))
            });
        }
        // Новое соединение закрепляет объект в мире, поэтому тело должно быть dynamic.
        if object
            .rigid_body
            .is_some_and(|body| body.kind == RigidBodyKind::Dynamic)
            && object.joint.is_none()
            && ui.button("Joint").clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::Joint(JointComponent::default()))
            });
        }
        if object.particle_emitter.is_none() && ui.button("Particle Emitter").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::ParticleEmitter(engine_scene::ParticleEmitterComponent::default()),
                )
            });
        }
        if object.volumetric_fog.is_none() && ui.button("Volumetric Fog").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::VolumetricFog(engine_scene::VolumetricFogComponent::default()),
                )
            });
        }
        if object.spline.is_none() && ui.button("Spline").clicked() {
            state.edit_scene(|scene| scene.set_component(id, Component::Spline(default_spline())));
        }
        if object.spline_mesh.is_none()
            && ui
                .button("Spline Mesh")
                .on_hover_text("Ribbon along the spline. Adds a Spline when the object has none")
                .clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::SplineMesh(SplineMeshComponent::default()))
            });
        }
        if object.trail_renderer.is_none() && ui.button("Trail Renderer").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::TrailRenderer(TrailRendererComponent::default()),
                )
            });
        }
        if object.audio_source.is_none() {
            ui.menu_button("Audio Source", |ui| {
                let clips = state.assets_of_kind(AssetKind::Audio);
                if clips.is_empty() {
                    ui.label("Нет .wav, .ogg или .rvesound в проекте");
                }
                for clip in clips {
                    if ui.button(&clip).clicked()
                        && let Some(path) = parse_path(state, &clip)
                    {
                        state.edit_scene(|scene| {
                            scene.set_component(
                                id,
                                Component::AudioSource(AudioSourceComponent::with_clip(path)),
                            )
                        });
                    }
                }
            });
        }
        if object.audio_zone.is_none() && ui.button("Audio Zone").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::AudioZone(AudioZoneComponent::default()))
            });
        }
        if object.acoustic_shape.is_none() && ui.button("Acoustic Shape").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::AcousticShape(AcousticShapeComponent::default()),
                )
            });
        }
        if object.acoustic_probes.is_none() && ui.button("Acoustic Probes").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::AcousticProbes(AcousticProbesComponent {
                        half_extents: [5.0, 3.0, 5.0],
                        spacing: 1.0,
                        height: 1.0,
                    }),
                )
            });
        }
        if object.network_identity.is_none() && ui.button("Network Identity").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::NetworkIdentity(NetworkIdentityComponent::default()),
                )
            });
        }
        if object.network_transform.is_none() {
            let has_identity = object.network_identity.is_some();
            if ui
                .add_enabled(has_identity, egui::Button::new("Network Transform"))
                .on_disabled_hover_text("Сначала добавьте Network Identity")
                .clicked()
            {
                state.edit_scene(|scene| {
                    scene.set_component(
                        id,
                        Component::NetworkTransform(NetworkTransformComponent::default()),
                    )
                });
            }
        }
        if object.ui_canvas.is_none() {
            ui.menu_button("UI Canvas", |ui| {
                let paths = state.assets_of_kind(AssetKind::Ui);
                if paths.is_empty() {
                    ui.label("Нет .rveui в проекте");
                }
                for path in paths {
                    if ui.button(&path).clicked()
                        && let Some(document) = parse_path(state, &path)
                    {
                        state.edit_scene(|scene| {
                            scene.set_component(
                                id,
                                Component::UiCanvas(engine_scene::UiCanvasComponent {
                                    document,
                                    visible: true,
                                    layer: None,
                                }),
                            )
                        });
                    }
                }
            });
        }
        if object.mesh_renderer.is_some()
            && object.animator.is_none()
            && ui.button("Animator").clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::Animator(engine_scene::AnimatorComponent::new()),
                )
            });
        }
        if object.decal.is_none() {
            let material = state.materials.decal_paths().into_iter().next();
            if ui
                .add_enabled(material.is_some(), egui::Button::new("Decal"))
                .on_disabled_hover_text("Requires a built-in Lit material")
                .clicked()
                && let Some(path) = material
            {
                state.edit_scene(|scene| {
                    scene
                        .set_component(id, Component::Decal(crate::scene_edit::default_decal(path)))
                });
            }
        }
        if object.reflection_probe.is_none() && ui.button("Reflection Probe").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(
                    id,
                    Component::ReflectionProbe(crate::scene_edit::default_probe()),
                )
            });
        }
        if object.point_light.is_none() && ui.button("Point Light").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::PointLight(PointLightComponent::default()))
            });
        }
        if object.spot_light.is_none() && ui.button("Spot Light").clicked() {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::SpotLight(SpotLightComponent::default()))
            });
        }
        if object.projector.is_none()
            && ui
                .button("Projector")
                .on_hover_text(
                    "Image in the spot light beam. Adds a Spot Light when the object has none",
                )
                .clicked()
        {
            state.edit_scene(|scene| {
                scene.set_component(id, Component::Projector(ProjectorComponent::default()))
            });
        }
        if object.environment.is_none() {
            let already_has_environment = state.scene.as_ref().is_some_and(|scene| {
                scene
                    .view()
                    .objects
                    .iter()
                    .any(|object| object.environment.is_some())
            });
            if ui
                .add_enabled(!already_has_environment, egui::Button::new("Environment"))
                .on_disabled_hover_text("В сцене уже есть Environment")
                .clicked()
            {
                state.edit_scene(|scene| {
                    scene.set_component(id, Component::Environment(default_environment()))
                });
            }
        }
        ui.menu_button("Lua Script", |ui| {
            for script in state.assets_of_kind(AssetKind::Script) {
                if ui.button(&script).clicked()
                    && let Some(path) = parse_path(state, &script)
                {
                    state.edit_scene(|scene| scene.add_lite_script(id, path));
                }
            }
        });
        ui.menu_button("Rust Script", |ui| {
            let name_id = ui.make_persistent_id("heavy_script_name");
            let mut name = ui
                .ctx()
                .data(|data| data.get_temp::<String>(name_id))
                .unwrap_or_default();
            ui.text_edit_singleline(&mut name);
            if ui.button("Add").clicked() {
                let script = std::mem::take(&mut name);
                state.edit_scene(|scene| {
                    scene.edit_object(id, None, |object| {
                        object.heavy_scripts.push(HeavyScript {
                            name: script,
                            params: BTreeMap::new(),
                            enabled: true,
                        });
                        Ok(())
                    })
                });
            }
            ui.ctx().data_mut(|data| data.insert_temp(name_id, name));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::{EditorScene, NewObject};

    #[test]
    fn object_layer_labels_use_names_and_numeric_fallbacks() {
        let names = ["Default".to_owned(), String::new(), "Gameplay".to_owned()];
        assert_eq!(layer_label(0, &names), "Default");
        assert_eq!(layer_label(1, &names), "1");
        assert_eq!(layer_label(2, &names), "Gameplay");
        assert_eq!(layer_label(3, &names), "3");
    }

    fn state() -> EditorState {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        state
    }

    fn camera(state: &EditorState, id: &str) -> CameraComponent {
        state
            .scene
            .as_ref()
            .unwrap()
            .object(id)
            .unwrap()
            .camera
            .clone()
            .unwrap()
    }

    #[test]
    fn pasted_decal_and_undo_history_follow_material_renames() {
        let mut state = state();
        let mut add = |path| {
            state
                .edit_scene(|scene| {
                    scene.create_object(&NewObject::Decal(VirtualPath::parse(path).unwrap()), None)
                })
                .unwrap()
        };
        let source = add("a.rvemat");
        let target = add("b.rvemat");
        run_menu_action(
            &mut state,
            &source,
            ComponentKind::Decal,
            HeaderAction::Copy,
        );
        run_menu_action(
            &mut state,
            &target,
            ComponentKind::Decal,
            HeaderAction::Paste,
        );
        let scene = state.scene.as_mut().unwrap();
        let remap = crate::asset_refs::PathRemap::new("a.rvemat", "stamp.rvemat");
        assert!(scene.remap_asset_paths(&remap, false).unwrap());
        let material = |scene: &EditorScene| {
            scene
                .object(&target)
                .unwrap()
                .decal
                .as_ref()
                .unwrap()
                .material
                .clone()
        };
        assert_eq!(material(scene).as_str(), "stamp.rvemat");
        assert!(scene.undo());
        assert_eq!(material(scene).as_str(), "b.rvemat");
        assert!(scene.redo());
        assert_eq!(material(scene).as_str(), "stamp.rvemat");
    }

    #[test]
    fn copied_component_pastes_only_into_the_same_kind_and_reset_restores_defaults() {
        let mut state = state();
        state.edit_scene(|scene| {
            scene.set_camera_settings(
                "camera",
                Some(engine_files::VirtualPath::parse("/cameras/a.camerasettings").unwrap()),
            )
        });
        let other = state
            .edit_scene(|scene| scene.create_object(&NewObject::Camera, None))
            .unwrap();
        assert!(!component_menu(&state, &other, ComponentKind::Camera).paste);
        run_menu_action(
            &mut state,
            "camera",
            ComponentKind::Camera,
            HeaderAction::Copy,
        );
        assert!(component_menu(&state, &other, ComponentKind::Camera).paste);
        assert!(!component_menu(&state, &other, ComponentKind::Transform).paste);

        run_menu_action(
            &mut state,
            &other,
            ComponentKind::Camera,
            HeaderAction::Paste,
        );
        assert_eq!(
            camera(&state, &other)
                .settings
                .as_ref()
                .map(|path| path.as_str()),
            Some("cameras/a.camerasettings")
        );
        assert!(!camera(&state, &other).active);
        // Буфер другого вида не меняет компонент.
        run_menu_action(
            &mut state,
            &other,
            ComponentKind::Transform,
            HeaderAction::Paste,
        );
        run_menu_action(
            &mut state,
            &other,
            ComponentKind::Camera,
            HeaderAction::Reset,
        );
        assert!(camera(&state, &other).settings.is_none());
        assert!(state.scene.as_mut().unwrap().undo());
        assert!(camera(&state, &other).settings.is_some());
    }

    #[test]
    fn character_inspector_preserves_references_when_drawing_and_pasting() {
        let mut state = state();
        let scene = state.scene.as_mut().unwrap();
        let root = scene.create_object(&NewObject::Empty, None).unwrap();
        let camera = scene
            .create_object(&NewObject::Camera, Some(&root))
            .unwrap();
        scene
            .edit_object(&root, None, |object| {
                object.character_controller = Some(Default::default());
                object.player_controller =
                    Some(Box::new(engine_scene::PlayerControllerComponent {
                        camera: camera.clone(),
                        sensitivity: 0.5,
                        ..Default::default()
                    }));
                object.vision = Some(Default::default());
                object.hearing = Some(Default::default());
                Ok(())
            })
            .unwrap();
        let other = scene.duplicate_object(&root).unwrap();
        let object = scene.object(&root).unwrap().clone();
        assert!(reference_matches(
            &ParamKind::Component(ScriptComponentKind::PlayerController),
            &object
        ));
        let revision = scene.revision();
        let context = egui::Context::default();
        let mut output = context.run_ui(Default::default(), |ui| {
            characters::show(ui, &mut state, &object)
        });
        output.textures_delta.clear();
        assert_eq!(state.scene.as_ref().unwrap().revision(), revision);
        let kind = ComponentKind::PlayerController;
        run_menu_action(&mut state, &root, kind, HeaderAction::Copy);
        run_menu_action(&mut state, &other, kind, HeaderAction::Reset);
        run_menu_action(&mut state, &other, kind, HeaderAction::Paste);
        let target = state
            .scene
            .as_ref()
            .unwrap()
            .object(&other)
            .unwrap()
            .player_controller
            .as_ref()
            .unwrap();
        assert_ne!(target.camera, camera);
        assert_eq!(target.sensitivity, 0.5);
    }

    #[test]
    fn audio_zone_component_reference_matches_component_presence() {
        let kind = ParamKind::Component(ScriptComponentKind::AudioZone);
        assert!(!reference_matches(&kind, &SceneObject::default()));
        let object = SceneObject {
            audio_zone: Some(engine_scene::AudioZoneComponent::default()),
            ..SceneObject::default()
        };
        assert!(reference_matches(&kind, &object));
    }

    #[test]
    fn reselecting_audio_zone_shape_keeps_its_dimensions() {
        let current = AudioZoneShape::Sphere { radius: 3.0 };
        assert_eq!(
            audio_zone_shape_option(current, AudioZoneShape::Sphere { radius: 0.5 }),
            current
        );
        assert_eq!(
            audio_zone_shape_option(
                current,
                AudioZoneShape::Line {
                    start: [0.0; 3],
                    end: [1.0, 0.0, 0.0],
                }
            ),
            AudioZoneShape::Line {
                start: [0.0; 3],
                end: [1.0, 0.0, 0.0],
            }
        );
    }

    #[test]
    fn switching_lod_mode_resets_thresholds_and_keeps_a_valid_group() {
        let level = |distance| LodLevel {
            model: "/lod.fbx".to_owned(),
            distance: Some(distance),
            ..LodLevel::default()
        };
        let original = LodGroup {
            levels: vec![level(3.0), level(7.0)],
            cull_distance: Some(9.0),
            ..LodGroup::default()
        };
        let mut group = original.clone();
        set_lod_mode(&mut group, LodMode::ScreenSize);
        assert_eq!(group.threshold_problem(), None);
        assert_eq!(group.levels[0].screen_size, Some(0.5));
        assert_eq!(group.levels[1].screen_size, Some(0.25));
        assert_eq!(group.cull_screen_size, Some(0.125));
        assert_eq!(next_lod_threshold(&mut group), 0.125);

        set_lod_mode(&mut group, LodMode::Distance);
        assert_eq!(group.threshold_problem(), None);
        assert_eq!(group.levels[1].distance, Some(20.0));
        assert_eq!(group.cull_distance, Some(40.0));

        let mut uncapped = LodGroup {
            cull_distance: None,
            ..original
        };
        set_lod_mode(&mut uncapped, LodMode::ScreenSize);
        assert_eq!(uncapped.cull_screen_size, None);
    }

    #[test]
    fn camera_antialiasing_picker_covers_every_serialized_mode() {
        assert_eq!(
            ANTI_ALIASING_OPTIONS.map(|(value, _)| value),
            [
                AntiAliasing::Fxaa,
                AntiAliasing::None,
                AntiAliasing::Taa,
                AntiAliasing::Fsr,
                AntiAliasing::Dlss,
            ]
        );
        assert_eq!(anti_aliasing_label(AntiAliasing::Dlss), "DLSS");
    }
}

#[cfg(test)]
mod schema_tests {
    use super::{integer_bounds, reset_schema_param, slider_bounds};
    use engine_scene::ParamValue;
    use std::collections::BTreeMap;

    #[test]
    fn integer_bounds_round_fractional_limits_inward_and_handle_empty_ranges() {
        assert_eq!(integer_bounds(1.2, 2.2), Some(2..=2));
        assert_eq!(integer_bounds(-2.2, -1.2), Some(-2..=-2));
        assert_eq!(integer_bounds(1.2, 1.8), None);
        assert_eq!(
            integer_bounds(f64::NEG_INFINITY, f64::INFINITY),
            Some(i64::MIN..=i64::MAX)
        );
    }

    #[test]
    fn script_parameter_gets_a_slider_only_for_two_finite_distinct_bounds() {
        assert_eq!(slider_bounds(Some(0.0), Some(20.0)), Some(0.0..=20.0));
        assert_eq!(
            slider_bounds(Some(-720.0), Some(720.0)),
            Some(-720.0..=720.0)
        );
        assert_eq!(slider_bounds(Some(0.0), None), None);
        assert_eq!(slider_bounds(None, Some(1.0)), None);
        assert_eq!(slider_bounds(Some(1.0), Some(1.0)), None);
        assert_eq!(slider_bounds(Some(f64::NEG_INFINITY), Some(1.0)), None);
        assert_eq!(slider_bounds(Some(0.0), Some(f64::INFINITY)), None);
    }

    #[test]
    fn reset_keeps_schema_default_when_base_prefab_has_the_key() {
        let mut params = BTreeMap::from([("speed".to_owned(), ParamValue::Int(12))]);
        reset_schema_param(&mut params, "speed", Some(ParamValue::Int(30)), true);
        assert_eq!(params["speed"], ParamValue::Int(30));

        reset_schema_param(&mut params, "speed", Some(ParamValue::Int(30)), false);
        assert!(!params.contains_key("speed"));
    }
}

/// Экранные шейдеры камеры: до четырёх `.glsl` с порядком, стадией, включением и параметрами.
/// Каждая правка идёт через `edit_scene`, поэтому откатывается отменой; ошибка компиляции из
/// горячей перезагрузки показывается под шейдером.
fn show_screen_shaders(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    id: &str,
    shaders: &[engine_scene::ScreenShaderRef],
) {
    egui::CollapsingHeader::new("Screen Shaders")
        .id_salt("camera_screen_shaders")
        .default_open(false)
        .show(ui, |ui| {
            let options = state.assets_of_kind(AssetKind::ScreenShader);
            let mut next = shaders.to_vec();
            let mut other_change = false;
            let mut param_key: Option<String> = None;
            let mut remove = None;
            let mut swap = None;
            for (index, shader) in shaders.iter().enumerate() {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        let current = shader.shader.as_str().to_owned();
                        if let Some(chosen) =
                            asset_picker(ui, "screen_shader_asset", &current, &options)
                            && let Some(path) = parse_path(state, &chosen)
                        {
                            next[index].shader = path;
                            other_change = true;
                        }
                        let mut stage = shader.stage;
                        egui::ComboBox::from_id_salt("screen_shader_stage")
                            .selected_text(screen_stage_label(stage))
                            .show_ui(ui, |ui| {
                                for value in [
                                    engine_scene::ScreenShaderStage::BeforePost,
                                    engine_scene::ScreenShaderStage::AfterPost,
                                ] {
                                    ui.selectable_value(
                                        &mut stage,
                                        value,
                                        screen_stage_label(value),
                                    );
                                }
                            });
                        if stage != shader.stage {
                            next[index].stage = stage;
                            other_change = true;
                        }
                        let mut enabled = shader.enabled;
                        if ui.checkbox(&mut enabled, "On").changed() {
                            next[index].enabled = enabled;
                            other_change = true;
                        }
                        if ui.add_enabled(index > 0, egui::Button::new("Up")).clicked() {
                            swap = Some((index, index - 1));
                        }
                        if ui
                            .add_enabled(index + 1 < shaders.len(), egui::Button::new("Down"))
                            .clicked()
                        {
                            swap = Some((index, index + 1));
                        }
                        if ui.button("Remove").clicked() {
                            remove = Some(index);
                        }
                    });
                    if let Some(error) = state.screen_shader_errors.get(shader.shader.as_str()) {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    egui::CollapsingHeader::new("Parameters")
                        .id_salt("screen_shader_params")
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::Grid::new("screen_shader_grid")
                                .num_columns(4)
                                .show(ui, |ui| {
                                    for parameter in 0..engine_scene::MAX_SCREEN_SHADER_PARAMS {
                                        ui.label(format!("p{parameter}"));
                                        let mut value =
                                            shader.params.get(parameter).copied().unwrap_or(0.0);
                                        let response =
                                            ui.add(egui::DragValue::new(&mut value).speed(0.01));
                                        if response.changed() {
                                            let params = &mut next[index].params;
                                            params.resize(
                                                engine_scene::MAX_SCREEN_SHADER_PARAMS,
                                                0.0,
                                            );
                                            params[parameter] = value;
                                            param_key = Some(format!(
                                                "screen-shader-{id}-{index}-p{parameter}"
                                            ));
                                        }
                                        finish_edit(state, &response);
                                        if parameter % 4 == 3 {
                                            ui.end_row();
                                        }
                                    }
                                });
                        });
                });
            }
            if let Some(index) = remove {
                next.remove(index);
                other_change = true;
            }
            if let Some((from, to)) = swap {
                next.swap(from, to);
                other_change = true;
            }
            if shaders.len() < engine_scene::MAX_SCREEN_SHADERS {
                match options.first().and_then(|path| parse_path(state, path)) {
                    Some(path) => {
                        if ui.button("Add Screen Shader").clicked() {
                            next.push(engine_scene::ScreenShaderRef {
                                shader: path,
                                stage: engine_scene::ScreenShaderStage::AfterPost,
                                enabled: true,
                                params: Vec::new(),
                            });
                            other_change = true;
                        }
                    }
                    None => {
                        ui.label("Add a .glsl asset to the project to use screen shaders.");
                    }
                }
            }
            if other_change || param_key.is_some() {
                // Только правка одного параметра объединяется с соседними шагами перетаскивания.
                let coalesce = if other_change {
                    None
                } else {
                    param_key.as_deref()
                };
                state.edit_scene(|scene| scene.set_camera_screen_shaders(id, next, coalesce));
            }
        });
}

fn screen_stage_label(stage: engine_scene::ScreenShaderStage) -> &'static str {
    match stage {
        engine_scene::ScreenShaderStage::BeforePost => "Before post",
        engine_scene::ScreenShaderStage::AfterPost => "After post",
    }
}

/// Редактор `.postprocess` под камерой: секции по эффектам, черновик хранится до кнопки Save.
fn show_post_process_editor(ui: &mut egui::Ui, state: &mut EditorState, path: &VirtualPath) {
    let Some(cached) = state
        .project
        .as_ref()
        .and_then(|project| project.cached_post_process(path.as_str()))
    else {
        ui.label("Файл постобработки не загружен");
        return;
    };
    let draft_id = egui::Id::new(("post_process_draft", path.as_str()));
    let mut draft = ui
        .data(|data| data.get_temp::<engine_scene::PostProcessSettings>(draft_id))
        .unwrap_or_else(|| cached.clone());
    let mut save = false;
    let mut revert = false;
    let lut_options = lut_options(state);
    egui::CollapsingHeader::new("Post Process")
        .id_salt(draft_id)
        .default_open(false)
        .show(ui, |ui| {
            post_process_sections(ui, &mut draft, &lut_options);
            ui.horizontal(|ui| {
                save = ui
                    .add_enabled(draft != cached, egui::Button::new("Save"))
                    .clicked();
                revert = ui
                    .add_enabled(draft != cached, egui::Button::new("Revert"))
                    .clicked();
            });
        });
    if save {
        if state.save_post_process(path, draft) {
            ui.data_mut(|data| data.remove::<engine_scene::PostProcessSettings>(draft_id));
        }
    } else if revert {
        ui.data_mut(|data| data.remove::<engine_scene::PostProcessSettings>(draft_id));
    } else {
        ui.data_mut(|data| data.insert_temp(draft_id, draft));
    }
}

/// Пункт выбора LUT, означающий цветокоррекцию без LUT.
const NO_LUT: &str = "None";

/// `None` и пути `.cube` проекта для выбора LUT в постобработке.
pub(super) fn lut_options(state: &EditorState) -> Vec<String> {
    // `.cube` не выделены в отдельный AssetKind: LUT ищутся среди прочих файлов по расширению.
    let mut options = vec![NO_LUT.to_owned()];
    options.extend(
        state
            .assets_of_kind(AssetKind::Other)
            .into_iter()
            .filter(|path| path.ends_with(".cube")),
    );
    options
}

/// Все секции эффектов; поля связаны с полями `PostProcessSettings`. `lut_options` — `None` и
/// пути `.cube` проекта. Поля выключенного эффекта показываются неактивными.
pub(super) fn post_process_sections(
    ui: &mut egui::Ui,
    post: &mut engine_scene::PostProcessSettings,
    lut_options: &[String],
) {
    use engine_scene::{AmbientOcclusionQuality, ExposureMode, Tonemapper};
    effect_section(
        ui,
        "Screen Space Reflections (SSR)",
        "pp_ssr",
        &mut post.ssr.enabled,
        |ui| {
            drag_row(
                ui,
                "Max distance",
                &mut post.ssr.max_distance,
                0.1,
                f32::MIN_POSITIVE..=f32::MAX,
                " m",
            );
            drag_row(
                ui,
                "Thickness",
                &mut post.ssr.thickness,
                0.001,
                f32::MIN_POSITIVE..=f32::MAX,
                " m",
            );
            ui.label("Max steps");
            ui.add(egui::DragValue::new(&mut post.ssr.max_steps).range(1..=256));
            ui.end_row();
            drag_row(
                ui,
                "Roughness cutoff",
                &mut post.ssr.roughness_cutoff,
                0.01,
                f32::MIN_POSITIVE..=1.0,
                "",
            );
        },
    );
    effect_section(
        ui,
        "Exposure",
        "pp_exposure",
        &mut post.exposure.enabled,
        |ui| {
            ui.label("Mode");
            egui::ComboBox::from_id_salt("pp_exposure_mode")
                .selected_text(match post.exposure.mode {
                    ExposureMode::Manual => "Manual",
                    ExposureMode::Auto => "Auto",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut post.exposure.mode, ExposureMode::Manual, "Manual");
                    ui.selectable_value(&mut post.exposure.mode, ExposureMode::Auto, "Auto");
                });
            ui.end_row();
            slider_f32(ui, "EV", &mut post.exposure.ev, -16.0..=16.0, "");
            slider_f32(ui, "Min EV", &mut post.exposure.min_ev, -16.0..=16.0, "");
            slider_f32(ui, "Max EV", &mut post.exposure.max_ev, -16.0..=16.0, "");
            slider_f32(ui, "Speed up", &mut post.exposure.speed_up, 0.01..=20.0, "");
            slider_f32(
                ui,
                "Speed down",
                &mut post.exposure.speed_down,
                0.01..=20.0,
                "",
            );
            slider_f32(
                ui,
                "Low percent",
                &mut post.exposure.low_percent,
                0.0..=100.0,
                "%",
            );
            slider_f32(
                ui,
                "High percent",
                &mut post.exposure.high_percent,
                0.0..=100.0,
                "%",
            );
        },
    );
    effect_section(
        ui,
        "Tonemapping",
        "pp_tonemapping",
        &mut post.tonemapping.enabled,
        |ui| {
            ui.label("Tonemapper");
            egui::ComboBox::from_id_salt("pp_tonemapper")
                .selected_text(match post.tonemapping.tonemapper {
                    Tonemapper::Aces => "ACES",
                    Tonemapper::Neutral => "Neutral",
                    Tonemapper::None => "None",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut post.tonemapping.tonemapper, Tonemapper::Aces, "ACES");
                    ui.selectable_value(
                        &mut post.tonemapping.tonemapper,
                        Tonemapper::Neutral,
                        "Neutral",
                    );
                    ui.selectable_value(&mut post.tonemapping.tonemapper, Tonemapper::None, "None");
                });
            ui.end_row();
        },
    );
    effect_section(ui, "Bloom", "pp_bloom", &mut post.bloom.enabled, |ui| {
        slider_f32(ui, "Intensity", &mut post.bloom.intensity, 0.0..=16.0, "");
        slider_f32(ui, "Threshold", &mut post.bloom.threshold, 0.0..=16.0, "");
        slider_f32(ui, "Knee", &mut post.bloom.knee, 0.0..=1.0, "");
        slider_f32(ui, "Scatter", &mut post.bloom.scatter, 0.0..=1.0, "");
        ui.label("Tint");
        ui.color_edit_button_rgb(&mut post.bloom.tint);
        ui.end_row();
    });
    effect_section(
        ui,
        "Ambient occlusion",
        "pp_ao",
        &mut post.ambient_occlusion.enabled,
        |ui| {
            slider_f32_log(
                ui,
                "Radius",
                &mut post.ambient_occlusion.radius,
                0.001..=100.0,
                " m",
            );
            slider_f32(
                ui,
                "Intensity",
                &mut post.ambient_occlusion.intensity,
                0.0..=4.0,
                "",
            );
            slider_f32(
                ui,
                "Falloff",
                &mut post.ambient_occlusion.falloff,
                0.0..=1.0,
                "",
            );
            ui.label("Quality");
            egui::ComboBox::from_id_salt("pp_ao_quality")
                .selected_text(match post.ambient_occlusion.quality {
                    AmbientOcclusionQuality::Low => "Low",
                    AmbientOcclusionQuality::Medium => "Medium",
                    AmbientOcclusionQuality::High => "High",
                })
                .show_ui(ui, |ui| {
                    let quality = &mut post.ambient_occlusion.quality;
                    ui.selectable_value(quality, AmbientOcclusionQuality::Low, "Low");
                    ui.selectable_value(quality, AmbientOcclusionQuality::Medium, "Medium");
                    ui.selectable_value(quality, AmbientOcclusionQuality::High, "High");
                });
            ui.end_row();
        },
    );
    effect_section(
        ui,
        "Color grading",
        "pp_grading",
        &mut post.color_grading.enabled,
        |ui| {
            slider_f32(
                ui,
                "Temperature",
                &mut post.color_grading.temperature,
                -1.0..=1.0,
                "",
            );
            slider_f32(ui, "Tint", &mut post.color_grading.tint, -1.0..=1.0, "");
            slider_f32(
                ui,
                "Contrast",
                &mut post.color_grading.contrast,
                0.0..=2.0,
                "",
            );
            slider_f32(
                ui,
                "Saturation",
                &mut post.color_grading.saturation,
                0.0..=2.0,
                "",
            );
            drag_rgb(ui, "Lift", &mut post.color_grading.lift, -1.0..=1.0);
            drag_rgb(ui, "Gamma", &mut post.color_grading.gamma, 0.001..=4.0);
            drag_rgb(ui, "Gain", &mut post.color_grading.gain, 0.0..=4.0);
            ui.label("LUT");
            let current = post.color_grading.lut.as_deref().unwrap_or(NO_LUT);
            if let Some(chosen) = asset_picker(ui, "pp_grading_lut", current, lut_options) {
                post.color_grading.lut = (chosen != NO_LUT).then_some(chosen);
            }
            ui.end_row();
            slider_f32(
                ui,
                "LUT intensity",
                &mut post.color_grading.lut_intensity,
                0.0..=1.0,
                "",
            );
        },
    );
    effect_section(
        ui,
        "Vignette",
        "pp_vignette",
        &mut post.vignette.enabled,
        |ui| {
            slider_f32(ui, "Intensity", &mut post.vignette.intensity, 0.0..=1.0, "");
            slider_f32(
                ui,
                "Smoothness",
                &mut post.vignette.smoothness,
                0.0..=1.0,
                "",
            );
            slider_f32(ui, "Roundness", &mut post.vignette.roundness, 0.0..=1.0, "");
            ui.label("Color");
            ui.color_edit_button_rgb(&mut post.vignette.color);
            ui.end_row();
        },
    );
    effect_section(
        ui,
        "Chromatic aberration",
        "pp_aberration",
        &mut post.chromatic_aberration.enabled,
        |ui| {
            slider_f32(
                ui,
                "Intensity",
                &mut post.chromatic_aberration.intensity,
                0.0..=1.0,
                "",
            );
        },
    );
    effect_section(
        ui,
        "Film grain",
        "pp_grain",
        &mut post.film_grain.enabled,
        |ui| {
            slider_f32(
                ui,
                "Intensity",
                &mut post.film_grain.intensity,
                0.0..=1.0,
                "",
            );
            slider_f32(ui, "Response", &mut post.film_grain.response, 0.0..=1.0, "");
        },
    );
    effect_section(
        ui,
        "Depth of field",
        "pp_dof",
        &mut post.depth_of_field.enabled,
        |ui| {
            // Широкие диапазоны — логарифмическая шкала, иначе малые значения не выбрать.
            slider_f32_log(
                ui,
                "Focus distance",
                &mut post.depth_of_field.focus_distance,
                0.001..=10_000.0,
                " m",
            );
            slider_f32_log(
                ui,
                "Aperture",
                &mut post.depth_of_field.aperture,
                0.1..=64.0,
                "",
            );
            slider_f32_log(
                ui,
                "Focal length",
                &mut post.depth_of_field.focal_length_mm,
                1.0..=1000.0,
                " mm",
            );
            slider_f32(
                ui,
                "Max blur",
                &mut post.depth_of_field.max_blur_px,
                0.0..=256.0,
                " px",
            );
        },
    );
    effect_section(
        ui,
        "Motion blur",
        "pp_motion",
        &mut post.motion_blur.enabled,
        |ui| {
            slider_f32(
                ui,
                "Shutter angle",
                &mut post.motion_blur.shutter_angle_deg,
                0.1..=360.0,
                "°",
            );
            ui.label("Samples");
            slider(ui, egui::Slider::new(&mut post.motion_blur.samples, 4..=32));
            ui.end_row();
            slider_f32(
                ui,
                "Max blur",
                &mut post.motion_blur.max_blur_px,
                0.0..=256.0,
                " px",
            );
        },
    );
}

/// Секция эффекта постобработки: флажок Enabled и сетка полей, неактивная при выключенном эффекте.
fn effect_section(
    ui: &mut egui::Ui,
    title: &str,
    salt: &str,
    enabled: &mut bool,
    fields: impl FnOnce(&mut egui::Ui),
) {
    egui::CollapsingHeader::new(title)
        .id_salt(salt)
        .show(ui, |ui| {
            ui.checkbox(enabled, "Enabled");
            ui.add_enabled_ui(*enabled, |ui| {
                egui::Grid::new((salt, "fields"))
                    .num_columns(2)
                    .show(ui, fields);
            });
        });
}

/// Строка сетки со слайдером для поля постобработки.
fn slider_f32(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
    slider_row(ui, label, egui::Slider::new(value, range).suffix(suffix));
}

/// Как `slider_f32`, но с логарифмической шкалой для диапазонов в несколько порядков.
fn slider_f32_log(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
    slider_row(
        ui,
        label,
        egui::Slider::new(value, range)
            .logarithmic(true)
            .custom_formatter(decimals(3))
            .suffix(suffix),
    );
}

/// Строка сетки с тремя каналами R, G, B.
fn drag_rgb(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut [f32; 3],
    range: std::ops::RangeInclusive<f32>,
) {
    ui.label(label);
    ui.horizontal(|ui| channel_fields(ui, value, range, &mut None));
    ui.end_row();
}

#[cfg(test)]
mod volumetric_fog_tests {
    use super::*;
    use crate::scene_edit::{EditorScene, NewObject};

    #[test]
    fn drawing_the_fog_section_does_not_edit_the_scene() {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        let id = state
            .edit_scene(|scene| scene.create_object(&NewObject::VolumetricFog, None))
            .unwrap();
        let fog = |state: &EditorState| {
            state
                .scene
                .as_ref()
                .unwrap()
                .object(&id)
                .unwrap()
                .volumetric_fog
                .unwrap()
        };
        // Крайние допустимые значения не подрезаются отрисовкой.
        let before = engine_scene::VolumetricFogComponent {
            size: [
                engine_scene::MIN_FOG_EXTENT,
                3.0,
                engine_scene::MAX_FOG_EXTENT,
            ],
            noise_scale: engine_scene::MIN_FOG_EXTENT,
            anisotropy: -engine_scene::MAX_FOG_ANISOTROPY,
            wind: [250.0, 0.0, -250.0],
            ..fog(&state)
        };
        state
            .edit_scene(|scene| scene.set_component(&id, Component::VolumetricFog(before)))
            .unwrap();
        let revision = state.scene.as_ref().unwrap().revision();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 1200.0),
                )),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show_volumetric_fog(ui, &mut state, &id, before);
            });
            output.textures_delta.clear();
        }
        assert_eq!(fog(&state), before);
        assert_eq!(state.scene.as_ref().unwrap().revision(), revision);
    }
}

#[cfg(test)]
mod particle_emitter_tests {
    use super::*;
    use crate::scene_edit::{EditorScene, NewObject};
    use engine_scene::{
        MAX_PARTICLE_CURVE_KEYS, ParticleBurstComponent, ParticleColorKeyComponent,
        ParticleEmitterComponent,
    };

    fn key(time: f32, color: [f32; 4]) -> ParticleColorKeyComponent {
        ParticleColorKeyComponent { time, color }
    }

    fn state_with_emitter() -> (EditorState, String) {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        let id = state
            .edit_scene(|scene| scene.create_object(&NewObject::Empty, None))
            .unwrap();
        state
            .edit_scene(|scene| {
                scene.set_component(
                    &id,
                    Component::ParticleEmitter(ParticleEmitterComponent::default()),
                )
            })
            .unwrap();
        (state, id)
    }

    fn emitter(state: &EditorState, id: &str) -> ParticleEmitterComponent {
        state
            .scene
            .as_ref()
            .unwrap()
            .object(id)
            .unwrap()
            .particle_emitter
            .clone()
            .unwrap()
    }

    /// Правка через путь инспектора: копия компонента меняется и записывается целиком.
    fn edit_emitter(
        state: &mut EditorState,
        id: &str,
        coalesce: Option<&str>,
        change: impl FnOnce(&mut ParticleEmitterComponent),
    ) -> Result<(), String> {
        let mut value = emitter(state, id);
        change(&mut value);
        state
            .scene
            .as_mut()
            .unwrap()
            .edit_object(id, coalesce, |object| {
                object.particle_emitter = Some(value);
                Ok(())
            })
    }

    #[test]
    fn color_keys_fill_the_widest_gap_up_to_the_scene_limit() {
        let mut keys = Vec::new();
        assert!(add_particle_color_key(&mut keys));
        assert_eq!(keys, [key(0.0, [1.0; 4])]);
        keys[0].color = [2.0, 0.0, 0.0, 1.0];
        assert!(add_particle_color_key(&mut keys));
        assert_eq!(
            keys[1],
            key(1.0, [2.0, 0.0, 0.0, 1.0]),
            "edge copies the nearest key"
        );
        keys[1].color = [0.0, 0.0, 2.0, 0.0];
        assert!(add_particle_color_key(&mut keys));
        assert_eq!(
            keys[1],
            key(0.5, [1.0, 0.0, 1.0, 0.5]),
            "middle averages neighbours"
        );
        assert!(add_particle_color_key(&mut keys));
        assert_eq!(keys.len(), MAX_PARTICLE_CURVE_KEYS);
        assert_eq!(keys[1].time, 0.25);

        let full = keys.clone();
        assert!(!add_particle_color_key(&mut keys));
        assert_eq!(keys, full, "a full curve is left unchanged");
    }

    #[test]
    fn color_key_is_added_before_the_first_key_when_that_gap_is_widest() {
        let mut keys = vec![key(0.75, [0.5; 4])];
        assert!(add_particle_color_key(&mut keys));
        assert_eq!(keys, [key(0.0, [0.5; 4]), key(0.75, [0.5; 4])]);
    }

    #[test]
    fn color_key_time_range_stays_strictly_between_neighbours() {
        let keys = [key(0.0, [1.0; 4]), key(0.4, [1.0; 4]), key(0.6, [1.0; 4])];
        assert_eq!(
            particle_color_key_time_range(&keys, 0),
            0.0..=0.4_f32.next_down()
        );
        let middle = particle_color_key_time_range(&keys, 1);
        assert!(*middle.start() > 0.0 && *middle.end() < 0.6);
        assert_eq!(
            particle_color_key_time_range(&keys, 2),
            0.4_f32.next_up()..=1.0
        );
    }

    #[test]
    fn burst_and_duration_bounds_keep_bursts_inside_the_cycle() {
        assert!(particle_burst_time_max(2.0) < 2.0);
        assert_eq!(particle_burst_time_max(0.0), 0.0);
        let bursts = [ParticleBurstComponent {
            time: 1.5,
            count: 1,
        }];
        assert!(particle_duration_min(&bursts) > 1.5);
        assert_eq!(particle_duration_min(&[]), 0.001);
        assert_eq!(
            clamp_particle_color([-1.0, 3.0, 0.5, 1.5]),
            [0.0, 3.0, 0.5, 1.0]
        );
    }

    #[test]
    fn widget_bounds_produce_values_the_scene_accepts() {
        let (mut state, id) = state_with_emitter();
        edit_emitter(&mut state, &id, None, |value| {
            value.duration = 2.0;
            add_particle_burst(value);
            value.bursts[0].time = particle_burst_time_max(value.duration);
            for _ in 0..MAX_PARTICLE_CURVE_KEYS {
                assert!(add_particle_color_key(&mut value.color_over_life));
            }
            let range = particle_color_key_time_range(&value.color_over_life, 1);
            value.color_over_life[1].time = *range.end();
            value.color_over_life[2].color = clamp_particle_color([5.0, -1.0, 0.0, 2.0]);
        })
        .expect("bounded widget values pass engine-scene validation");
        let bursts = emitter(&state, &id).bursts;
        edit_emitter(&mut state, &id, None, |value| {
            value.duration = particle_duration_min(&bursts);
        })
        .expect("the shortest allowed duration keeps the burst inside the cycle");
    }

    #[test]
    fn invalid_burst_and_color_edits_are_rejected_without_changing_the_scene() {
        let (mut state, id) = state_with_emitter();
        let before = emitter(&state, &id);
        let duration = before.duration;
        type Edit = Box<dyn FnOnce(&mut ParticleEmitterComponent)>;
        let cases: [Edit; 4] = [
            Box::new(move |value| {
                value.bursts.push(ParticleBurstComponent {
                    time: duration,
                    count: 1,
                })
            }),
            Box::new(|value| {
                value.bursts.push(ParticleBurstComponent {
                    time: 0.0,
                    count: 0,
                })
            }),
            Box::new(|value| {
                value.color_over_life = (0..=MAX_PARTICLE_CURVE_KEYS)
                    .map(|index| key(index as f32 * 0.2, [1.0; 4]))
                    .collect()
            }),
            Box::new(|value| value.color_over_life = vec![key(0.5, [1.0; 4]), key(0.5, [1.0; 4])]),
        ];
        for case in cases {
            assert!(edit_emitter(&mut state, &id, None, case).is_err());
            assert_eq!(emitter(&state, &id), before);
        }
        assert!(
            edit_emitter(&mut state, &id, None, |value| {
                value.duration = 0.5;
            })
            .is_ok()
        );
        let shortened = emitter(&state, &id);
        assert!(
            edit_emitter(&mut state, &id, None, |value| {
                value.bursts.push(ParticleBurstComponent {
                    time: 0.4,
                    count: 1,
                });
                value.duration = 0.4;
            })
            .is_err(),
            "shortening the cycle below a burst is rejected"
        );
        assert_eq!(emitter(&state, &id), shortened);
    }

    #[test]
    fn particle_wind_influence_edits_group_and_undo() {
        let (mut state, id) = state_with_emitter();
        let initial = emitter(&state, &id);
        let key = format!("{id}/particle_emitter");
        for influence in [0.5, 1.0, 4.0] {
            edit_emitter(&mut state, &id, Some(&key), |value| {
                value.wind_influence = influence
            })
            .unwrap();
        }
        state.scene.as_mut().unwrap().end_continuous_edit();
        assert_eq!(emitter(&state, &id).wind_influence, 4.0);
        assert!(edit_emitter(&mut state, &id, None, |value| value.wind_influence = 4.1).is_err());
        assert_eq!(emitter(&state, &id).wind_influence, 4.0);
        assert!(state.scene.as_mut().unwrap().undo());
        assert_eq!(emitter(&state, &id), initial);
        assert!(state.scene.as_mut().unwrap().redo());
        assert_eq!(emitter(&state, &id).wind_influence, 4.0);
    }

    #[test]
    fn inspector_draws_bursts_and_color_keys_without_editing_the_scene() {
        let (mut state, id) = state_with_emitter();
        edit_emitter(&mut state, &id, None, |value| {
            add_particle_burst(value);
            assert!(add_particle_color_key(&mut value.color_over_life));
            assert!(add_particle_color_key(&mut value.color_over_life));
        })
        .unwrap();
        let before = emitter(&state, &id);
        let revision = state.scene.as_ref().unwrap().revision();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 1200.0),
                )),
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show_particle_emitter(ui, &mut state, &id, &before);
            });
            output.textures_delta.clear();
        }
        assert_eq!(emitter(&state, &id), before);
        assert_eq!(state.scene.as_ref().unwrap().revision(), revision);
    }

    #[test]
    fn size_keys_fill_the_widest_gap_without_changing_the_curve() {
        let mut keys = Vec::new();
        add_particle_size_key(&mut keys);
        assert_eq!((keys[0].time, keys[0].size), (0.0, 1.0));
        add_particle_size_key(&mut keys);
        keys[1].size = 0.0;
        add_particle_size_key(&mut keys);
        assert_eq!((keys[1].time, keys[1].size), (0.5, 0.5));
        for _ in 0..3 {
            add_particle_size_key(&mut keys);
        }
        assert_eq!(keys.len(), MAX_PARTICLE_CURVE_KEYS);
        assert!(keys.windows(2).all(|pair| pair[0].time < pair[1].time));
    }

    #[test]
    fn mesh_emitter_inspector_and_segment_drag_are_one_undo_step() {
        let (mut state, id) = state_with_emitter();
        assert!(
            state
                .scene
                .as_ref()
                .and_then(|scene| scene.object(&id))
                .and_then(particle_mesh_problem)
                .is_some()
        );
        state
            .edit_scene(|scene| {
                scene.set_component(
                    &id,
                    Component::MeshRenderer(engine_scene::MeshRenderer {
                        model: VirtualPath::parse("rock.fbx").unwrap(),
                        texture: None,
                        material: None,
                        materials: Vec::new(),
                    }),
                )?;
                scene.edit_object(&id, None, |object| {
                    let emitter = object.particle_emitter.as_mut().unwrap();
                    emitter.render_mode = ParticleRenderMode::Mesh;
                    emitter.shape = engine_scene::ParticleShapeComponent::Segment {
                        length: 1.0,
                        angle: 0.3,
                    };
                    add_particle_size_key(&mut emitter.size_over_life);
                    add_particle_color_key(&mut emitter.color_over_life);
                    Ok(())
                })
            })
            .unwrap();
        let before = emitter(&state, &id);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_particle_emitter(ui, &mut state, &id, &before);
            });
            output.textures_delta.clear();
        }
        assert_eq!(emitter(&state, &id), before);

        let drag = format!("{id}/particle_emitter");
        for length in [2.0, 3.0, 4.0] {
            edit_emitter(&mut state, &id, Some(&drag), |value| {
                value.shape = engine_scene::ParticleShapeComponent::Segment { length, angle: 0.3 };
            })
            .unwrap();
        }
        state.scene.as_mut().unwrap().end_continuous_edit();
        assert!(state.scene.as_mut().unwrap().undo());
        assert_eq!(emitter(&state, &id), before);
    }

    #[test]
    fn burst_and_color_key_edits_undo_and_redo_one_step_each() {
        let (mut state, id) = state_with_emitter();
        let initial = emitter(&state, &id);

        commit_list_change(&mut state, &id, |object| {
            add_particle_burst(object.particle_emitter.as_mut().unwrap());
        });
        let added = emitter(&state, &id);
        assert_eq!(added.bursts.len(), 1);
        // Перетаскивание объединяется в одну запись, но не с добавлением.
        let drag = format!("{id}/particle_emitter");
        for count in [20, 30] {
            edit_emitter(&mut state, &id, Some(&drag), |value| {
                value.bursts[0].count = count;
            })
            .unwrap();
        }
        state.scene.as_mut().unwrap().end_continuous_edit();
        commit_list_change(&mut state, &id, |object| {
            let emitter = object.particle_emitter.as_mut().unwrap();
            assert!(add_particle_color_key(&mut emitter.color_over_life));
            assert!(add_particle_color_key(&mut emitter.color_over_life));
        });
        let with_keys = emitter(&state, &id);
        assert_eq!(with_keys.bursts[0].count, 30);
        assert_eq!(with_keys.color_over_life.len(), 2);
        commit_list_change(&mut state, &id, |object| {
            object
                .particle_emitter
                .as_mut()
                .unwrap()
                .color_over_life
                .remove(0);
        });
        assert_eq!(emitter(&state, &id).color_over_life, [key(1.0, [1.0; 4])]);

        let scene = state.scene.as_mut().unwrap();
        assert!(scene.undo());
        assert_eq!(
            emitter(&state, &id),
            with_keys,
            "undo restores the removed key"
        );
        let scene = state.scene.as_mut().unwrap();
        assert!(scene.undo());
        assert_eq!(emitter(&state, &id).color_over_life, []);
        assert_eq!(emitter(&state, &id).bursts[0].count, 30);
        let scene = state.scene.as_mut().unwrap();
        assert!(scene.undo());
        assert_eq!(emitter(&state, &id), added, "the whole drag is one step");
        let scene = state.scene.as_mut().unwrap();
        assert!(scene.undo());
        assert_eq!(emitter(&state, &id), initial);

        for _ in 0..3 {
            assert!(state.scene.as_mut().unwrap().redo());
        }
        assert_eq!(emitter(&state, &id), with_keys);
        assert!(state.scene.as_mut().unwrap().redo());
        assert_eq!(emitter(&state, &id).color_over_life, [key(1.0, [1.0; 4])]);
    }
}

#[cfg(test)]
mod animation_marker_tests {
    use super::*;
    use crate::scene_edit::{EditorScene, NewObject};
    use egui::{Event, PointerButton, RawInput, Rect, pos2, vec2};

    fn marker(name: &str) -> AnimationMarker {
        AnimationMarker {
            clip: "Walk".to_owned(),
            name: name.to_owned(),
            time: 0.25,
        }
    }

    fn render_animator(
        ctx: &egui::Context,
        state: &mut EditorState,
        id: &str,
        width: f32,
        time: f64,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let animator = state
            .scene
            .as_ref()
            .unwrap()
            .object(id)
            .unwrap()
            .animator
            .clone()
            .unwrap();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 700.0))),
            time: Some(time),
            events,
            ..RawInput::default()
        };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| show_animator(ui, state, id, &animator));
        })
    }

    fn text_position(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.rect.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("text {label:?} not found in animator UI"))
    }

    fn text_rects(output: &egui::FullOutput, value: &str) -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text == value => {
                    Some(Rect::from_min_size(text.pos, text.galley.rect.size()))
                }
                _ => None,
            })
            .collect()
    }

    fn click_add_marker(
        ctx: &egui::Context,
        state: &mut EditorState,
        id: &str,
        position: egui::Pos2,
    ) {
        let mut time = 1.0;
        for events in [
            vec![Event::PointerMoved(position)],
            vec![Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
            Vec::new(),
        ] {
            let mut output = render_animator(ctx, state, id, 900.0, time, events);
            output.textures_delta.clear();
            time += 0.1;
        }
    }

    #[test]
    fn new_marker_uses_default_motion_then_first_clip_and_first_free_name() {
        let animator = engine_scene::AnimatorComponent {
            default_motion: Some("Jump".to_owned()),
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            markers: vec![marker("marker1"), marker("marker3")],
            ..engine_scene::AnimatorComponent::new()
        };
        assert_eq!(
            new_animation_marker(&animator),
            AnimationMarker {
                clip: "Jump".to_owned(),
                name: "marker2".to_owned(),
                time: 0.0,
            }
        );

        let animator = engine_scene::AnimatorComponent {
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            ..engine_scene::AnimatorComponent::new()
        };
        assert_eq!(new_animation_marker(&animator).clip, "walk");
        assert_eq!(
            new_animation_marker(&engine_scene::AnimatorComponent::new()).clip,
            "clip"
        );

        let animator = engine_scene::AnimatorComponent {
            default_motion: Some("locomotion".to_owned()),
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            blend_trees: vec![engine_scene::animation::BlendTree {
                name: "locomotion".to_owned(),
                parameter: "speed".to_owned(),
                points: vec![
                    engine_scene::animation::BlendTreePoint {
                        clip: "walk".to_owned(),
                        threshold: 0.0,
                    },
                    engine_scene::animation::BlendTreePoint {
                        clip: "run".to_owned(),
                        threshold: 1.0,
                    },
                ],
            }],
            ..engine_scene::AnimatorComponent::new()
        };
        assert_eq!(new_animation_marker(&animator).clip, "walk");
    }

    #[test]
    fn marker_fields_and_remove_button_fit_a_350_pixel_inspector() {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        let id = state
            .scene
            .as_mut()
            .unwrap()
            .create_object(
                &NewObject::Mesh(
                    VirtualPath::parse("models/hero.fbx").unwrap(),
                    [0.0; 3].into(),
                ),
                None,
            )
            .unwrap();
        let animator = engine_scene::AnimatorComponent {
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            markers: vec![marker("marker1")],
            ..engine_scene::AnimatorComponent::new()
        };
        state
            .scene
            .as_mut()
            .unwrap()
            .set_component(&id, Component::Animator(animator))
            .unwrap();

        let ctx = egui::Context::default();
        let mut output = render_animator(&ctx, &mut state, &id, 350.0, 0.0, Vec::new());
        for value in ["Clip", "Walk", "Name", "marker1", "Time", "×"] {
            let rects = text_rects(&output, value);
            assert!(!rects.is_empty(), "marker UI text {value:?} is visible");
            assert!(
                rects
                    .iter()
                    .all(|rect| rect.left() >= 0.0 && rect.right() <= 350.0),
                "marker UI text {value:?} stays inside the 350 px panel: {rects:?}"
            );
        }
        output.textures_delta.clear();
    }

    #[test]
    fn add_marker_form_creates_valid_marker_and_undo_restores_the_list() {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        let id = state
            .scene
            .as_mut()
            .unwrap()
            .create_object(
                &NewObject::Mesh(
                    VirtualPath::parse("models/hero.fbx").unwrap(),
                    [0.0; 3].into(),
                ),
                None,
            )
            .unwrap();
        let original = engine_scene::AnimatorComponent {
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            markers: vec![marker("marker1")],
            ..engine_scene::AnimatorComponent::new()
        };
        state
            .scene
            .as_mut()
            .unwrap()
            .set_component(&id, Component::Animator(original.clone()))
            .unwrap();

        let ctx = egui::Context::default();
        let mut output = render_animator(&ctx, &mut state, &id, 900.0, 0.0, Vec::new());
        let position = text_position(&output, "Add marker");
        output.textures_delta.clear();
        click_add_marker(&ctx, &mut state, &id, position);

        let added = state
            .scene
            .as_ref()
            .unwrap()
            .object(&id)
            .unwrap()
            .animator
            .as_ref()
            .unwrap();
        assert_eq!(
            added.markers,
            [
                marker("marker1"),
                AnimationMarker {
                    clip: "walk".to_owned(),
                    name: "marker2".to_owned(),
                    time: 0.0,
                }
            ]
        );
        assert!(state.scene.as_mut().unwrap().undo());
        assert_eq!(
            state
                .scene
                .as_ref()
                .unwrap()
                .object(&id)
                .unwrap()
                .animator
                .as_ref()
                .unwrap(),
            &original
        );
    }

    #[test]
    fn add_motion_matching_creates_a_valid_entry_and_undo_removes_it() {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        let id = state
            .scene
            .as_mut()
            .unwrap()
            .create_object(
                &NewObject::Mesh(
                    VirtualPath::parse("models/hero.fbx").unwrap(),
                    [0.0; 3].into(),
                ),
                None,
            )
            .unwrap();
        let original = engine_scene::AnimatorComponent {
            clips: vec![VirtualPath::parse("anims/walk.fbx").unwrap()],
            blend_trees: vec![engine_scene::animation::BlendTree {
                name: "matching1".to_owned(),
                parameter: "speed".to_owned(),
                points: vec![engine_scene::animation::BlendTreePoint {
                    clip: "walk".to_owned(),
                    threshold: 0.0,
                }],
            }],
            ..engine_scene::AnimatorComponent::new()
        };
        state
            .scene
            .as_mut()
            .unwrap()
            .set_component(&id, Component::Animator(original.clone()))
            .unwrap();

        let ctx = egui::Context::default();
        let mut output = render_animator(&ctx, &mut state, &id, 900.0, 0.0, Vec::new());
        let position = text_position(&output, "Add motion matching");
        output.textures_delta.clear();
        click_add_marker(&ctx, &mut state, &id, position);

        let animator = state
            .scene
            .as_ref()
            .unwrap()
            .object(&id)
            .unwrap()
            .animator
            .clone()
            .unwrap();
        assert_eq!(animator.matching.len(), 1);
        let matching = &animator.matching[0];
        assert_eq!(matching.name, "matching2", "имя tree занято");
        assert_eq!(matching.clips[0].clip, "walk");
        assert_eq!(matching.search_interval, 0.1);

        let mut output = render_animator(&ctx, &mut state, &id, 900.0, 2.0, Vec::new());
        for label in [
            "Search interval",
            "Blend time",
            "Velocity",
            "Add matching clip",
        ] {
            text_position(&output, label);
        }
        output.textures_delta.clear();

        assert!(state.scene.as_mut().unwrap().undo());
        assert_eq!(
            state
                .scene
                .as_ref()
                .unwrap()
                .object(&id)
                .unwrap()
                .animator
                .as_ref()
                .unwrap(),
            &original
        );
    }
}
