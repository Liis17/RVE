//! Inspector for files and folders selected in Project: materials and shaders, physics
//! materials, camera settings, post-processing and a summary with actions for other assets.

use super::material_form as form;
use crate::assets_fs::AssetKind;
use crate::icons::{file_icon, folder_icon, project_file_icon};
use crate::materials::{material_to_toml_value, shader_schema, sorted_paths};
use crate::project::OpenProject;
use crate::state::{Action, AssetDrag, EditorState};
use engine_files::VirtualPath;
use engine_scene::{
    AcousticMaterialAsset, AcousticMaterialPreset, CameraSettings, CombineMode, MaterialAlphaMode,
    MaterialAsset, PhysicsMaterialSettings, PostProcessSettings, ShaderProperty,
    ShaderPropertyDefault, ShaderPropertyKind,
};
use engine_terrain::{
    DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH, DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD, MAX_TERRAIN_LAYERS,
    TerrainDesc, TerrainLayer, TerrainRenderSettings, TerrainTileVariation,
    TerrainVariationProjections, minimum_lod_base_distance,
};
use std::collections::{BTreeMap, BTreeSet};

/// Файл настроек, открытый в Inspector: значения прочитаны с диска при выборе в Project.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetEdit {
    pub path: String,
    /// Ошибка чтения или разбора показывается в Inspector вместо полей.
    pub data: Result<AssetData, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssetData {
    /// Каждое изменение сразу записывается в файл.
    PhysicsMaterial(PhysicsMaterialSettings),
    /// Черновик записывается кнопкой Save, чтобы мир не пересобирался на каждом кадре drag.
    CameraSettings {
        saved: CameraSettings,
        draft: CameraSettings,
    },
    PostProcess {
        saved: Box<PostProcessSettings>,
        draft: Box<PostProcessSettings>,
    },
    /// Черновик .rveacoustic сохраняется явно, чтобы не менять материал во время редактирования.
    AcousticMaterial {
        saved: AcousticMaterialDraft,
        draft: AcousticMaterialDraft,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum AcousticMaterialDraft {
    Preset(AcousticMaterialPreset),
    Explicit(AcousticMaterialAsset),
}

impl AssetEdit {
    /// Читает файл настроек; для остальных видов ресурсов — `None`.
    pub fn load(project: &OpenProject, path: &str) -> Option<Self> {
        if is_acoustic_material_path(path) {
            let data = project.read_text(path).and_then(|source| {
                load_acoustic_material(path, &source)
                    .map(|material| AssetData::AcousticMaterial {
                        saved: material.clone(),
                        draft: material,
                    })
                    .map_err(|error| error.to_string())
            });
            return Some(Self {
                path: path.to_owned(),
                data,
            });
        }
        let kind = AssetKind::of(path);
        if !matches!(
            kind,
            AssetKind::PhysicsMaterial | AssetKind::CameraSettings | AssetKind::PostProcess
        ) {
            return None;
        }
        let data = project.read_text(path).and_then(|source| match kind {
            AssetKind::PhysicsMaterial => PhysicsMaterialSettings::parse(path, &source)
                .map(AssetData::PhysicsMaterial)
                .map_err(|error| error.to_string()),
            AssetKind::CameraSettings => CameraSettings::parse(path, &source)
                .map(|saved| AssetData::CameraSettings {
                    saved,
                    draft: saved,
                })
                .map_err(|error| error.to_string()),
            _ => PostProcessSettings::parse(path, &source)
                .map(|saved| AssetData::PostProcess {
                    draft: Box::new(saved.clone()),
                    saved: Box::new(saved),
                })
                .map_err(|error| error.to_string()),
        });
        Some(Self {
            path: path.to_owned(),
            data,
        })
    }
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    let is_dir = super::project_panel::find_folder(&state.asset_tree, path).is_some();
    let kind = AssetKind::of(path);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| match kind {
            _ if is_dir => show_folder(ui, state, path),
            _ if is_acoustic_material_path(path) => {
                asset_header(ui, state, path, kind);
                show_acoustic_material_settings(ui, state, path);
            }
            AssetKind::Material => show_material(ui, state, path),
            AssetKind::Shader => show_shader(ui, state, path),
            AssetKind::Terrain => {
                asset_header(ui, state, path, kind);
                show_terrain_manifest(ui, state, path);
            }
            AssetKind::PhysicsMaterial | AssetKind::CameraSettings | AssetKind::PostProcess => {
                asset_header(ui, state, path, kind);
                show_settings(ui, state, path);
            }
            _ => {
                asset_header(ui, state, path, kind);
                show_file_actions(ui, state, path, kind);
            }
        });
}

#[derive(Clone)]
struct TerrainManifestDraft {
    revision: u64,
    pending: bool,
    desc: TerrainDesc,
    paths: BTreeMap<u8, TerrainLayerPathDraft>,
}

#[derive(Clone)]
struct TerrainLayerPathDraft {
    albedo: String,
    normal: String,
    height: String,
}

impl TerrainManifestDraft {
    fn new(revision: u64, desc: TerrainDesc) -> Self {
        let paths = desc
            .layers
            .iter()
            .map(|layer| {
                (
                    layer.id,
                    TerrainLayerPathDraft {
                        albedo: layer.albedo.clone(),
                        normal: layer.normal.clone().unwrap_or_default(),
                        height: layer.height.clone().unwrap_or_default(),
                    },
                )
            })
            .collect();
        Self {
            revision,
            pending: false,
            desc,
            paths,
        }
    }
}

pub(super) fn show_terrain_manifest(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    let Some(assets_root) = state
        .project
        .as_ref()
        .map(|project| project.assets_dir.root().to_owned())
    else {
        ui.label("Open a project to edit terrain assets");
        return;
    };
    let loaded = state
        .scene
        .as_mut()
        .map(|scene| scene.load_terrain_path(&assets_root, path));
    if let Some(Err(error)) = loaded {
        ui.colored_label(ui.visuals().error_fg_color, error);
        return;
    }
    let terrain = state
        .scene
        .as_ref()
        .and_then(|scene| scene.terrains().by_path(path))
        .map(|terrain| {
            (
                terrain.revision(),
                crate::terrain_edit::pages::header(terrain.desc()),
                terrain.needs_save(),
            )
        });
    let Some((revision, desc, dirty)) = terrain else {
        ui.label("Open a scene to edit terrain assets");
        return;
    };

    let playing = state.is_playing();
    let entries = state.scene.as_ref().unwrap().terrains();
    let slot = entries.slot_for_path(path).unwrap();
    state
        .compression
        .inspector(ui, (entries.registry_id, slot), playing);
    ui.horizontal(|ui| {
        ui.label(if dirty {
            "Unsaved terrain changes"
        } else {
            "Terrain is saved"
        });
        if dirty
            && ui
                .add_enabled(!state.is_playing(), egui::Button::new("Save Terrain"))
                .clicked()
        {
            state.action(crate::state::Action::SaveTerrain);
        }
    });
    ui.separator();

    let draft_id = ui.make_persistent_id(("terrain_manifest", path));
    let mut draft = ui
        .data_mut(|data| data.get_temp::<TerrainManifestDraft>(draft_id))
        .filter(|draft| draft.revision == revision)
        .unwrap_or_else(|| TerrainManifestDraft::new(revision, desc));
    let key = format!("terrain/{path}/manifest");
    let mut changed = false;
    let mut finished = false;
    let mut discrete_changed = false;
    let mut add_layer = false;
    let mut remove_layer = None;

    ui.add_enabled_ui(!state.is_playing(), |ui| {
        let enter_pressed = ui.input(|input| input.key_pressed(egui::Key::Enter));
        egui::Grid::new(("terrain_manifest_geometry", path))
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Cell Size");
                let response = ui.add(
                    egui::DragValue::new(&mut draft.desc.cell_size)
                        .range(0.25..=4.0)
                        .speed(0.01)
                        .suffix(" m"),
                );
                note_terrain_response(&response, &mut changed, &mut finished);
                ui.end_row();
                ui.label("Height Step");
                let response = ui.add(
                    egui::DragValue::new(&mut draft.desc.height_step)
                        .range(f64::MIN_POSITIVE..=1024.0)
                        .speed(0.0001),
                );
                note_terrain_response(&response, &mut changed, &mut finished);
                ui.end_row();
            });

        ui.separator();
        ui.heading(format!("Layers ({})", draft.desc.layers.len()));
        let can_remove_layer = draft.desc.layers.len() > 1;
        for layer in &mut draft.desc.layers {
            egui::CollapsingHeader::new(format!("{} — {}", layer.id, layer.name))
                .id_salt(("terrain_layer", path, layer.id))
                .show(ui, |ui| {
                    let path_draft =
                        draft
                            .paths
                            .entry(layer.id)
                            .or_insert_with(|| TerrainLayerPathDraft {
                                albedo: layer.albedo.clone(),
                                normal: layer.normal.clone().unwrap_or_default(),
                                height: layer.height.clone().unwrap_or_default(),
                            });
                    egui::Grid::new(("terrain_layer_fields", path, layer.id))
                        .num_columns(2)
                        .show(ui, |ui| {
                            ui.label("Name");
                            let response = ui.text_edit_singleline(&mut layer.name);
                            note_terrain_response(&response, &mut changed, &mut finished);
                            ui.end_row();
                            ui.label("Albedo");
                            let response = ui.text_edit_singleline(&mut path_draft.albedo);
                            let commit =
                                response.lost_focus() || (response.has_focus() && enter_pressed);
                            if commit && path_draft.albedo != layer.albedo {
                                layer.albedo = path_draft.albedo.clone();
                                changed = true;
                            }
                            finished |= commit;
                            ui.end_row();
                            ui.label("Normal");
                            let response = ui.text_edit_singleline(&mut path_draft.normal);
                            let commit =
                                response.lost_focus() || (response.has_focus() && enter_pressed);
                            let normal = (!path_draft.normal.trim().is_empty())
                                .then(|| path_draft.normal.clone());
                            if commit && normal != layer.normal {
                                layer.normal = normal;
                                changed = true;
                            }
                            finished |= commit;
                            ui.end_row();
                            ui.label("Height");
                            let response = ui.text_edit_singleline(&mut path_draft.height);
                            let commit =
                                response.lost_focus() || (response.has_focus() && enter_pressed);
                            let height = (!path_draft.height.trim().is_empty())
                                .then(|| path_draft.height.clone());
                            if commit && height != layer.height {
                                layer.height = height;
                                changed = true;
                            }
                            finished |= commit;
                            ui.end_row();
                            ui.label("Tiling");
                            let response = ui.add(
                                egui::DragValue::new(&mut layer.tiling)
                                    .range(f64::MIN_POSITIVE..=1024.0)
                                    .speed(0.01),
                            );
                            note_terrain_response(&response, &mut changed, &mut finished);
                            ui.end_row();
                            ui.label("Roughness");
                            let response = ui.add(
                                egui::DragValue::new(&mut layer.roughness)
                                    .range(0.0..=1.0)
                                    .speed(0.01),
                            );
                            note_terrain_response(&response, &mut changed, &mut finished);
                            ui.end_row();
                            ui.label("Variation");
                            let before_variation = layer.variation;
                            egui::ComboBox::from_id_salt((
                                "terrain_layer_variation",
                                path,
                                layer.id,
                            ))
                            .selected_text(format!("{:?}", layer.variation))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut layer.variation,
                                    TerrainTileVariation::Off,
                                    "Off",
                                );
                                ui.selectable_value(
                                    &mut layer.variation,
                                    TerrainTileVariation::Offset,
                                    "Offset",
                                );
                                ui.selectable_value(
                                    &mut layer.variation,
                                    TerrainTileVariation::QuarterTurns,
                                    "Quarter Turns",
                                );
                                ui.selectable_value(
                                    &mut layer.variation,
                                    TerrainTileVariation::Free,
                                    "Free",
                                );
                            });
                            let value_changed = before_variation != layer.variation;
                            changed |= value_changed;
                            discrete_changed |= value_changed;
                            ui.end_row();
                        });
                    if can_remove_layer && ui.small_button("Remove Layer").clicked() {
                        remove_layer = Some(layer.id);
                    }
                });
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    draft.desc.layers.len() < MAX_TERRAIN_LAYERS,
                    egui::Button::new("Add Layer"),
                )
                .clicked()
            {
                add_layer = true;
            }
        });

        ui.separator();
        ui.heading("Render");
        let cell_size = draft.desc.cell_size;
        let render = draft
            .desc
            .render
            .get_or_insert_with(TerrainRenderSettings::default);
        let resolved = render.resolve(cell_size);
        egui::Grid::new(("terrain_render_settings", path))
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("LOD Base Distance");
                let mut value = render
                    .lod_base_distance
                    .unwrap_or(resolved.lod_base_distance);
                let response = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(minimum_lod_base_distance(cell_size) as f32..=1_000_000.0)
                        .speed(0.5)
                        .suffix(" m"),
                );
                if response.changed() {
                    render.lod_base_distance = Some(value);
                }
                note_terrain_response(&response, &mut changed, &mut finished);
                ui.end_row();
                ui.label("Height Blend Depth");
                let mut value = render
                    .height_blend_depth
                    .unwrap_or(DEFAULT_TERRAIN_HEIGHT_BLEND_DEPTH);
                let response = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(f32::MIN_POSITIVE..=1.0)
                        .speed(0.01),
                );
                if response.changed() {
                    render.height_blend_depth = Some(value);
                }
                note_terrain_response(&response, &mut changed, &mut finished);
                ui.end_row();
                ui.label("Triplanar Threshold");
                let mut value = render
                    .triplanar_threshold
                    .unwrap_or(DEFAULT_TERRAIN_TRIPLANAR_THRESHOLD);
                let response = ui.add(
                    egui::DragValue::new(&mut value)
                        .range(0.0..=1.0)
                        .speed(0.01),
                );
                if response.changed() {
                    render.triplanar_threshold = Some(value);
                }
                note_terrain_response(&response, &mut changed, &mut finished);
                ui.end_row();
                ui.label("Variation Projections");
                let current = render
                    .variation_projections
                    .unwrap_or(TerrainVariationProjections::All);
                let before_variation_projections = render.variation_projections;
                egui::ComboBox::from_id_salt(("terrain_variation_projection", path))
                    .selected_text(match current {
                        TerrainVariationProjections::All => "All",
                        TerrainVariationProjections::TopOnly => "Top Only",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut render.variation_projections,
                            Some(TerrainVariationProjections::All),
                            "All",
                        );
                        ui.selectable_value(
                            &mut render.variation_projections,
                            Some(TerrainVariationProjections::TopOnly),
                            "Top Only",
                        );
                    });
                let value_changed = before_variation_projections != render.variation_projections;
                changed |= value_changed;
                discrete_changed |= value_changed;
                ui.end_row();
            });
    });

    let mut remove_foliage = None;
    ui.add_enabled_ui(!state.is_playing(), |ui| {
        ui.collapsing("Foliage Types", |ui| {
            for foliage in &mut draft.desc.foliage_types {
                ui.push_id(foliage.id, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(foliage.id.to_string());
                        note_terrain_response(
                            &ui.text_edit_singleline(&mut foliage.name),
                            &mut changed,
                            &mut finished,
                        );
                        if ui.button("Remove").clicked() {
                            remove_foliage = Some(foliage.id);
                        }
                    });
                    foliage_fields(
                        ui,
                        state,
                        path,
                        foliage,
                        &mut changed,
                        &mut finished,
                        &mut discrete_changed,
                    );
                });
            }
            if ui.button("Add Foliage Type").clicked()
                && let Some(id) =
                    (0..255).find(|id| draft.desc.foliage_types.iter().all(|f| f.id != *id))
            {
                draft
                    .desc
                    .foliage_types
                    .push(engine_terrain::TerrainFoliageType::new(
                        id,
                        format!("Foliage {id}"),
                    ));
                changed = true;
                discrete_changed = true;
            }
        });
    });
    if (remove_foliage.is_some() || remove_layer.is_some())
        && state
            .scene
            .as_ref()
            .unwrap()
            .terrains()
            .by_slot(slot)
            .unwrap()
            .pages()
            .is_some()
    {
        use crate::terrain_generate::{Input, Kind};
        let kind = match remove_foliage {
            Some(id) => Kind::RemoveFoliage(id),
            None => Kind::RemoveLayer(remove_layer.unwrap()),
        };
        let scene = state.scene.as_mut().unwrap();
        scene.end_continuous_edit();
        let result = Input::for_action(scene, slot, assets_root, kind)
            .and_then(|input| state.terrain_generate.start(scene, input, kind));
        if let Err(message) = result {
            state.log.error(message);
        }
        ui.ctx()
            .data_mut(|data| data.remove::<TerrainManifestDraft>(draft_id));
        return;
    }
    if let Some(id) = remove_foliage {
        state.edit_scene(|scene| scene.remove_terrain_foliage_type_by_path(path, id));
        ui.ctx()
            .data_mut(|data| data.remove::<TerrainManifestDraft>(draft_id));
        return;
    }
    if let Some(layer_id) = remove_layer {
        state.edit_scene(|scene| scene.remove_terrain_layer_by_path(path, layer_id));
        ui.ctx()
            .data_mut(|data| data.remove::<TerrainManifestDraft>(draft_id));
        if let Some(scene) = &mut state.scene {
            scene.end_continuous_edit();
        }
        return;
    }
    if add_layer {
        let layer_id =
            (0..=u8::MAX - 1).find(|id| draft.desc.layers.iter().all(|layer| layer.id != *id));
        if let Some(layer_id) = layer_id {
            let layer = TerrainLayer::new(
                layer_id,
                format!("Layer {layer_id}"),
                draft.desc.layers[0].albedo.clone(),
            );
            state.edit_scene(|scene| scene.add_terrain_layer_by_path(path, layer));
        }
        ui.ctx()
            .data_mut(|data| data.remove::<TerrainManifestDraft>(draft_id));
        if let Some(scene) = &mut state.scene {
            scene.end_continuous_edit();
        }
        return;
    }
    if let Err(error) = draft.desc.validate() {
        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
    }
    // The draft is settings-only. On a paged asset keep intermediate
    // slider values here and commit once when the gesture ends.
    draft.pending |= changed;
    let editing = !finished
        && !discrete_changed
        && (ui.input(|i| i.pointer.primary_down()) || ui.ctx().egui_wants_keyboard_input())
        && state
            .scene
            .as_ref()
            .unwrap()
            .terrains()
            .by_slot(slot)
            .unwrap()
            .pages()
            .is_some();
    if draft.pending && !editing {
        draft.pending = false;
        let committed = state.edit_scene(|scene| {
            scene.set_terrain_settings_by_path(path, draft.desc.clone(), Some(&key))
        });
        if committed.is_some()
            && let Some(revision) = state
                .scene
                .as_ref()
                .and_then(|scene| scene.terrains().by_path(path))
                .map(|terrain| terrain.revision())
        {
            draft.revision = revision;
        }
    }
    if (discrete_changed || finished)
        && let Some(scene) = &mut state.scene
    {
        scene.end_continuous_edit_for(&key);
    }
    ui.ctx().data_mut(|data| data.insert_temp(draft_id, draft));
}

