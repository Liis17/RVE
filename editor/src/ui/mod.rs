//! Панели и диалоги редактора.

pub(crate) mod appearance;
pub mod asset_inspector;
pub mod asset_viewer;
pub mod console;
pub(crate) mod context_menu;
pub(crate) mod debug_view;
pub mod game_view;
pub mod hierarchy;
pub mod inspector;
mod material_form;
pub mod material_preview;
pub mod pad_presets;
mod player_build;
pub mod preferences;
pub mod profiler;
pub mod project_panel;
pub mod project_prefabs;
mod project_splash;
pub mod project_tags;
pub mod scene_assets;
pub mod scene_view;
pub(crate) mod terrain_generator;
mod terrain_geo_import;
pub mod toolbar;
pub mod tree_editor;
pub(crate) mod workspace_chrome;

#[cfg(test)]
mod tests;

use crate::autosave::age_text;
#[cfg(test)]
use crate::layout::EditorTabs;
use crate::layout::Tab;
use crate::state::{Action, AssetDrag, EditorState};
use egui_dock::DockState;

/// Editor scrollbars reserve room instead of intercepting clicks on the content's right edge.
pub(crate) fn editor_context() -> egui::Context {
    let ctx = egui::Context::default();
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("WINDIR") {
        let dir = std::path::PathBuf::from(dir).join("Fonts");
        if let Ok(bytes) = std::fs::read(dir.join("SegoeIcons.ttf"))
            .or_else(|_| std::fs::read(dir.join("segmdl2.ttf")))
        {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("fluent".into(), egui::FontData::from_owned(bytes).into());
            fonts.families.insert(
                egui::FontFamily::Name("Menu icons".into()),
                vec!["fluent".into()],
            );
            ctx.set_fonts(fonts);
        }
    }
    ctx.all_styles_mut(|style| style.spacing.scroll = egui::style::ScrollStyle::solid());
    ctx
}

/// Исходный цвет выделения Project/Hierarchy и независимой рамки активной панели.
const ITEM_SELECTION: egui::Color32 = egui::Color32::from_rgb(0x70, 0x4b, 0x34);

fn paint_marquee(ui: &egui::Ui, rect: egui::Rect) {
    let fill = appearance::item_fill(ui.ctx());
    ui.painter()
        .rect_filled(rect, 0.0, fill.gamma_multiply(0.3));
    ui.painter().rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0, fill),
        egui::StrokeKind::Inside,
    );
}

fn select_name(output: &mut egui::text_edit::TextEditOutput) {
    let response = &output.response;
    response.request_focus();
    output
        .state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::select_all(&output.galley)));
    output.state.clone().store(&response.ctx, response.id);
}

fn new_name_field(ui: &mut egui::Ui, name: &mut String) {
    let id = ui.make_persistent_id("new_name");
    let opening = ui.ctx().read_response(id).is_none();
    let mut output = egui::TextEdit::singleline(name).id(id).show(ui);
    if opening {
        select_name(&mut output);
    }
}

/// Строит весь интерфейс кадра.
#[cfg(test)]
pub fn show(ui: &mut egui::Ui, state: &mut EditorState, dock: &mut DockState<Tab>) {
    show_with_mcp(
        ui,
        state,
        dock,
        &mut preferences::Preferences::default(),
        &crate::settings::McpSettings::default(),
        &crate::mcp::McpStatus::Off,
    );
}

// Do this before any dock widget processes events. Egui has already stored held keys, so
// removing keyboard events here leaves WASD available to the camera but not to text/shortcuts.
pub(super) fn scene_camera_input(
    ctx: &egui::Context,
    state: &mut EditorState,
    dock: &mut DockState<Tab>,
) {
    let blocked = state.editor_modal_open()
        || state.console_open
        || ctx.any_popup_open()
        || ctx.memory(|memory| memory.top_modal_layer().is_some())
        || state.unsaved_prompt.is_some()
        || state.project_dialog.is_some()
        || state.recovery_prompt.is_some()
        || state.apply_prompt.is_some();
    if blocked || !state.scene_view.visible {
        state.scene_camera_flying = false;
        return;
    }
    let starts = ctx.input(|input| input.events.iter().any(|event| {
        matches!(event, egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. }
            if state.scene_view.rect.is_some_and(|rect| rect.contains(*pos)))
    }));
    if starts {
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        if let Some(path) = dock
            .find_tab(&Tab::AssetViewer)
            .or_else(|| dock.find_tab(&Tab::Scene))
        {
            dock.set_focused_node_and_surface(path.node_path());
        }
    }
    let routed = starts || state.scene_camera_flying;
    state.scene_camera_flying =
        routed && ctx.input(|input| input.focused && input.pointer.secondary_down());
    if routed {
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Text(_)
                        | egui::Event::Key { .. }
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                        | egui::Event::Ime(_)
                )
            })
        });
        state.view_commands.clear();
    }
}

