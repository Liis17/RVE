//! Project Settings: general, tags and layers, physics and splash screens.

use crate::assets_fs::AssetKind;
use crate::project_general::ProjectGeneralDraft;
use crate::project_tags::TagsLayersDraft;
use crate::state::{EditorState, ProjectSettingsSubtab};

enum TagsCommand {
    AddTag,
    RemoveTag(usize),
    AddLayer,
    ClearLayer(usize),
    Save,
    Revert,
}

enum GeneralCommand {
    Save,
    Revert,
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    if state.project.is_none() {
        ui.label("Откройте проект");
        return;
    }

    ui.horizontal(|ui| {
        for (tab, label) in [
            (ProjectSettingsSubtab::General, "General"),
            (ProjectSettingsSubtab::TagsLayers, "Tags & Layers"),
            (ProjectSettingsSubtab::Physics, "Physics"),
            (ProjectSettingsSubtab::Steam, "Steam"),
            (ProjectSettingsSubtab::Splash, "Splash"),
        ] {
            if ui
                .selectable_label(state.project_settings_subtab == tab, label)
                .clicked()
            {
                state.project_settings_subtab = tab;
            }
        }
    });
    ui.separator();

    match state.project_settings_subtab {
        ProjectSettingsSubtab::General => show_general(ui, state),
        ProjectSettingsSubtab::TagsLayers => show_tags_layers(ui, state),
        ProjectSettingsSubtab::Physics => show_physics(ui, state),
        ProjectSettingsSubtab::Steam => show_steam(ui, state),
        ProjectSettingsSubtab::Splash => super::project_splash::show(ui, state),
    }
}

fn show_steam(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(project) = state.project.as_mut() else {
        return;
    };
    let saved = project
        .settings
        .steam
        .map(|s| s.app_id.to_string())
        .unwrap_or_default();
    let draft = state.steam_draft.get_or_insert_with(|| saved.clone());
    ui.heading("Steam Input");
    ui.label(
        "Enter the Steam App ID or leave blank to disable Steamworks. Restart Play after saving.",
    );
    ui.horizontal(|ui| {
        ui.label("App ID");
        ui.text_edit_singleline(draft);
    });
    let steam = if draft.trim().is_empty() {
        None
    } else if let Ok(app_id) = draft.trim().parse::<std::num::NonZeroU32>() {
        Some(engine_project::SteamSettings {
            app_id: app_id.get(),
        })
    } else {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "Enter a positive 32-bit App ID.",
        );
        if ui.button("Revert").clicked() {
            *draft = saved;
        }
        return;
    };
    ui.horizontal(|ui| {
        if ui
            .add_enabled(saved != *draft, egui::Button::new("Save"))
            .clicked()
        {
            let path = project.root.join("project.rveproject");
            let mut next = project.settings.clone();
            next.steam = steam;
            if engine_project::ProjectSettings::load(&path).as_ref() != Ok(&project.settings) {
                state
                    .log
                    .error("Project file changed on disk. Reopen the project.".to_owned());
            } else {
                match next.to_toml().and_then(|text| {
                    crate::project_tags::write_atomically(&path, &text).map_err(|e| e.to_string())
                }) {
                    Ok(()) => {
                        project.settings = next;
                        *draft = steam.map(|s| s.app_id.to_string()).unwrap_or_default();
                    }
                    Err(e) => state.log.error(e),
                }
            }
        }
        if ui.button("Revert").clicked() {
            *draft = saved;
        }
    });
}