pub(super) fn set_foliage_kind(
    value: &mut engine_terrain::TerrainFoliageType,
    kind: Option<engine_terrain::TerrainFoliageKind>,
) {
    let previous = engine_terrain::TerrainFoliageType::with_kind(value.id, "", value.kind);
    let defaults = engine_terrain::TerrainFoliageType::with_kind(value.id, "", kind);
    let default_fade = value.fade_distance == value.max_distance * 0.1;
    if value.max_distance == previous.max_distance {
        value.max_distance = defaults.max_distance;
    }
    if default_fade {
        value.fade_distance = value.max_distance * 0.1;
    }
    if value.casts_shadow == previous.casts_shadow {
        value.casts_shadow = defaults.casts_shadow;
    }
    if value.wind_bend == previous.wind_bend {
        value.wind_bend = defaults.wind_bend;
    }
    value.kind = kind;
    value.texture = None;
    value.model = None;
    value.materials.clear();
    value.billboard_distance = 0.0;
    value.alpha_cutoff = 0.5;
    value.width = 1.0;
    value.height = 1.0;
}

#[allow(clippy::too_many_arguments)]
fn foliage_fields(
    ui: &mut egui::Ui,
    state: &EditorState,
    path: &str,
    value: &mut engine_terrain::TerrainFoliageType,
    changed: &mut bool,
    finished: &mut bool,
    discrete: &mut bool,
) {
    use engine_terrain::TerrainFoliageKind::{Card, Mesh};
    use engine_terrain::default_billboard_distance;
    let before = value.kind;
    egui::ComboBox::from_id_salt("kind")
        .selected_text(match value.kind {
            None => "Not set",
            Some(Card) => "Card",
            Some(Mesh) => "Mesh",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut value.kind, None, "Not set");
            ui.selectable_value(&mut value.kind, Some(Card), "Card");
            ui.selectable_value(&mut value.kind, Some(Mesh), "Mesh");
        });
    if before != value.kind {
        set_foliage_kind(value, value.kind);
        *changed = true;
        *discrete = true;
    }
    if value.kind.is_none() {
        ui.colored_label(ui.visuals().warn_fg_color, "Set kind to render this type");
    }
    let prefix = format!("{path}: foliage type {} ({}):", value.id, value.name);
    if let Some(warning) = state
        .log
        .entries()
        .rev()
        .find(|e| e.message.starts_with(&prefix))
    {
        ui.colored_label(ui.visuals().warn_fg_color, &warning.message);
    }
    egui::Grid::new("foliage_fields")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Density");
            let range = 0.0..=64.0;
            let r = ui.add(
                egui::DragValue::new(&mut value.density)
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Scale Min");
            let range = 0.01..=value.scale[1];
            let r = ui.add(
                egui::DragValue::new(&mut value.scale[0])
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Scale Max");
            let range = value.scale[0]..=100.0;
            let r = ui.add(
                egui::DragValue::new(&mut value.scale[1])
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Align to Normal");
            let range = 0.0..=1.0;
            let r = ui.add(
                egui::DragValue::new(&mut value.align_to_normal)
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Max Distance");
            let range = 1.0..=2000.0;
            let r = ui.add(
                egui::DragValue::new(&mut value.max_distance)
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Fade Distance");
            let range = 0.0..=value.max_distance;
            let r = ui.add(
                egui::DragValue::new(&mut value.fade_distance)
                    .range(range)
                    .speed(0.01),
            );
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            if value.kind == Some(Mesh) {
                ui.label("Billboard Distance");
                let r = ui
                    .add(
                        egui::DragValue::new(&mut value.billboard_distance)
                            .range(0.0..=2000.0)
                            .speed(0.1),
                    )
                    .on_hover_text(
                        "Farther instances are drawn as two crossed pictures of the model. \
                         0 or a value from Max Distance on turns them off",
                    );
                note_terrain_response(&r, changed, finished);
                ui.end_row();
            }
            ui.label("Wind Bend");
            let range = 0.0..=4.0;
            let tree = value
                .model
                .as_deref()
                .is_some_and(crate::assets_fs::is_tree);
            let r = ui
                .add_enabled(
                    !tree,
                    egui::DragValue::new(&mut value.wind_bend)
                        .range(range)
                        .speed(0.01),
                )
                .on_disabled_hover_text("A .rvetree bends by its own wind data");
            note_terrain_response(&r, changed, finished);
            ui.end_row();
            ui.label("Random Yaw");
            if ui.checkbox(&mut value.random_yaw, "").changed() {
                *changed = true;
                *discrete = true;
            }
            ui.end_row();
            ui.label("Casts Shadow");
            if ui.checkbox(&mut value.casts_shadow, "").changed() {
                *changed = true;
                *discrete = true;
            }
            ui.end_row();
            if value.kind == Some(Card) {
                ui.label("Alpha Cutoff");
                let r = ui.add(
                    egui::DragValue::new(&mut value.alpha_cutoff)
                        .range(0.0..=1.0)
                        .speed(0.01),
                );
                note_terrain_response(&r, changed, finished);
                ui.end_row();
                ui.label("Width");
                let r = ui.add(
                    egui::DragValue::new(&mut value.width)
                        .range(0.01..=20.0)
                        .speed(0.01),
                );
                note_terrain_response(&r, changed, finished);
                ui.end_row();
                ui.label("Height");
                let r = ui.add(
                    egui::DragValue::new(&mut value.height)
                        .range(0.01..=20.0)
                        .speed(0.01),
                );
                note_terrain_response(&r, changed, finished);
                ui.end_row();
            }
            let default_distance = default_billboard_distance(value.model.as_deref());
            let target = match value.kind {
                Some(Card) => Some(("Texture", AssetKind::Texture, &mut value.texture)),
                Some(Mesh) => Some(("Model", AssetKind::Model, &mut value.model)),
                None => None,
            };
            if let Some((label, kind, target)) = target {
                ui.label(label);
                if let Some(selected) = super::inspector::asset_picker(
                    ui,
                    label,
                    target.as_deref().unwrap_or("None"),
                    &state.assets_of_kind(kind),
                ) {
                    *target = Some(selected);
                    if value.kind == Some(Mesh) && value.billboard_distance == default_distance {
                        value.billboard_distance =
                            default_billboard_distance(value.model.as_deref());
                    }
                    *changed = true;
                    *discrete = true;
                }
                ui.end_row();
            }
            if value.kind == Some(Mesh) {
                let options = state.assets_of_kind(AssetKind::Material);
                let mut remove = None;
                for (part, material) in value.materials.iter_mut().enumerate() {
                    ui.label(format!("Material Part {part}"));
                    ui.horizontal(|ui| {
                        if let Some(selected) = super::inspector::asset_picker(
                            ui,
                            &format!("material_{part}"),
                            material,
                            &options,
                        ) {
                            *material = selected;
                            *changed = true;
                            *discrete = true;
                        }
                        if ui.small_button("Remove").clicked() {
                            remove = Some(part);
                        }
                    });
                    ui.end_row();
                }
                if let Some(part) = remove {
                    value.materials.remove(part);
                    *changed = true;
                    *discrete = true;
                }
                ui.label("Materials");
                ui.menu_button("Add Part Material", |ui| {
                    for option in &options {
                        if ui.button(option).clicked() {
                            value.materials.push(option.clone());
                            *changed = true;
                            *discrete = true;
                            ui.close();
                        }
                    }
                });
                ui.end_row();
            }
        });
}

fn note_terrain_response(response: &egui::Response, changed: &mut bool, finished: &mut bool) {
    *changed |= response.changed();
    *finished |= response.drag_stopped() || response.lost_focus();
}

/// Иконка, имя, вид и путь ресурса — общая шапка Inspector для файлов Project.
fn asset_header(ui: &mut egui::Ui, state: &EditorState, path: &str, kind: AssetKind) {
    let name = path.rsplit('/').next().unwrap_or(path);
    ui.horizontal(|ui| {
        if let Some(texture) = state.icons.get(project_file_icon(path)) {
            let size = ui.spacing().interact_size.y * 1.5;
            ui.image(egui::load::SizedTexture::new(
                texture,
                egui::vec2(size, size),
            ));
        }
        ui.heading(name);
    });
    egui::Grid::new(("asset-header", path))
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Type");
            ui.label(if is_acoustic_material_path(path) {
                "Acoustic Material"
            } else if crate::assets_fs::is_tree(path) {
                "Tree"
            } else if crate::asset_refs::is_generator(path) {
                "Terrain Generator Settings"
            } else if crate::assets_fs::is_geo_area(path) {
                "Real World Area"
            } else {
                kind_title(kind)
            });
            ui.end_row();
            ui.label("Path");
            ui.label(format!("Assets/{path}"));
            ui.end_row();
        });
    ui.separator();
}