fn focus_border_stroke(appearance: crate::settings::AppearanceSettings) -> egui::Stroke {
    egui::Stroke::new(
        appearance.focus_border,
        appearance
            .focus_border_color
            .map(appearance::rgb)
            .unwrap_or(ITEM_SELECTION),
    )
}

pub fn show_with_mcp(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    dock: &mut DockState<Tab>,
    preferences: &mut preferences::Preferences,
    mcp_settings: &crate::settings::McpSettings,
    mcp_status: &crate::mcp::McpStatus,
) {
    if state.editor_modal_open() {
        // Many editor widgets handle raw keyboard events in addition to widget responses.
        // Leave this frame's input to the modal only (including its editable output path).
        let ctx = ui.ctx().clone();
        let events = ctx.input_mut(|input| std::mem::take(&mut input.events));
        ui.scope_builder(egui::UiBuilder::new().disabled(), |ui| {
            show_workspace(ui, state, dock, preferences, mcp_settings, mcp_status);
        });
        ctx.input_mut(|input| input.events = events);
        player_build::show(&ctx, state);
        terrain_generator::modal(&ctx, state);
        if let Some(control) = &state.terrain_saving {
            egui::Modal::new(egui::Id::new("terrain-save")).show(&ctx, |ui| {
                ui.set_width(360.);
                ui.heading("Save Terrain");
                ui.add(egui::ProgressBar::new(control.progress()).show_percentage());
                if control.committing() {
                    ui.label("Committing terrain files…");
                } else if ui.button("Cancel").clicked()
                    || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    control.cancel();
                }
            });
        }
        if state.preview_modal_open() {
            let previews = &mut state.project_previews;
            egui::Modal::new(egui::Id::new("project_previews")).show(&ctx, |ui| {
                ui.set_width(360.0_f32.min((ctx.content_rect().width() - 48.0).max(120.0)));
                ui.heading("Project previews");
                let progress = &previews.progress;
                let stage = if progress.rendering {
                    "Rendering"
                } else {
                    "Checking assets"
                };
                ui.label(format!(
                    "{stage}  ·  {} / {}",
                    progress.done, progress.total
                ));
                ui.add(egui::ProgressBar::new(
                    progress.done as f32 / progress.total.max(1) as f32,
                ));
                ui.add(egui::Label::new(&progress.file).truncate())
                    .on_hover_text(&progress.file);
                ui.add_space(6.0);
                if ui
                    .add(workspace_chrome::action("Continue in background"))
                    .clicked()
                {
                    previews.background();
                }
            });
        }
    } else {
        show_workspace(ui, state, dock, preferences, mcp_settings, mcp_status);
    }
}