fn show_general(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let root = project.root.clone();
    let mut draft = match state.project_general.take() {
        Some(draft) if draft.root() == root => draft,
        _ => match ProjectGeneralDraft::open(&root, &project.settings) {
            Ok(draft) => draft,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
        },
    };
    let dirty = draft.is_dirty();
    let icons = state
        .assets_of_kind(AssetKind::Texture)
        .into_iter()
        .filter(|path| path.to_ascii_lowercase().ends_with(".png"))
        .collect::<Vec<_>>();
    let mut command = None;

    ui.horizontal(|ui| {
        if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
            command = Some(GeneralCommand::Save);
        }
        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
            command = Some(GeneralCommand::Revert);
        }
    });
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.separator();

    ui.horizontal(|ui| {
        ui.label("Game name");
        ui.text_edit_singleline(draft.name_mut());
    });
    ui.label("The game window title is updated to this name when you save.");
    ui.horizontal(|ui| {
        ui.label("Developer");
        ui.text_edit_singleline(draft.developer_mut());
    });
    ui.label("Optional. Used as the first part of the user data folder.");
    ui.horizontal(|ui| {
        ui.label("App icon");
        let selected = draft.icon().unwrap_or("No icon").to_owned();
        egui::ComboBox::from_id_salt("project_app_icon")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(draft.icon_mut(), None, "No icon");
                for path in &icons {
                    ui.selectable_value(draft.icon_mut(), Some(path.clone()), format!("/{path}"));
                }
            });
    });
    ui.horizontal(|ui| {
        ui.label("Start scene");
        let selected = draft.start_scene_mut();
        egui::ComboBox::from_id_salt("project_start_scene")
            .selected_text(selected.as_str())
            .show_ui(ui, |ui| {
                if let Some(project) = state.project.as_ref() {
                    for scene in project.settings.scenes.iter().filter(|scene| scene.enabled) {
                        ui.selectable_value(selected, scene.path.clone(), scene.path.as_str());
                    }
                }
            });
    });

    ui.horizontal(|ui| {
        use engine_project::BootstrapFogQuality as Quality;
        ui.label("Fog quality");
        let mut selected = draft.fog_quality();
        egui::ComboBox::from_id_salt("project_fog_quality")
            .selected_text(format!("{selected:?}"))
            .show_ui(ui, |ui| {
                for quality in [Quality::Off, Quality::Low, Quality::Medium, Quality::High] {
                    ui.selectable_value(&mut selected, quality, format!("{quality:?}"));
                }
            });
        if selected != draft.fog_quality() {
            draft.set_fog_quality(selected);
        }
    });
    ui.label(
        "Used by volumetric fog with quality Global. Off hides all fog. Scripts can change it at run time.",
    );

    match command {
        Some(GeneralCommand::Save) => {
            if let Some(project) = state.project.as_mut() {
                match draft.save(&project.settings) {
                    Ok(settings) => {
                        project.settings = settings;
                        project.fog_quality =
                            crate::project::scene_fog_quality(draft.fog_quality());
                    }
                    Err(error) => state.log.error(error),
                }
            }
        }
        Some(GeneralCommand::Revert) => draft.revert(),
        None => {}
    }
    state.project_general = Some(draft);
}

fn show_tags_layers(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let root = project.root.clone();
    let mut draft = match state.tags_layers.take() {
        Some(draft) if draft.root() == root => draft,
        _ => TagsLayersDraft::open(&root, &project.settings),
    };
    let dirty = draft.is_dirty();
    let can_add_layer = draft.can_add_layer();
    let mut commands = Vec::new();

    save_revert_buttons(ui, dirty, &mut commands);
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.separator();

    ui.strong("Tags");
    ui.label("Назначаются объектам в Inspector; пустой тег — Untagged.");
    for (index, name) in draft.tags_mut().iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.text_edit_singleline(name);
            if ui
                .small_button("Удалить")
                .on_hover_text("Удалить тег")
                .clicked()
            {
                commands.push(TagsCommand::RemoveTag(index));
            }
        });
    }
    if ui.button("Add Tag").clicked() {
        commands.push(TagsCommand::AddTag);
    }
    ui.separator();

    ui.strong("Layers");
    ui.label("Default и UI — встроенные слои. Кнопка «Очистить» снимает имя, сохраняя индекс.");
    for (index, name) in draft.layers_mut().iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{index}"));
            if index < 2 {
                ui.add_enabled(false, egui::TextEdit::singleline(name));
            } else {
                ui.text_edit_singleline(name);
                if ui
                    .small_button("Очистить")
                    .on_hover_text("Очистить имя слоя")
                    .clicked()
                {
                    commands.push(TagsCommand::ClearLayer(index));
                }
            }
        });
    }
    if ui
        .add_enabled(can_add_layer, egui::Button::new("Add Layer"))
        .clicked()
    {
        commands.push(TagsCommand::AddLayer);
    }

    apply_tags_commands(commands, state, &mut draft);
    state.tags_layers = Some(draft);
}