/// Название вида ресурса в шапке Inspector.
pub fn kind_title(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Ui => "UI Canvas",
        AssetKind::Scene => "Scene",
        AssetKind::Prefab => "Prefab",
        AssetKind::Terrain => "Terrain",
        AssetKind::CameraSettings => "Camera Settings",
        AssetKind::PostProcess => "Post Process",
        AssetKind::ScreenShader => "Screen Shader",
        AssetKind::PhysicsMaterial => "Physics Material",
        AssetKind::Material => "Material",
        AssetKind::Shader => "Shader",
        AssetKind::Model => "Model",
        AssetKind::Texture => "Texture",
        AssetKind::Hdr => "HDR Texture",
        AssetKind::Audio => "Audio Clip",
        AssetKind::Script => "Lua Script",
        AssetKind::Other => "File",
    }
}

fn show_folder(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    let name = path.rsplit('/').next().unwrap_or(path);
    let count = super::project_panel::find_folder(&state.asset_tree, path).map_or(0, <[_]>::len);
    ui.horizontal(|ui| {
        if let Some(texture) = state.icons.get(folder_icon(name, count > 0)) {
            let size = ui.spacing().interact_size.y * 1.5;
            ui.image(egui::load::SizedTexture::new(
                texture,
                egui::vec2(size, size),
            ));
        }
        ui.heading(name);
    });
    egui::Grid::new(("folder-header", path))
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Type");
            ui.label("Folder");
            ui.end_row();
            ui.label("Path");
            ui.label(format!("Assets/{path}"));
            ui.end_row();
            ui.label("Items");
            ui.label(count.to_string());
            ui.end_row();
        });
    ui.separator();
    if ui.button("Open Folder").clicked() {
        super::project_panel::navigate(state, path);
    }
}