fn show_workspace(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    dock: &mut DockState<Tab>,
    preferences: &mut preferences::Preferences,
    mcp_settings: &crate::settings::McpSettings,
    mcp_status: &crate::mcp::McpStatus,
) {
    // Видимость и наведение панелей известны только с прошлого кадра: сброс ниже их стирает.
    // В Play numpad-команды Scene действуют, лишь если Scene показана и курсор не над Game.
    if state.is_playing() && (!state.scene_view.visible || state.game_view.hovered) {
        state.view_commands.clear();
    }
    scene_camera_input(ui.ctx(), state, dock);
    scene_view::cancel_lost_asset_drag(ui.ctx(), state);
    state.scene_view.visible = false;
    state.scene_view.hovered = false;
    state.scene_view.rect = None;
    state.scene_material_drag = None;
    state.placement_preview = None;
    state.game_view.visible = false;
    state.game_view.rect = None;
    if state.ui_editor_rect.is_none() {
        state.ui_editor_active = false;
    }
    if ui.input(|i| i.pointer.any_pressed()) {
        state.ui_editor_active = state
            .ui_editor_rect
            .is_some_and(|r| ui.input(|i| i.pointer.interact_pos().is_some_and(|p| r.contains(p))));
    }
    state.material_preview.visible = false;
    if std::mem::take(&mut state.preview_requested) {
        if let Some(path) = dock.find_tab(&Tab::MaterialPreview) {
            let _ = dock.set_active_tab(path);
        } else {
            dock.push_to_first_leaf(Tab::MaterialPreview);
        }
    }
    state.tree_editor_active = (state.viewing_tree() && !state.ui_authoring)
        || dock
            .find_active_focused()
            .is_some_and(|(_, tab)| *tab == Tab::TreeEditor);
    state.tree_preview.view.visible = false;
    if !state.scene_camera_flying {
        toolbar::handle_shortcuts(ui.ctx(), state);
    }
    // Горячие клавиши выше ещё читают наведение прошлого кадра.
    state.game_view.hovered = false;
    state.ui_editor_rect = None;
    if std::mem::take(&mut state.pad_preset_requested) {
        if let Some(path) = dock.find_tab(&Tab::PadPresets) {
            let _ = dock.set_active_tab(path);
        } else {
            dock.push_to_first_leaf(Tab::PadPresets);
        }
    }
    if std::mem::take(&mut state.tree_editor_requested) {
        crate::layout::open_tree_editor(dock, ui.ctx().content_rect());
    }
    if std::mem::take(&mut state.ui_editor_requested) {
        if !crate::layout::is_open(dock, Tab::UiEditor) {
            if let Some(scene) = dock
                .find_tab(&Tab::Scene)
                .or_else(|| dock.find_tab(&Tab::Game))
            {
                dock.set_focused_node_and_surface(scene.node_path());
            }
            dock.push_to_focused_leaf(Tab::UiEditor);
        }
        if let Some(path) = dock.find_tab(&Tab::UiEditor) {
            let _ = dock.set_active_tab(path);
        }
    }
    let visible = |tab| {
        dock.find_tab(&tab).is_some_and(|path| {
            dock.leaf(path.node_path())
                .is_ok_and(|leaf| leaf.active == path.tab && !leaf.collapsed)
        })
    };
    state.ui_authoring = visible(Tab::UiEditor)
        && state.ui_document.is_some()
        && (!visible(Tab::AssetViewer) || state.ui_editor_active);
    toolbar::show_with_mcp(ui, state, dock, preferences, mcp_settings);
    show_status_bar(ui, state);

    state.backdrop_dock_gaps = preferences.shows_dock_gaps()
        && state.project.is_some()
        && dock.main_surface().iter().any(egui_dock::Node::is_parent)
        && !state.editor_modal_open();
    if state.project.is_none() {
        egui::CentralPanel::default().show(ui, |ui| show_welcome(ui, state));
    } else {
        crate::layout::show_dock(ui, state, dock);
    }

    if !state.scene_view.visible {
        scene_view::terrain_tools::hide(state);
        scene_view::spline_tools::hide(state);
    }
    if state.editor_modal_open() {
        return; // Other dialogs must not steal input or replace the build modal.
    }
    terrain_generator::show(ui.ctx(), state);
    terrain_geo_import::show(ui.ctx(), state);
    show_unsaved_prompt(ui.ctx(), state);
    show_apply_prompt(ui.ctx(), state);
    show_recovery_prompt(ui.ctx(), state);
    show_project_repair(ui.ctx(), state);
    show_external_scene_prompt(ui.ctx(), state);
    project_panel::show_dialog(ui.ctx(), state);
    crate::ui_editor::pending_dialog(ui.ctx(), state);
    tree_editor::pending_dialog(ui.ctx(), state);
    show_new_project_dialog(ui.ctx(), state);
    let context = preferences::PreferencesContext {
        project_root: state.project.as_ref().map(|project| project.root.clone()),
        cache_locked: state.is_playing() || state.scripts_job.is_some() || state.build.is_some(),
    };
    preferences::show(ui.ctx(), preferences, mcp_status, &context);
    preferences.start_cache_clear(&mut state.project_previews);
    if state.project.is_some()
        && let Some((rect, _)) = dock.find_active_focused()
        && rect.is_positive()
    {
        ui.painter().rect_stroke(
            rect,
            0.0,
            focus_border_stroke(preferences.appearance()),
            egui::StrokeKind::Inside,
        );
    }
    if scene_view::asset_drag_blocked(ui.ctx(), state) {
        scene_view::cancel_lost_asset_drag(ui.ctx(), state);
        state.scene_material_drag = None;
        state.placement_preview = None;
    }
    project_panel::show_external_drag_preview(ui.ctx(), state);
    state.smart_zoom = false;
    state.text_focused_last_frame = ui.ctx().egui_wants_keyboard_input();
}