fn show_physics(ui: &mut egui::Ui, state: &mut EditorState) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let root = project.root.clone();
    let mut draft = match state.tags_layers.take() {
        Some(draft) if draft.root() == root => draft,
        _ => TagsLayersDraft::open(&root, &project.settings),
    };
    let mut commands = Vec::new();
    save_revert_buttons(ui, draft.is_dirty(), &mut commands);
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.separator();

    ui.strong("Collision Matrix");
    ui.label("Каждая пара слоёв показана один раз; столкновение включено, если обе маски разрешают пару.");
    let named = draft
        .layers()
        .iter()
        .enumerate()
        .filter(|(_, name)| !name.is_empty())
        .map(|(index, name)| (index, name.clone()))
        .collect::<Vec<_>>();
    if named.is_empty() {
        ui.label("Назначьте имена слоям, чтобы редактировать матрицу.");
    } else {
        let header_height = named
            .iter()
            .map(|(_, name)| {
                ui.painter()
                    .layout_no_wrap(
                        name.clone(),
                        egui::TextStyle::Button.resolve(ui.style()),
                        ui.visuals().text_color(),
                    )
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max)
            + 16.0;
        egui::ScrollArea::both().max_height(360.0).show(ui, |ui| {
            egui::Grid::new("collision_matrix").show(ui, |ui| {
                ui.label("");
                for (_, name) in &named {
                    vertical_layer_header(ui, name, header_height);
                }
                ui.end_row();
                for (row_position, (row, name)) in named.iter().enumerate() {
                    ui.label(name);
                    for (column_position, (column, _)) in named.iter().enumerate() {
                        if column_position < row_position {
                            ui.label("");
                            continue;
                        }
                        let mut enabled = draft.pair_enabled(*row, *column);
                        if ui.checkbox(&mut enabled, "").changed() {
                            draft.set_pair(*row, *column, enabled);
                        }
                    }
                    ui.end_row();
                }
            });
        });
    }

    apply_tags_commands(commands, state, &mut draft);
    state.tags_layers = Some(draft);
}

fn vertical_layer_header(ui: &mut egui::Ui, label: &str, height: f32) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, height), egui::Sense::hover());
    let pos = rect.center() - galley.size() * 0.5;
    let shape = egui::epaint::TextShape::new(pos, galley, color)
        .with_angle_and_anchor(std::f32::consts::FRAC_PI_2, egui::Align2::CENTER_CENTER);
    ui.painter().add(shape);
}

fn save_revert_buttons(ui: &mut egui::Ui, dirty: bool, commands: &mut Vec<TagsCommand>) {
    ui.horizontal(|ui| {
        if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
            commands.push(TagsCommand::Save);
        }
        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
            commands.push(TagsCommand::Revert);
        }
    });
}

fn apply_tags_commands(
    commands: Vec<TagsCommand>,
    state: &mut EditorState,
    draft: &mut TagsLayersDraft,
) {
    for command in commands {
        match command {
            TagsCommand::AddTag => {
                let next = format!("tag_{}", draft.tags_mut().len() + 1);
                draft.tags_mut().push(next);
            }
            TagsCommand::RemoveTag(index) => {
                if let Some(name) = draft.remove_tag(index) {
                    state.log.warn(format!(
                        "тег «{name}» удалён из [tags]: объекты сцены с ним сохранят тег, но он не записан в списке"
                    ));
                }
            }
            TagsCommand::AddLayer => {
                let next = format!("layer_{}", draft.layers_mut().len());
                draft.layers_mut().push(next);
            }
            TagsCommand::ClearLayer(index) => draft.clear_layer(index),
            TagsCommand::Revert => draft.revert(),
            TagsCommand::Save => {
                if let Some(project) = state.project.as_mut() {
                    match draft.save(&project.settings) {
                        Ok(settings) => project.settings = settings,
                        Err(error) => state.log.error(error),
                    }
                }
            }
        }
    }
}