/// Действия для ресурсов без собственных настроек и превью текстуры.
fn show_file_actions(ui: &mut egui::Ui, state: &mut EditorState, path: &str, kind: AssetKind) {
    match kind {
        AssetKind::Scene | AssetKind::Prefab => {
            if ui.button("Open").clicked() {
                state.action(if kind == AssetKind::Prefab {
                    Action::OpenAsset(path.to_owned())
                } else {
                    Action::OpenScene(Some(path.to_owned()))
                });
            }
        }
        AssetKind::Ui => {
            if ui.button("Open in UI Editor").clicked() {
                crate::ui_editor::open(state, path);
            }
        }
        AssetKind::Model if crate::assets_fs::is_tree(path) => {
            if ui.button("Edit Tree").clicked() {
                crate::tree_edit::open(state, path);
            }
        }
        AssetKind::Script | AssetKind::ScreenShader => {
            if ui.button("Open in Editor").clicked() {
                open_external(state, path);
            }
        }
        AssetKind::Other if crate::image_convert::is_convertible(path) => {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Движок загружает текстуры только из PNG.",
            );
            let target = crate::image_convert::png_path(path);
            if ui
                .button("Convert to PNG")
                .on_hover_text(format!(
                    "Создаёт {target} и перемещает исходный файл в корзину"
                ))
                .clicked()
            {
                convert_image(state, path, &target, |file| {
                    crate::assets_fs::AssetsDir::recycle(file)
                });
            }
        }
        AssetKind::Texture | AssetKind::Hdr => {
            let project = state.project.as_ref();
            let texture = state.previews.get(path, || {
                project.and_then(|project| project.assets_dir.resolve(path).ok())
            });
            if let Some(texture) = texture {
                let side = ui.available_width().min(256.0);
                ui.image(egui::load::SizedTexture::new(
                    texture,
                    egui::vec2(side, side),
                ));
            }
        }
        _ => {}
    }
}

/// Заменяет файл неподдерживаемого формата на PNG с тем же именем: исходник уходит в корзину
/// только после успешной записи PNG. Конвертация идёт синхронно по явному нажатию кнопки.
pub(crate) fn convert_image(
    state: &mut EditorState,
    path: &str,
    target: &str,
    recycle: impl FnMut(&std::path::Path) -> std::io::Result<()>,
) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let files = project
        .assets_dir
        .resolve(path)
        .and_then(|source| Ok((source, project.assets_dir.resolve(target)?)));
    let result = files
        .map_err(|error| error.to_string())
        .and_then(|(source, png)| {
            crate::image_convert::convert_to_png(&source, &png).map(|()| png)
        });
    let png = match result {
        Ok(png) => png,
        Err(error) => {
            state
                .log
                .error(format!("Не удалось конвертировать {path}: {error}"));
            return;
        }
    };
    // Модели glTF ссылаются на JPEG напрямую: исходник удаляется, только когда ссылки переведены.
    match crate::asset_refs::retarget_references(&project.root, &project.assets_dir, path, target) {
        Ok(written) => {
            for source in written {
                state
                    .log
                    .info(format!("{source}: {path} заменён на {target}"));
            }
        }
        Err(error) => {
            let outcome = discard_unused_png(&error, &png);
            state.log.error(format!(
                "Не удалось конвертировать {path}: ссылки не обновлены: {}; {outcome}",
                error.message
            ));
            state.action(Action::RefreshTree);
            return;
        }
    }
    state.log.info(format!("{path} конвертирован в {target}"));
    match project.assets_dir.trash_with(&[path.to_owned()], recycle) {
        Ok(outcome) => super::project_panel::apply_trash_outcome(state, outcome),
        Err(error) => state.log.error(error.to_string()),
    }
    state.project_selection = Some(target.to_owned());
    state.inspected_asset = Some(target.to_owned());
    state.action(Action::RefreshTree);
}