fn show_new_project_dialog(ctx: &egui::Context, state: &mut EditorState) {
    let Some(mut dialog) = state.new_project_dialog.take() else {
        return;
    };
    let mut close = false;
    egui::Modal::new(egui::Id::new("new_project")).show(ctx, |ui| {
        ui.set_min_width(420.0);
        ui.heading("New Project");
        ui.label("Project name");
        new_name_field(ui, &mut dialog.name);
        ui.add_space(6.0);
        ui.label("Parent folder");
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 104.0, 24.0],
                egui::TextEdit::singleline(&mut dialog.parent),
            );
            if ui.button("Browse…").clicked()
                && let Some(parent) = rfd::FileDialog::new().pick_folder()
            {
                dialog.parent = parent.display().to_string();
            }
        });
        ui.label(
            std::path::Path::new(&dialog.parent)
                .join(dialog.name.trim())
                .display()
                .to_string(),
        );
        if let Some(error) = &dialog.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!dialog.name.trim().is_empty(), egui::Button::new("Create"))
                .clicked()
            {
                state.action(Action::CreateProject {
                    name: dialog.name.clone(),
                    parent: std::path::PathBuf::from(&dialog.parent),
                });
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    if !close {
        state.new_project_dialog = Some(dialog);
    }
}

fn show_external_scene_prompt(ctx: &egui::Context, state: &mut EditorState) {
    if state.external_scene_prompt.is_none() {
        return;
    }
    let name = state
        .scene
        .as_ref()
        .and_then(|scene| scene.path())
        .map_or_else(String::new, |path| format!("/{}", path.as_str()));
    egui::Modal::new(egui::Id::new("external_scene_change")).show(ctx, |ui| {
        ui.set_max_width(380.0);
        ui.heading("Scene changed on disk");
        ui.label(format!(
            "Файл {name} изменён вне редактора, а в сцене есть несохранённые правки."
        ));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Reload from disk").clicked() {
                state.resolve_external_scene(true);
            }
            if ui.button("Keep my changes").clicked() {
                state.resolve_external_scene(false);
            }
        });
        ui.label("Reload отбрасывает правки и очищает историю Undo/Redo. При выборе Keep следующее сохранение перезапишет файл.");
    });
}

fn show_project_repair(ctx: &egui::Context, state: &mut EditorState) {
    use crate::project_repair::RepairPhase;
    let Some(dialog) = &state.project_repair else {
        return;
    };
    let mut action = None;
    egui::Modal::new(egui::Id::new("project_repair")).show(ctx, |ui| {
        ui.set_max_width(440.0);
        ui.heading("Project needs repair");
        ui.label(format!(
            "В проекте {} не хватает частей, без которых игра не запустится или не соберётся.",
            dialog.dir.display()
        ));
        ui.add_space(6.0);
        for step in &dialog.plan.steps {
            ui.label(format!("• {}", step.describe()));
        }
        for warning in &dialog.plan.warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        ui.add_space(8.0);
        match &dialog.phase {
            RepairPhase::Confirm => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Недостающие файлы будут созданы из шаблона нового проекта; существующие файлы не изменяются.",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Repair").clicked() {
                        action = Some(Action::RepairProject);
                    }
                    if ui.button("Open without repair").clicked() {
                        action = Some(Action::OpenProjectUnrepaired);
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(Action::CloseProjectRepair);
                    }
                });
            }
            RepairPhase::Running { done } => {
                let text = dialog
                    .plan
                    .steps
                    .get(*done)
                    .map_or_else(|| "Открытие проекта".to_owned(), |step| step.describe());
                ui.add(
                    egui::ProgressBar::new(dialog.progress())
                        .text(text)
                        .animate(true),
                );
            }
            RepairPhase::BuildingScripts => {
                ui.add(
                    egui::ProgressBar::new(dialog.progress())
                        .text("Сборка Rust-скриптов")
                        .animate(true),
                );
            }
            RepairPhase::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    action = Some(Action::CloseProjectRepair);
                }
            }
        }
    });
    if let Some(action) = action {
        state.action(action);
    }
}