/// Удаляет PNG, созданный неудавшейся конвертацией, чтобы её можно было повторить. Если откат
/// ссылок неполный, на PNG может ссылаться модель, поэтому файл остаётся.
pub(crate) fn discard_unused_png(
    error: &crate::asset_refs::RetargetError,
    png: &std::path::Path,
) -> String {
    if !error.restored {
        return format!(
            "{} оставлен: на него могут ссылаться невосстановленные файлы",
            png.display()
        );
    }
    match std::fs::remove_file(png) {
        Ok(()) => "созданный PNG удалён".to_owned(),
        Err(error) => format!("созданный PNG не удалён: {}: {error}", png.display()),
    }
}

/// Поля `.rvephysmat`, `.camerasettings` и `.postprocess`; во время Play только для чтения.
fn show_settings(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    if state
        .asset_edit
        .as_ref()
        .is_none_or(|edit| edit.path != path)
    {
        state.asset_edit = state
            .project
            .as_ref()
            .and_then(|project| AssetEdit::load(project, path));
    }
    let Some(mut edit) = state.asset_edit.take() else {
        return;
    };
    let enabled = !state.is_playing();
    match &mut edit.data {
        Err(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        }
        Ok(AssetData::PhysicsMaterial(settings)) => {
            let changed = ui
                .add_enabled_ui(enabled, |ui| physics_material_fields(ui, settings))
                .inner;
            if changed
                && let Some(project) = state.project.as_ref()
                && let Ok(virtual_path) = VirtualPath::parse(path)
                && let Err(error) = project.save_physics_material(&virtual_path, settings)
            {
                state.log.error(error);
            }
        }
        Ok(AssetData::CameraSettings { saved, draft }) => {
            ui.add_enabled_ui(enabled, |ui| camera_settings_fields(ui, path, draft));
            if let Some(save) = save_revert(ui, enabled, draft != saved) {
                if !save {
                    *draft = *saved;
                } else if let Ok(virtual_path) = VirtualPath::parse(path)
                    && state.save_camera_settings(&virtual_path, *draft)
                {
                    *saved = *draft;
                }
            }
        }
        Ok(AssetData::PostProcess { saved, draft }) => {
            let lut_options = super::inspector::lut_options(state);
            ui.add_enabled_ui(enabled, |ui| {
                super::inspector::post_process_sections(ui, draft, &lut_options);
            });
            if let Some(save) = save_revert(ui, enabled, draft != saved) {
                if !save {
                    draft.clone_from(saved);
                } else if let Ok(virtual_path) = VirtualPath::parse(path)
                    && state.save_post_process(&virtual_path, (**draft).clone())
                {
                    saved.clone_from(draft);
                }
            }
        }
        Ok(AssetData::AcousticMaterial { saved, draft }) => {
            ui.add_enabled_ui(enabled, |ui| acoustic_material_fields(ui, path, draft));
            if let Some(save) = save_revert(ui, enabled, draft != saved) {
                if !save {
                    *draft = saved.clone();
                } else if let (Some(project), Ok(virtual_path)) =
                    (state.project.as_ref(), VirtualPath::parse(path))
                    && let Ok(source) = acoustic_material_source(draft)
                {
                    match project.save_acoustic_material(&virtual_path, &source) {
                        Ok(()) => {
                            *saved = draft.clone();
                            state.action(Action::AcousticMaterialSaved(path.to_owned()));
                        }
                        Err(error) => state.log.error(error),
                    }
                }
            }
        }
    }
    state.asset_edit = Some(edit);
}

fn show_acoustic_material_settings(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    if state
        .asset_edit
        .as_ref()
        .is_none_or(|edit| edit.path != path)
    {
        state.asset_edit = state
            .project
            .as_ref()
            .and_then(|project| AssetEdit::load(project, path));
    }
    show_settings(ui, state, path);
}

pub(super) fn acoustic_material_fields(
    ui: &mut egui::Ui,
    path: &str,
    draft: &mut AcousticMaterialDraft,
) {
    let explicit = match draft {
        AcousticMaterialDraft::Preset(preset) => preset.properties(),
        AcousticMaterialDraft::Explicit(material) => *material,
    };
    egui::Grid::new(("acoustic_material_mode_grid", path))
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Material");
            egui::ComboBox::from_id_salt(("acoustic_material_mode", path))
                .selected_text(match draft {
                    AcousticMaterialDraft::Preset(preset) => format!(
                        "Preset: {}",
                        crate::project::acoustic_material_preset_label(*preset)
                    ),
                    AcousticMaterialDraft::Explicit(_) => "Explicit values".to_owned(),
                })
                .show_ui(ui, |ui| {
                    for preset in acoustic_material_presets() {
                        ui.selectable_value(
                            draft,
                            AcousticMaterialDraft::Preset(preset),
                            crate::project::acoustic_material_preset_label(preset),
                        );
                    }
                    ui.selectable_value(
                        draft,
                        AcousticMaterialDraft::Explicit(explicit),
                        "Explicit values",
                    );
                });
            ui.end_row();
        });
    if let AcousticMaterialDraft::Explicit(material) = draft {
        egui::Grid::new(("acoustic_material_coefficients", path))
            .num_columns(2)
            .show(ui, |ui| {
                for (axis, label) in ["Low", "Mid", "High"].into_iter().enumerate() {
                    field_drag(
                        ui,
                        &format!("Absorption {label}"),
                        &mut material.absorption[axis],
                        0.0..=1.0,
                    );
                }
                field_drag(ui, "Scattering", &mut material.scattering, 0.0..=1.0);
                for (axis, label) in ["Low", "Mid", "High"].into_iter().enumerate() {
                    field_drag(
                        ui,
                        &format!("Transmission {label}"),
                        &mut material.transmission[axis],
                        0.0..=1.0,
                    );
                }
            });
    }
}

fn load_acoustic_material(
    path: &str,
    source: &str,
) -> Result<AcousticMaterialDraft, engine_scene::AcousticMaterialError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PresetFile {
        preset: AcousticMaterialPreset,
    }
    if let Ok(parsed) = toml::from_str::<PresetFile>(source) {
        return Ok(AcousticMaterialDraft::Preset(parsed.preset));
    }
    AcousticMaterialAsset::parse(path, source).map(AcousticMaterialDraft::Explicit)
}

pub(super) fn acoustic_material_source(
    draft: &AcousticMaterialDraft,
) -> Result<String, engine_scene::AcousticMaterialError> {
    match draft {
        AcousticMaterialDraft::Preset(preset) => Ok(format!(
            "preset = \"{}\"\n",
            crate::project::acoustic_material_preset_name(*preset)
        )),
        AcousticMaterialDraft::Explicit(material) => material.to_toml(),
    }
}

pub(crate) fn is_acoustic_material_path(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".rveacoustic")
}

fn acoustic_material_presets() -> [AcousticMaterialPreset; 11] {
    use AcousticMaterialPreset as Preset;
    [
        Preset::Generic,
        Preset::Brick,
        Preset::Concrete,
        Preset::Ceramic,
        Preset::Gravel,
        Preset::Carpet,
        Preset::Glass,
        Preset::Plaster,
        Preset::Wood,
        Preset::Metal,
        Preset::Rock,
    ]
}

/// Кнопки Save и Revert черновика; `Some(true)` — Save, `Some(false)` — Revert.
fn save_revert(ui: &mut egui::Ui, enabled: bool, dirty: bool) -> Option<bool> {
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(enabled && dirty, egui::Button::new("Save"))
            .clicked()
        {
            return Some(true);
        }
        ui.add_enabled(enabled && dirty, egui::Button::new("Revert"))
            .clicked()
            .then_some(false)
    })
    .inner
}

fn physics_material_fields(ui: &mut egui::Ui, settings: &mut PhysicsMaterialSettings) -> bool {
    let mut changed = false;
    egui::Grid::new("physics_material_fields")
        .num_columns(2)
        .show(ui, |ui| {
            changed |= field_drag(
                ui,
                "Static Friction",
                &mut settings.static_friction,
                0.0..=f32::MAX,
            );
            changed |= field_drag(
                ui,
                "Dynamic Friction",
                &mut settings.dynamic_friction,
                0.0..=f32::MAX,
            );
            changed |= field_drag(ui, "Bounciness", &mut settings.bounciness, 0.0..=1.0);
            changed |= combine_row(ui, "Friction Combine", &mut settings.friction_combine);
            changed |= combine_row(ui, "Bounce Combine", &mut settings.bounce_combine);
        });
    changed
}

fn camera_settings_fields(ui: &mut egui::Ui, path: &str, settings: &mut CameraSettings) {
    use super::inspector::{ANTI_ALIASING_OPTIONS, anti_aliasing_label};
    egui::Grid::new(("camera_settings_fields", path))
        .num_columns(2)
        .show(ui, |ui| {
            let projection = &mut settings.projection;
            field_drag(ui, "Field of View", &mut projection.fov_deg, 1.0..=179.0);
            // Диапазоны держат near < far, чтобы черновик всегда проходил проверку файла.
            field_drag(
                ui,
                "Near",
                &mut projection.near,
                0.001..=projection.far - 0.001,
            );
            field_drag(
                ui,
                "Far",
                &mut projection.far,
                projection.near + 0.001..=f32::MAX,
            );
            let render = &mut settings.render;
            field_drag(ui, "Render Scale", &mut render.render_scale, 0.1..=1.0);
            ui.label("Clear Color");
            ui.color_edit_button_rgb(&mut render.clear_color);
            ui.end_row();
            ui.label("Anti-Aliasing");
            egui::ComboBox::from_id_salt(("camera_settings_aa", path))
                .selected_text(anti_aliasing_label(render.anti_aliasing))
                .show_ui(ui, |ui| {
                    for (value, label) in ANTI_ALIASING_OPTIONS {
                        ui.selectable_value(&mut render.anti_aliasing, value, label);
                    }
                });
            ui.end_row();
        });
}

fn field_drag(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    ui.label(label);
    let changed = ui
        .add(egui::DragValue::new(value).speed(0.01).range(range))
        .changed();
    ui.end_row();
    changed
}

fn combine_row(ui: &mut egui::Ui, label: &str, mode: &mut CombineMode) -> bool {
    ui.label(label);
    let before = *mode;
    egui::ComboBox::from_id_salt(label)
        .selected_text(combine_label(*mode))
        .show_ui(ui, |ui| {
            for option in [
                CombineMode::Average,
                CombineMode::Minimum,
                CombineMode::Multiply,
                CombineMode::Maximum,
            ] {
                ui.selectable_value(mode, option, combine_label(option));
            }
        });
    ui.end_row();
    *mode != before
}

fn combine_label(mode: CombineMode) -> &'static str {
    match mode {
        CombineMode::Average => "Average",
        CombineMode::Minimum => "Minimum",
        CombineMode::Multiply => "Multiply",
        CombineMode::Maximum => "Maximum",
    }
}

pub(super) fn show_material(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    form::show(ui, |ui| material_fields(ui, state, path));
}

fn material_fields(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    let icon = file_icon(AssetKind::Material).and_then(|name| state.icons.get(name));
    form::header(ui, path, file_name(path), icon);
    if let Some(cached) = state.materials.material(path).cloned() {
        if let Some(error) = &cached.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(mut material) = cached.effective_asset().cloned() else {
            return;
        };
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            if ui.add(form::action("Open in Editor")).clicked() {
                open_external(state, path);
            }
            if ui.add(form::action("Preview")).clicked() {
                request_preview(state, path);
            }
            for (label, redo) in [("Undo material", false), ("Redo material", true)] {
                if ui
                    .add_enabled(
                        cached.draft.is_none()
                            && state.materials.history_value(path, redo).is_some(),
                        form::action(label),
                    )
                    .clicked()
                {
                    apply_material_history(state, path, redo);
                }
            }
        });
        // A history command changes the asset immediately; use the current committed value.
        if let Some(updated) = state
            .materials
            .material(path)
            .and_then(|entry| entry.effective_asset())
        {
            material = updated.clone();
        }
        form::section(ui, "Surface");
        let shader_paths = sorted_paths(state.materials.shader_paths().map(str::to_owned));
        let mut shader = material.shader.clone();
        form::row(ui, "Shader", 115.0, |ui| {
            egui::ComboBox::from_id_salt(("material-shader", path))
                .width(ui.available_width().clamp(1.0, 182.0))
                .truncate()
                .selected_text(
                    shader
                        .as_ref()
                        .map_or("Lit (built-in)", |value| value.as_str()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut shader, None, "Lit (built-in)");
                    for shader_path in shader_paths {
                        if let Ok(shader_path) = VirtualPath::parse(&shader_path) {
                            ui.selectable_value(
                                &mut shader,
                                Some(shader_path.clone()),
                                shader_path.as_str(),
                            );
                        }
                    }
                })
                .response
                .on_hover_text(
                    shader
                        .as_ref()
                        .map_or("Lit (built-in)", |value| value.as_str()),
                );
        });
        if shader != material.shader {
            material.shader = shader;
            changed = true;
        }
        let before = material.alpha_mode;
        form::row(ui, "Alpha Mode", 100.0, |ui| {
            egui::ComboBox::from_id_salt(("material-alpha", path))
                .width(ui.available_width().clamp(1.0, 182.0))
                .truncate()
                .selected_text(alpha_label(&material.alpha_mode))
                .show_ui(ui, |ui| {
                    for mode in [
                        MaterialAlphaMode::Opaque,
                        MaterialAlphaMode::Mask,
                        MaterialAlphaMode::Blend,
                    ] {
                        ui.selectable_value(&mut material.alpha_mode, mode, alpha_label(&mode));
                    }
                });
        });
        changed |= before != material.alpha_mode;
        if material.alpha_mode == MaterialAlphaMode::Mask {
            changed |= form::row(ui, "Alpha Cutoff", 55.0, |ui| {
                ui.add(
                    egui::DragValue::new(&mut material.alpha_cutoff)
                        .range(0.0..=1.0)
                        .speed(0.01),
                )
                .changed()
            });
        }
        changed |= form::row(ui, "Double Sided", 30.0, |ui| {
            ui.checkbox(&mut material.double_sided, "").changed()
        });

        let selected_shader = material
            .shader
            .as_ref()
            .and_then(|path| state.materials.shader(path.as_str()));
        if let Some(shader) = selected_shader
            && let Some(error) = &shader.error
        {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let schema = shader_schema(selected_shader.and_then(|shader| shader.asset.as_ref()));
        form::section(ui, "Properties");
        for (index, layout) in schema.properties.iter().enumerate() {
            let property = &layout.property;
            ui.push_id((path, "property", index), |ui| {
                let key = property.name.as_str();
                let default = material_to_toml_value(property);
                let current = material
                    .properties
                    .get(key)
                    .cloned()
                    .or(default.clone())
                    .unwrap_or(toml::Value::Float(0.0));
                let mut value = current;
                let mut reset = false;
                let field_min = match property.kind {
                    ShaderPropertyKind::Texture => 146.0,
                    ShaderPropertyKind::Vec2 => 120.0,
                    ShaderPropertyKind::Vec3 | ShaderPropertyKind::Vec4 => 184.0,
                    _ if schema.builtin_lit && matches!(key, "wetness" | "ripple_strength") => {
                        150.0
                    }
                    _ => 74.0,
                };
                form::row(ui, &property.label, field_min, |ui| {
                    if form::reset(ui, "Reset to default").clicked() {
                        reset = true;
                    }
                    if property_widget(ui, property, &mut value, state, schema.builtin_lit) {
                        changed = true;
                        if property.kind == ShaderPropertyKind::Texture
                            && value.as_str().is_some_and(str::is_empty)
                        {
                            material.properties.remove(key);
                        } else {
                            material.properties.insert(key.to_owned(), value.clone());
                        }
                    }
                });
                if property.kind == ShaderPropertyKind::Texture {
                    let mut scale = material.texture_scales.get(key).copied().unwrap_or(1.0);
                    form::row(ui, "Texture Scale", 72.0, |ui| {
                        let reset_scale = form::reset(ui, "Reset texture scale to 1").clicked();
                        let response = ui
                            .add(
                                egui::DragValue::new(&mut scale)
                                    .range(engine_scene::TEXTURE_SCALE_RANGE)
                                    .speed(0.01)
                                    .update_while_editing(false),
                            )
                            .on_hover_text(
                                "Repeats per UV tile. 2: smaller repeats; 0.5: larger repeats.",
                            );
                        if reset_scale || response.changed() {
                            if reset_scale || scale == 1.0 {
                                material.texture_scales.remove(key);
                            } else {
                                material.texture_scales.insert(key.to_owned(), scale);
                            }
                            changed = true;
                        }
                    });
                }
                if reset {
                    match default {
                        Some(value) => {
                            material.properties.insert(key.to_owned(), value);
                        }
                        None => {
                            material.properties.remove(key);
                        }
                    }
                    changed = true;
                }
            });
        }
        let known = schema
            .properties
            .iter()
            .map(|property| property.property.name.as_str())
            .collect::<BTreeSet<_>>();
        let unused = material
            .properties
            .keys()
            .filter(|key| !known.contains(key.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if !unused.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Unused properties: {}", unused.len()));
                if ui.add(form::action("Remove unused")).clicked() {
                    for key in &unused {
                        material.properties.remove(key);
                    }
                    changed = true;
                }
            });
        }
        for warning in material.resolve(&schema).warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        if changed {
            state.materials.set_material_draft(path, material.clone());
        }
        let pointer_down =
            ui.input(|input| input.pointer.button_down(egui::PointerButton::Primary));
        if !pointer_down
            && state
                .materials
                .material(path)
                .is_some_and(|cached| cached.draft.is_some())
        {
            save_material(state, path, material);
        }
    } else {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Материал ещё не загружен в библиотеку.",
        );
    }
}