fn show_recovery_prompt(ctx: &egui::Context, state: &mut EditorState) {
    let Some(prompt) = &state.recovery_prompt else {
        return;
    };
    let name = prompt
        .scene
        .as_ref()
        .map_or("untitled", |path| path.as_str())
        .to_owned();
    // Действие выбирается в замыкании и ставится в очередь после него: окно держит ссылку на состояние.
    let mut action = None;
    egui::Modal::new(egui::Id::new("recover_autosave")).show(ctx, |ui| {
        ui.set_max_width(380.0);
        ui.heading("Autosave found");
        if prompt.copies.is_empty() {
            ui.label(format!("Копию {name} не удалось прочитать."));
        } else {
            ui.label(format!(
                "Найдены несохранённые изменения {name} от прошлого сеанса. Восстановить их?"
            ));
        }
        ui.add_space(8.0);
        let now = std::time::SystemTime::now();
        for (index, copy) in prompt.copies.iter().enumerate() {
            let title = if index == 0 {
                "Последняя"
            } else {
                "Предыдущая"
            };
            ui.horizontal(|ui| {
                ui.label(title);
                ui.label(age_text(copy.saved_at, now));
                if ui.button("Restore").clicked() {
                    action = Some(Action::RestoreAutosave(index));
                }
            });
            if let Some(error) = &copy.restore_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        }
        for error in &prompt.errors {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Discard").clicked() {
                action = Some(Action::DiscardAutosave);
            }
            if ui.button("Keep").clicked() {
                action = Some(Action::KeepAutosave);
            }
        });
    });
    if let Some(action) = action {
        state.action(action);
    }
}

fn show_status_bar(ui: &mut egui::Ui, state: &EditorState) {
    let frame_seconds = ui.input(|input| input.stable_dt);
    egui::Panel::bottom("status_bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(scene_status(state, frame_seconds));
                ui.separator();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if let Some(entry) = state.log.entries().next_back() {
                        ui.add(egui::Label::new(console::entry_text(ui, entry)).truncate());
                    }
                });
            });
        });
    });
}

/// Сводка справа в строке состояния: сцена, признак правок, число объектов и FPS в Play.
fn scene_status(state: &EditorState, frame_seconds: f32) -> String {
    let Some(scene) = &state.scene else {
        return String::new();
    };
    let mut parts = vec![
        scene
            .path()
            .map_or("untitled", |path| path.as_str())
            .to_owned(),
    ];
    if scene.is_dirty() {
        parts.push("* unsaved".to_owned());
    }
    parts.push(format!("{} objects", scene.document().objects.len()));
    if let Some(play) = &state.play {
        if play.is_paused() {
            parts.push("Paused".to_owned());
        } else if frame_seconds > 0.0 {
            parts.push(format!("{:.0} FPS", 1.0 / frame_seconds));
        }
    }
    parts.join("  |  ")
}

fn show_welcome(ui: &mut egui::Ui, state: &mut EditorState) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.35);
        ui.heading("RVE Editor");
        ui.add_space(12.0);
        if ui.button("Open Project…").clicked() {
            state.action(Action::OpenProject);
        }
        if !state.recent_projects.is_empty() {
            ui.add_space(16.0);
            ui.label("Recent Projects");
            ui.add_space(4.0);
            recent_projects(ui, state, false);
        }
    });
}

/// Подтверждение переноса overrides в файл префаба: он меняется для всех сцен.
fn show_apply_prompt(ctx: &egui::Context, state: &mut EditorState) {
    let Some(id) = state.apply_prompt.clone() else {
        return;
    };
    egui::Modal::new(egui::Id::new("apply_to_prefab")).show(ctx, |ui| {
        ui.set_max_width(360.0);
        ui.heading("Apply to Prefab");
        ui.label(format!(
            "Перенести overrides {id:?} в файл префаба? Изменение увидят все экземпляры, undo сцены его не отменит."
        ));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Apply").clicked() {
                state.apply_prompt = None;
                state.action(Action::ApplyToPrefab(id.clone()));
            }
            if ui.button("Cancel").clicked() {
                state.apply_prompt = None;
            }
        });
    });
}