const TEXTURE_TILE: f32 = 64.0;
const TEXTURE_COLUMNS: usize = 4;

pub(super) fn texture_preview(state: &mut EditorState, path: &str) -> Option<egui::TextureId> {
    let project = state.project.as_ref();
    state
        .previews
        .get(path, || {
            project.and_then(|project| project.assets_dir.resolve(path).ok())
        })
        .or_else(|| file_icon(AssetKind::Texture).and_then(|name| state.icons.get(name)))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Плитка выбора текстуры: превью 64×64 и имя файла под ним.
/// Превью запрашивается только для видимой плитки, чтобы длинный список
/// не вытеснял LRU-кэш `PreviewCache` каждый кадр.
fn texture_tile(
    ui: &mut egui::Ui,
    texture: impl FnOnce() -> Option<egui::TextureId>,
    name: &str,
    selected: bool,
) -> egui::Response {
    let size = egui::vec2(TEXTURE_TILE + 8.0, TEXTURE_TILE + 24.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let visuals = ui.style().interact_selectable(&response, selected);
    if selected || response.hovered() {
        ui.painter().rect_filled(rect, 3.0, visuals.weak_bg_fill);
    }
    let image = egui::Rect::from_min_size(
        rect.min + egui::vec2(4.0, 4.0),
        egui::vec2(TEXTURE_TILE, TEXTURE_TILE),
    );
    let texture = ui.is_rect_visible(rect).then(texture).flatten();
    match texture {
        Some(texture) => ui.painter().image(
            texture,
            image,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        ),
        None => ui
            .painter()
            .rect_filled(image, 2.0, ui.visuals().extreme_bg_color),
    };
    let galley = egui::WidgetText::from(name).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        TEXTURE_TILE,
        egui::TextStyle::Small,
    );
    let text = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        image.bottom() + 3.0,
    );
    ui.painter().galley(text, galley, visuals.text_color());
    response
}

/// Поле текстуры: клик открывает сетку превью, текстуру можно перетащить из Project.
pub(super) fn texture_field(
    ui: &mut egui::Ui,
    salt: &str,
    current: &str,
    state: &mut EditorState,
) -> Option<String> {
    let thumbnail = (!current.is_empty())
        .then(|| texture_preview(state, current))
        .flatten();
    let name = if current.is_empty() {
        "None"
    } else {
        file_name(current)
    };
    let field = form::texture_button(ui, name, thumbnail).on_hover_text(name_or_path(current));
    let mut next = None;
    if let Some(valid) = field
        .dnd_hover_payload::<AssetDrag>()
        .map(|payload| AssetKind::of(&payload.0) == AssetKind::Texture)
    {
        let color = if valid {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().error_fg_color
        };
        ui.painter().rect_stroke(
            field.rect,
            3.0,
            egui::Stroke::new(1.5, color),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(payload) = field.dnd_release_payload::<AssetDrag>()
        && AssetKind::of(&payload.0) == AssetKind::Texture
    {
        next = Some(payload.0.clone());
    }
    egui::Popup::menu(&field)
        .id(ui.make_persistent_id(("material-texture", salt)))
        .show(|ui| {
            let mut textures = sorted_paths(state.assets_of_kind(AssetKind::Texture).into_iter());
            textures.dedup();
            let folder = &state.current_folder;
            let (nearby, others): (Vec<_>, Vec<_>) = textures
                .into_iter()
                .partition(|path| path.rsplit_once('/').map_or("", |(parent, _)| parent) == folder);
            egui::ScrollArea::vertical()
                .max_height(4.0 * (TEXTURE_TILE + 28.0))
                .show(ui, |ui| {
                    let sections = !nearby.is_empty();
                    if sections {
                        ui.strong("Current folder");
                    }
                    // None доступен один раз, даже когда в проекте нет ни одной текстуры.
                    let mut first = vec![String::new()];
                    first.extend(nearby);
                    if !sections {
                        first.extend(others);
                        texture_grid(ui, "all-textures", first, state, current, &mut next);
                    } else {
                        texture_grid(ui, "folder-textures", first, state, current, &mut next);
                        if !others.is_empty() {
                            ui.separator();
                            ui.strong("Other textures");
                            texture_grid(ui, "other-textures", others, state, current, &mut next);
                        }
                    }
                });
        });
    next
}

fn texture_grid(
    ui: &mut egui::Ui,
    id: &str,
    paths: Vec<String>,
    state: &mut EditorState,
    current: &str,
    next: &mut Option<String>,
) {
    egui::Grid::new(id).spacing([4.0, 4.0]).show(ui, |ui| {
        for (index, path) in paths.into_iter().enumerate() {
            let name = if path.is_empty() {
                "None"
            } else {
                file_name(&path)
            };
            let texture = || {
                (!path.is_empty())
                    .then(|| texture_preview(state, &path))
                    .flatten()
            };
            if texture_tile(ui, texture, name, path == current)
                .on_hover_text(name_or_path(&path))
                .clicked()
            {
                *next = Some(path);
            }
            if (index + 1) % TEXTURE_COLUMNS == 0 {
                ui.end_row();
            }
        }
    });
}

fn name_or_path(path: &str) -> &str {
    if path.is_empty() { "None" } else { path }
}

fn property_widget(
    ui: &mut egui::Ui,
    property: &ShaderProperty,
    value: &mut toml::Value,
    state: &mut EditorState,
    builtin_lit: bool,
) -> bool {
    match property.kind {
        ShaderPropertyKind::Float
            if builtin_lit && matches!(property.name.as_str(), "wetness" | "ripple_strength") =>
        {
            let mut strength = numeric_values(value, 1)
                .and_then(|values| values.first().copied())
                .filter(|number| number.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            ui.spacing_mut().slider_width =
                (ui.available_width() - ui.spacing().interact_size.x - ui.spacing().item_spacing.x)
                    .clamp(16.0, ui.spacing().slider_width);
            let changed = ui
                .add(egui::Slider::new(&mut strength, 0.0..=1.0))
                .changed();
            if changed {
                *value = toml::Value::Float(f64::from(strength));
            }
            changed
        }
        ShaderPropertyKind::Texture => {
            let current = value.as_str().unwrap_or_default().to_owned();
            let next =
                texture_field(ui, &property.name, &current, state).unwrap_or(current.clone());
            if next == current {
                false
            } else if next.is_empty() {
                *value = toml::Value::String(String::new());
                true
            } else {
                *value = toml::Value::String(next);
                true
            }
        }
        kind => {
            let count = kind.components().unwrap_or(1);
            let mut values =
                numeric_values(value, count).unwrap_or_else(|| match &property.default {
                    ShaderPropertyDefault::Numeric(default) => default.clone(),
                    ShaderPropertyDefault::Texture(_) => vec![0.0; count],
                });
            values.resize(count, 0.0);
            values.truncate(count);
            let old = values.clone();
            if kind == ShaderPropertyKind::Color && count == 3 {
                let mut color = [values[0], values[1], values[2]];
                egui::color_picker::color_edit_button_rgb(ui, &mut color);
                values.copy_from_slice(&color);
            } else if count > 1 {
                form::vector(ui, &mut values);
            } else {
                let mut drag = egui::DragValue::new(&mut values[0]).speed(0.01);
                if let Some(min) = property.min {
                    drag = drag.range(min..=property.max.unwrap_or(f32::MAX));
                } else if let Some(max) = property.max {
                    drag = drag.range(f32::MIN..=max);
                }
                ui.add(drag);
            }
            if values == old {
                false
            } else {
                *value = if count == 1 {
                    toml::Value::Float(f64::from(values[0]))
                } else {
                    toml::Value::Array(
                        values
                            .into_iter()
                            .map(|value| toml::Value::Float(f64::from(value)))
                            .collect(),
                    )
                };
                true
            }
        }
    }
}

fn numeric_values(value: &toml::Value, count: usize) -> Option<Vec<f32>> {
    if count == 1 {
        return value
            .as_float()
            .or_else(|| value.as_integer().map(|number| number as f64))
            .map(|number| vec![number as f32]);
    }
    value
        .as_array()?
        .iter()
        .map(|value| {
            value
                .as_float()
                .or_else(|| value.as_integer().map(|number| number as f64))
                .map(|number| number as f32)
        })
        .collect()
}

fn show_shader(ui: &mut egui::Ui, state: &mut EditorState, path: &str) {
    ui.heading("Surface Shader");
    ui.label(path);
    let Some(shader) = state.materials.shader(path).cloned() else {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Шейдер ещё не загружен в библиотеку.",
        );
        return;
    };
    if let Some(error) = shader.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.horizontal(|ui| {
        if ui.button("Open in Editor").clicked() {
            open_external(state, path);
        }
        if ui.button("Preview").clicked() {
            request_preview(state, path);
        }
    });
    let Some(asset) = shader.asset else {
        return;
    };
    ui.label(format!("Lighting: {:?}", asset.lighting));
    match shader.compile {
        None => {}
        Some(Ok(())) => {
            ui.colored_label(egui::Color32::GREEN, "Compile status: OK");
        }
        Some(Err(error)) => {
            let location = error.line.map_or_else(String::new, |line| {
                format!(
                    " (file line {})",
                    asset.code_first_line + line.saturating_sub(1)
                )
            });
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Compile status: {error}{location}"),
            );
        }
    }
    ui.separator();
    egui::Grid::new(("shader-properties", path))
        .striped(true)
        .show(ui, |ui| {
            ui.strong("Name");
            ui.strong("Type");
            ui.strong("Default");
            ui.strong("Range");
            ui.end_row();
            for property in asset.properties {
                ui.label(property.label);
                ui.label(format!("{:?}", property.kind));
                ui.label(format_default(&property.default));
                ui.label(match (property.min, property.max) {
                    (Some(min), Some(max)) => format!("{min} … {max}"),
                    (Some(min), None) => format!("≥ {min}"),
                    (None, Some(max)) => format!("≤ {max}"),
                    (None, None) => String::new(),
                });
                ui.end_row();
            }
        });
}

fn format_default(default: &ShaderPropertyDefault) -> String {
    match default {
        ShaderPropertyDefault::Numeric(values) => format!("{values:?}"),
        ShaderPropertyDefault::Texture(path) => path
            .as_ref()
            .map_or_else(|| "None".to_owned(), |path| path.as_str().to_owned()),
    }
}

fn alpha_label(mode: &MaterialAlphaMode) -> &'static str {
    match mode {
        MaterialAlphaMode::Opaque => "Opaque",
        MaterialAlphaMode::Mask => "Mask",
        MaterialAlphaMode::Blend => "Blend",
    }
}

pub(super) fn save_material(state: &mut EditorState, path: &str, material: MaterialAsset) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let Some(path_value) = VirtualPath::parse(path).ok() else {
        state
            .log
            .error(format!("{path}: некорректный путь материала"));
        return;
    };
    match project.save_material(&path_value, &material) {
        Ok(()) => {
            state.materials.mark_material_saved(path, material);
            state.project_previews.saved(path);
        }
        Err(error) => state.log.error(error),
    }
}

pub(super) fn apply_material_history(state: &mut EditorState, path: &str, redo: bool) {
    let Some(project) = &state.project else {
        return;
    };
    let Some(material) = state.materials.history_value(path, redo).cloned() else {
        return;
    };
    let Ok(virtual_path) = VirtualPath::parse(path) else {
        return;
    };
    match project.save_material(&virtual_path, &material) {
        Ok(()) => {
            state.materials.accept_history(path, material, redo);
            state.project_previews.saved(path);
        }
        Err(error) => state.log.error(error),
    }
}

fn open_external(state: &mut EditorState, path: &str) {
    if let Some(project) = state.project.as_ref()
        && let Err(error) = state.external_editor.open(project, path)
    {
        state.log.error(error);
    }
}

fn request_preview(state: &mut EditorState, path: &str) {
    state.material_preview_asset = Some(path.to_owned());
    state.preview_requested = true;
}

#[cfg(test)]
mod tests {
    use super::{AcousticMaterialDraft, acoustic_material_source, load_acoustic_material};
    use engine_scene::{AcousticMaterialAsset, AcousticMaterialPreset};

    #[test]
    fn narrow_inspector_resets_values_without_scrollbar_overlap() {
        use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, pos2, vec2};

        let ctx = crate::ui::editor_context();
        let mut value = 2.0;
        let mut time = 0.0;
        let mut frame = |events| {
            let mut shown = None;
            let mut controls = None;
            time += 0.1;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(214.0, 104.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            let area =
                                egui::ScrollArea::vertical()
                                    .auto_shrink(false)
                                    .show(ui, |ui| {
                                        controls = Some(super::form::row(
                                            ui,
                                            "Texture Scale",
                                            72.0,
                                            |ui| {
                                                let reset = super::form::reset(
                                                    ui,
                                                    "Reset texture scale to 1",
                                                );
                                                let number =
                                                    ui.add(egui::DragValue::new(&mut value));
                                                if reset.clicked() {
                                                    value = 1.0;
                                                }
                                                (reset.rect, number.rect)
                                            },
                                        ));
                                        ui.add_space(400.0); // overflow in this narrow Inspector
                                    });
                            shown = Some((area.inner_rect, area.state.offset.y));
                        });
                },
            );
            out.textures_delta.clear();
            let (inner, offset) = shown.unwrap();
            let (reset, number) = controls.unwrap();
            (inner, reset, number, value, offset)
        };
        // VisibleWhenNeeded computes content height on the preceding frame. Let its first layout settle.
        frame(vec![]);
        frame(vec![]);
        let before = frame(vec![]);
        let inner = before.0;
        assert!(inner.right() < 214.0, "expected a reserved track");
        assert!(inner.contains_rect(before.1));
        assert!(inner.contains_rect(before.2));
        let track = pos2(
            inner.right() + (214.0 - inner.right()) * 0.8,
            inner.top() + 8.0,
        );
        let hover = frame(vec![Event::PointerMoved(track)]);
        assert_eq!((hover.0, hover.1, hover.2), (before.0, before.1, before.2));

        let event = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let at = before.1.center();
        frame(vec![Event::PointerMoved(at)]);
        frame(vec![event(at, true)]);
        assert_eq!(frame(vec![event(at, false)]).3, 1.0);

        frame(vec![Event::PointerMoved(track)]);
        frame(vec![event(track, true)]);
        frame(vec![Event::PointerMoved(track + vec2(0.0, 14.0))]);
        let drag = frame(vec![event(track + vec2(0.0, 14.0), false)]);
        assert!(drag.4 > 0.0, "reserved track should still drag");
        let wheel = frame(vec![
            Event::PointerMoved(inner.center()),
            Event::MouseWheel {
                phase: egui::TouchPhase::Move,
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, -30.0),
                modifiers: Modifiers::NONE,
            },
        ]);
        assert!(
            wheel.4 > drag.4,
            "scrolling inside the pane must still work"
        );
    }

    #[test]
    fn acoustic_material_inspector_preserves_preset_and_explicit_forms() {
        let preset =
            load_acoustic_material("materials/wall.rveacoustic", "preset = \"brick\"\n").unwrap();
        assert_eq!(
            preset,
            AcousticMaterialDraft::Preset(AcousticMaterialPreset::Brick)
        );
        assert_eq!(
            load_acoustic_material(
                "materials/wall.rveacoustic",
                &acoustic_material_source(&preset).unwrap()
            )
            .unwrap(),
            preset
        );

        let explicit = AcousticMaterialAsset {
            absorption: [0.2, 0.3, 0.4],
            scattering: 0.15,
            transmission: [0.01, 0.02, 0.03],
        };
        let draft = AcousticMaterialDraft::Explicit(explicit);
        let source = acoustic_material_source(&draft).unwrap();
        assert_eq!(
            load_acoustic_material("materials/wall.rveacoustic", &source).unwrap(),
            draft
        );
        assert!(
            load_acoustic_material(
                "materials/wall.rveacoustic",
                "preset = \"brick\"\nunknown = true\n"
            )
            .is_err()
        );
    }
}