/// Текстовое поле, которое отдаёт значение только при уходе фокуса или Enter: промежуточный
/// текст не попадает в документ. Пока фокуса нет, поле показывает текущее значение. Уход фокуса
/// без изменения значения ничего не отдаёт, поэтому не создаёт пустую правку в undo.
pub(crate) fn committed_text_field(
    ui: &mut egui::Ui,
    id: egui::Id,
    current: &str,
    hint: &str,
    width: f32,
) -> Option<String> {
    let mut text = ui
        .ctx()
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| current.to_owned());
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .hint_text(hint)
            .desired_width(width),
    );
    let committed = (response.lost_focus() && text != current).then(|| text.clone());
    if response.has_focus() {
        ui.ctx().data_mut(|data| data.insert_temp(id, text));
    } else {
        ui.ctx().data_mut(|data| data.remove::<String>(id));
    }
    committed
}

/// Разбор лимита экземпляров: пустой текст — без лимита, иначе целое число. Ноль отклоняет
/// валидация документа, поэтому здесь он проходит.
pub(crate) fn parse_max_instances(text: &str) -> Result<Option<u32>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("max_instances: ожидается целое число, получено {text:?}"))
}

/// Полоса, принимающая `.rveprefab`, перетащенный из Project. Возвращает путь относительно
/// `Assets` при отпускании; тип ресурса проверяет модель, которая получит путь.
pub(crate) fn prefab_drop_zone(ui: &mut egui::Ui, text: &str) -> Option<String> {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::hover());
    let stroke = if response.dnd_hover_payload::<AssetDrag>().is_some() {
        ui.visuals().selection.stroke
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    let color = ui.visuals().text_color();
    let painter = ui.painter();
    painter.rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(12.0),
        color,
    );
    response
        .dnd_release_payload::<AssetDrag>()
        .map(|asset| asset.0.clone())
}

/// Список недавних проектов. Отсутствующие проекты помечены и недоступны;
/// Remove Missing убирает их из списка. Диск проверяется в фоне; до первого результата строка
/// тоже недоступна, иначе открытие проекта на зависшем диске остановило бы UI.
pub(crate) fn recent_projects(ui: &mut egui::Ui, state: &mut EditorState, menu: bool) {
    let pass = ui.ctx().cumulative_pass_nr();
    state.recent_checks.show(pass, &state.recent_projects, menu);
    let mut any_missing = false;
    for dir in &state.recent_projects {
        let found = state.recent_checks.found(dir);
        any_missing |= found == Some(false);
        let label = match found {
            Some(true) => dir.display().to_string(),
            Some(false) => format!("{} (не найден)", dir.display()),
            None => format!("{} (проверка…)", dir.display()),
        };
        if ui
            .add_enabled(found == Some(true), egui::Button::new(label))
            .clicked()
        {
            state.actions.push(Action::OpenProjectAt(dir.clone()));
            if menu {
                ui.close();
            }
        }
    }
    if any_missing && ui.button("Remove Missing").clicked() {
        let checks = &state.recent_checks;
        state
            .recent_projects
            .retain(|dir| checks.found(dir) != Some(false));
    }
}

fn show_unsaved_prompt(ctx: &egui::Context, state: &mut EditorState) {
    let Some(prompt) = state.unsaved_prompt.clone() else {
        return;
    };
    let name = state
        .viewer
        .as_ref()
        .filter(|_| state.viewer_dirty())
        .map(|v| v.path.as_str())
        .or_else(|| {
            state
                .main_scene()
                .and_then(|s| s.path())
                .map(|p| p.as_str())
        })
        .unwrap_or("untitled")
        .to_owned();
    egui::Modal::new(egui::Id::new("unsaved_changes")).show(ctx, |ui| {
        ui.set_max_width(360.0);
        ui.heading("Unsaved changes");
        ui.label(format!("Сохранить изменения в {name}?"));
        if matches!(prompt.then, Action::BuildPlayerAt { .. }) {
            ui.weak("Discard builds from the last save; your edits stay open.");
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                state.unsaved_prompt = None;
                state.action(Action::SaveThen(Box::new(prompt.then.clone())));
            }
            if ui.button("Discard").clicked() {
                state.unsaved_prompt = None;
                state.action(Action::Discard(Box::new(prompt.then.clone())));
            }
            if ui.button("Cancel").clicked() {
                state.unsaved_prompt = None;
            }
        });
    });
}
