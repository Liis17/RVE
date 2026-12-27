//! Панель Project: файловый менеджер каталога `Assets/`.

use super::workspace_chrome as chrome;
use crate::asset_refs::{self, PathRemap, Reference, ReferenceSource};
use crate::assets_fs::{AssetEntry, AssetKind};
use crate::icons::{folder_icon, project_file_icon};
use crate::state::{Action, AssetDrag, EditorState};
use engine_scene::AcousticMaterialPreset;

mod navigation;
pub use navigation::FolderHistory;
use navigation::{breadcrumbs, parent};

const TILE_SIZE: f32 = 88.0;

#[derive(Default)]
pub struct FileSelection {
    pub paths: std::collections::BTreeSet<String>,
    anchor: Option<String>,
    drag_paths: Vec<String>,
    marquee: Option<(egui::Pos2, std::collections::BTreeSet<String>)>,
}

impl FileSelection {
    pub fn drag_paths(&self) -> &[String] {
        &self.drag_paths
    }

    pub fn cancel_drag(&mut self) {
        self.drag_paths.clear();
        self.marquee = None;
    }

    fn select(&mut self, path: &str, ordered: &[&str], toggle: bool, range: bool) {
        if range
            && let Some(anchor) = self
                .anchor
                .as_deref()
                .and_then(|anchor| ordered.iter().position(|p| *p == anchor))
            && let Some(end) = ordered.iter().position(|p| *p == path)
        {
            if !toggle {
                self.paths.clear();
            }
            self.paths.extend(
                ordered[anchor.min(end)..=anchor.max(end)]
                    .iter()
                    .map(|p| (*p).to_owned()),
            );
        } else {
            if !toggle {
                self.paths.clear();
            }
            if !toggle || !self.paths.remove(path) {
                self.paths.insert(path.to_owned());
            }
            self.anchor = Some(path.to_owned());
        }
    }
}

/// Открытый диалог файловой операции.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectDialog {
    NewFolder {
        folder: String,
        name: String,
    },
    NewPadPreset {
        folder: String,
        name: String,
    },
    NewTree {
        folder: String,
        name: String,
    },
    NewUi {
        folder: String,
        name: String,
    },
    Rename {
        path: String,
        name: String,
        references: AssetReferences,
        update_references: bool,
    },
    Delete {
        paths: Vec<String>,
        references: AssetReferences,
    },
    NewPhysicsMaterial {
        folder: String,
        name: String,
    },
    NewAcousticMaterial {
        folder: String,
        name: String,
        draft: super::asset_inspector::AcousticMaterialDraft,
    },
    NewMaterial {
        folder: String,
        name: String,
    },
    NewCameraSettings {
        folder: String,
        name: String,
    },
    NewPostProcess {
        folder: String,
        name: String,
    },
    NewScene {
        folder: String,
        name: String,
    },
    NewTerrain {
        folder: String,
        name: String,
        with_object: bool,
    },
    NewShader {
        folder: String,
        name: String,
    },
}

#[cfg(target_os = "macos")]
const FILE_MANAGER_BUTTON: &str = "Show in Finder";
#[cfg(not(target_os = "macos"))]
const FILE_MANAGER_BUTTON: &str = "Show in Explorer";

fn open_folder(state: &mut EditorState, folder: &str) {
    let Some(project) = &state.project else {
        return;
    };
    let result = project
        .assets_dir
        .resolve(folder)
        .map_err(|error| format!("{folder}: {error}"))
        .and_then(|dir| crate::external_editor::open_in_file_manager(&dir));
    if let Err(error) = result {
        state.log.error(error);
    }
}

/// Record all routes into a folder, including the Inspector and search results.
/// Callers choosing a file or a range keep their own asset selection.
pub(crate) fn navigate(state: &mut EditorState, folder: &str) {
    state
        .folder_history
        .visit(&mut state.current_folder, folder);
    state.project_filter.clear();
}

fn select_current_folder(state: &mut EditorState) {
    state.project_files = FileSelection::default();
    let folder = (!state.current_folder.is_empty()).then(|| state.current_folder.clone());
    if let Some(path) = &folder {
        state.project_files.select(path, &[], false, false);
    }
    state.project_selection = folder.clone();
    state.inspected_asset = folder;
    state.asset_edit = None;
}

pub(crate) fn replace_tree(state: &mut EditorState, tree: Vec<AssetEntry>) {
    if state
        .folder_history
        .reconcile(&mut state.current_folder, |p| {
            find_folder(&tree, p).is_some()
        })
    {
        select_current_folder(state);
    }
    if let Some(project) = &state.project {
        state.project_previews.tree_changed(&project.root, &tree);
    }
    state.asset_tree = tree;
}

fn navigation_bar(ui: &mut egui::Ui, state: &mut EditorState) {
    egui::Frame::NONE
        .fill(chrome::Surfaces::new(ui).shelf)
        .inner_margin(egui::Margin::symmetric(4, 3))
        .corner_radius(5)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let colors = chrome::Surfaces::new(ui);
            // Quiet at rest, without disabling egui's mouse/keyboard interaction feedback.
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
            widgets.inactive.bg_stroke = egui::Stroke::NONE;
            widgets.hovered.weak_bg_fill = colors.hover;
            ui.horizontal(|ui| {
                if state
                    .icons
                    .compact(
                        ui,
                        "nav-up",
                        "↑",
                        "Parent folder",
                        !state.current_folder.is_empty(),
                        None,
                    )
                    .clicked()
                {
                    let folder = parent(&state.current_folder).to_owned();
                    navigate(state, &folder);
                    select_current_folder(state);
                }
                for (forward, icon, label, hint) in [
                    (false, "nav-back", "←", "Back"),
                    (true, "nav-forward", "→", "Forward"),
                ] {
                    if state
                        .icons
                        .compact(
                            ui,
                            icon,
                            label,
                            hint,
                            state.folder_history.can_step(forward),
                            None,
                        )
                        .clicked()
                        && state
                            .folder_history
                            .step(&mut state.current_folder, forward)
                    {
                        state.project_filter.clear();
                        select_current_folder(state);
                    }
                }
                // Reserve Search before laying out the path: long paths scroll independently.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let search_width = (ui.available_width() * 0.3).min(180.0);
                    chrome::search(ui, &mut state.project_filter, search_width);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let mut dest = None;
                        egui::ScrollArea::horizontal()
                            .id_salt("project_breadcrumbs")
                            .min_scrolled_width(0.0)
                            .stick_to_right(true)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    for (name, path) in breadcrumbs(&state.current_folder) {
                                        if !path.is_empty() {
                                            ui.weak("/");
                                        }
                                        let title = egui::RichText::new(name);
                                        let title = if path == state.current_folder {
                                            title.strong()
                                        } else {
                                            title
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(title).frame_when_inactive(false),
                                            )
                                            .clicked()
                                        {
                                            dest = Some(path.to_owned());
                                        }
                                    }
                                });
                            });
                        if let Some(folder) = dest {
                            navigate(state, &folder);
                            select_current_folder(state);
                        }
                    });
                });
            });
        });
}

pub fn show(ui: &mut egui::Ui, state: &mut EditorState) {
    navigation_bar(ui, state);
    let colors = chrome::Surfaces::new(ui);
    let tree_max = (ui.available_width() - (TILE_SIZE + 28.0)).max(44.0);
    egui::Panel::left("project_tree")
        .default_size(180.0)
        .size_range(44.0..=tree_max)
        .frame(
            egui::Frame::NONE
                .fill(colors.shelf)
                .inner_margin(egui::Margin::symmetric(5, 3)),
        )
        .show(ui, |ui| {
            chrome::section(ui, "Folders");
            egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                chrome::tree_spacing(ui);
                let root_selected = state.current_folder.is_empty();
                let root_response = folder_button(
                    ui,
                    state,
                    "Assets",
                    !state.asset_tree.is_empty(),
                    root_selected,
                );
                if root_response.clicked() {
                    navigate(state, "");
                    select_current_folder(state);
                }
                folder_drop(ui, state, &root_response, "");
                project_menu(&root_response, state, None, "");
                let tree = std::mem::take(&mut state.asset_tree);
                let mut rows = Vec::new();
                let tree_id = ui.make_persistent_id("project_folder");
                if std::mem::take(&mut state.folder_history.reveal) {
                    // Set all ancestors before drawing; nested headers may still be animating.
                    for (_, path) in breadcrumbs(parent(&state.current_folder)).skip(1) {
                        let mut node =
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                tree_id.with(path),
                                true,
                            );
                        node.set_open(true);
                        node.store(ui.ctx());
                    }
                }
                folder_tree(ui, state, &tree, tree_id, &mut rows);
                let ordered: Vec<_> = rows.iter().map(|(entry, _)| entry.path.as_str()).collect();
                for (entry, response) in &rows {
                    entry_interaction(ui, state, entry, response, &ordered);
                    if response.clicked() {
                        navigate(state, &entry.path);
                    }
                }
                state.asset_tree = tree;
            });
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 3)))
        .show(ui, |ui| {
            chrome::section(
                ui,
                if state.project_filter.trim().is_empty() {
                    "Contents"
                } else {
                    "Search results"
                },
            );
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    let tree = std::mem::take(&mut state.asset_tree);
                    let query = state.project_filter.trim().to_owned();
                    // Поиск идёт по всему Assets, а не только по открытой папке.
                    let entries = if query.is_empty() {
                        find_folder(&tree, &state.current_folder)
                            .unwrap_or(&tree)
                            .iter()
                            .collect()
                    } else {
                        search_entries(&tree, &query)
                    };
                    let background = ui.interact(
                        ui.max_rect(),
                        ui.make_persistent_id("project_background"),
                        egui::Sense::click_and_drag(),
                    );
                    let ordered: Vec<_> = entries.iter().map(|entry| entry.path.as_str()).collect();
                    let mut tiles = Vec::new();
                    ui.horizontal_wrapped(|ui| {
                        for entry in &entries {
                            let rect = tile(ui, state, entry, &ordered, colors);
                            tiles.push((entry.path.as_str(), rect));
                        }
                    });
                    if background.clicked() {
                        state.project_files.paths.clear();
                        state.project_files.anchor = None;
                        state.project_selection = None;
                        state.inspected_asset = None;
                    }
                    if background.drag_started_by(egui::PointerButton::Primary)
                        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
                    {
                        let base = if ui
                            .input(|i| i.modifiers.command || i.modifiers.ctrl || i.modifiers.shift)
                        {
                            state.project_files.paths.clone()
                        } else {
                            Default::default()
                        };
                        state.project_files.marquee =
                            Some((origin - ui.min_rect().min.to_vec2(), base));
                    }
                    if let Some((origin, base)) = &state.project_files.marquee
                        && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
                    {
                        let rect = egui::Rect::from_two_pos(
                            *origin + ui.min_rect().min.to_vec2(),
                            pointer,
                        );
                        state.project_files.paths = base.clone();
                        state.project_files.paths.extend(
                            tiles
                                .iter()
                                .filter(|(_, tile)| rect.intersects(*tile))
                                .map(|(path, _)| (*path).to_owned()),
                        );
                        state.project_selection = state.project_files.paths.first().cloned();
                        state.inspected_asset = None;
                        super::paint_marquee(ui, rect);
                    }
                    if ui.input(|i| !i.pointer.primary_down()) {
                        state.project_files.marquee = None;
                    }
                    folder_drop(ui, state, &background, &state.current_folder.clone());
                    project_menu(&background, state, None, &state.current_folder.clone());
                    state.asset_tree = tree;
                });
        });
    show_drag_preview(ui.ctx(), state);
    if !egui::DragAndDrop::has_payload_of_type::<AssetDrag>(ui.ctx())
        || ui.input(|i| !i.pointer.primary_down())
    {
        state.project_files.drag_paths.clear();
    }
}

fn show_drag_preview(ctx: &egui::Context, state: &EditorState) {
    let Some(payload) = egui::DragAndDrop::payload::<AssetDrag>(ctx) else {
        return;
    };
    let Some(pointer) = ctx.input(|i| {
        i.pointer
            .interact_pos()
            .filter(|_| i.pointer.primary_down())
    }) else {
        return;
    };
    if state.project_files.drag_paths.is_empty() {
        return;
    }
    let name = payload.0.rsplit('/').next().unwrap_or(&payload.0);
    let icon = drag_icon(&state.asset_tree, &payload.0);
    show_drag_card(
        ctx,
        state,
        pointer + egui::vec2(16.0, 16.0),
        name,
        icon,
        state.project_files.drag_paths.len(),
        "",
    );
}

pub fn show_external_drag_preview(ctx: &egui::Context, state: &EditorState) {
    let hovered = ctx.input(|i| i.raw.hovered_files.clone());
    let cache_id = egui::Id::new("external_drag_folder");
    if hovered.is_empty() {
        ctx.data_mut(|data| data.remove::<(Option<std::path::PathBuf>, bool)>(cache_id));
        return;
    }
    let Some(first) = hovered.first().filter(|_| state.project.is_some()) else {
        return;
    };
    #[cfg(windows)]
    ctx.request_repaint_after(std::time::Duration::from_millis(16));
    let name = first
        .path
        .as_ref()
        .map(|path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| "Files".into());
    let cached = ctx.data_mut(|data| data.get_temp::<(Option<std::path::PathBuf>, bool)>(cache_id));
    let is_folder = if let Some((path, is_folder)) = cached
        && path == first.path
    {
        is_folder
    } else {
        let is_folder = first.path.as_ref().is_some_and(|path| path.is_dir());
        ctx.data_mut(|data| data.insert_temp(cache_id, (first.path.clone(), is_folder)));
        is_folder
    };
    let icon = if is_folder {
        folder_icon(&name, true)
    } else {
        first
            .path
            .as_ref()
            .and_then(|path| path.to_str())
            .map(project_file_icon)
            .unwrap_or("file")
    };
    let pointer = ctx
        .input(|i| i.pointer.hover_pos())
        .filter(|pos| ctx.content_rect().contains(*pos));
    let position = pointer.map_or_else(
        || ctx.content_rect().center_top() + egui::vec2(-120.0, 64.0),
        |pos| pos + egui::vec2(16.0, 16.0),
    );
    let folder = if state.current_folder.is_empty() {
        "Assets".to_owned()
    } else {
        format!("Assets/{}", state.current_folder)
    };
    show_drag_card(
        ctx,
        state,
        position,
        &name,
        icon,
        hovered.len(),
        &format!("Copy into {folder}"),
    );
}

fn show_drag_card(
    ctx: &egui::Context,
    state: &EditorState,
    position: egui::Pos2,
    name: &str,
    icon: &str,
    count: usize,
    caption: &str,
) {
    egui::Area::new(egui::Id::new("project_drag_preview"))
        .order(egui::Order::Tooltip)
        .fixed_pos(position)
        .interactable(false)
        .constrain(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(texture) = state.icons.get(icon) {
                        ui.image((texture, egui::vec2(40.0, 40.0)));
                    }
                    ui.vertical(|ui| {
                        ui.label(name);
                        if count > 1 {
                            ui.label(format!("{count} items"));
                        }
                        if !caption.is_empty() {
                            ui.label(caption);
                        }
                    });
                });
            });
        });
}

pub fn drag_icon(tree: &[AssetEntry], path: &str) -> &'static str {
    for entry in tree {
        if entry.path == path {
            return if entry.is_dir {
                folder_icon(&entry.name, !entry.children.is_empty())
            } else {
                project_file_icon(path)
            };
        }
        if path
            .strip_prefix(&entry.path)
            .is_some_and(|rest| rest.starts_with('/'))
        {
            return drag_icon(&entry.children, path);
        }
    }
    "file"
}

/// Иконка и подпись папки образуют единую область выбора и перетаскивания.
fn folder_button(
    ui: &mut egui::Ui,
    state: &EditorState,
    name: &str,
    has_children: bool,
    selected: bool,
) -> egui::Response {
    let mut title = egui::RichText::new(name);
    if selected {
        title = title.color(chrome::selected_ink(ui));
    }
    chrome::tree_row(
        ui,
        state.icons.get(folder_icon(name, has_children)),
        title,
        selected,
    )
}

fn folder_tree<'a>(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    entries: &'a [AssetEntry],
    tree_id: egui::Id,
    rows: &mut Vec<(&'a AssetEntry, egui::Response)>,
) {
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let selected =
            state.current_folder == entry.path || state.project_files.paths.contains(&entry.path);
        let has_folders = entry.children.iter().any(|child| child.is_dir);
        let has_children = !entry.children.is_empty();
        if has_folders {
            let id = tree_id.with(&entry.path);
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                .show_header(ui, |ui| {
                    let response = folder_button(ui, state, &entry.name, has_children, selected);
                    project_menu(&response, state, Some(entry), "");
                    rows.push((entry, response));
                })
                .body(|ui| folder_tree(ui, state, &entry.children, tree_id, rows));
        } else {
            let response = ui
                .horizontal(|ui| {
                    ui.add_space(ui.spacing().indent);
                    folder_button(ui, state, &entry.name, has_children, selected)
                })
                .inner;
            project_menu(&response, state, Some(entry), "");
            rows.push((entry, response));
        }
    }
}

/// Содержимое папки по пути; пустой путь — корень.
pub fn find_folder<'a>(tree: &'a [AssetEntry], path: &str) -> Option<&'a [AssetEntry]> {
    if path.is_empty() {
        return Some(tree);
    }
    let mut entries = tree;
    for component in path.split('/') {
        entries = &entries
            .iter()
            .find(|entry| entry.is_dir && entry.name == component)?
            .children;
    }
    Some(entries)
}

/// Файлы и папки всего дерева, имя которых содержит `query` без учёта регистра.
fn search_entries<'a>(tree: &'a [AssetEntry], query: &str) -> Vec<&'a AssetEntry> {
    fn collect<'a>(entries: &'a [AssetEntry], query: &str, found: &mut Vec<&'a AssetEntry>) {
        for entry in entries {
            if entry.name.to_lowercase().contains(query) {
                found.push(entry);
            }
            collect(&entry.children, query, found);
        }
    }
    let mut found = Vec::new();
    collect(tree, &query.to_lowercase(), &mut found);
    found
}

fn kind_label(entry: &AssetEntry) -> &'static str {
    if entry.is_dir {
        return "DIR";
    }
    if crate::asset_refs::is_generator(&entry.path) {
        return "TERRAIN GEN";
    }
    if crate::assets_fs::is_geo_area(&entry.path) {
        return "GEO AREA";
    }
    match AssetKind::of(&entry.path) {
        AssetKind::Scene => "SCENE",
        AssetKind::Ui => "UI",
        AssetKind::Prefab => "PREFAB",
        AssetKind::Terrain => "TERRAIN",
        AssetKind::CameraSettings => "CAMERA",
        AssetKind::PostProcess => "POST",
        AssetKind::ScreenShader => "GLSL",
        AssetKind::PhysicsMaterial => "PHYSMAT",
        AssetKind::Material => "MATERIAL",
        AssetKind::Shader => "SHADER",
        AssetKind::Model if crate::assets_fs::is_tree(&entry.path) => "TREE",
        AssetKind::Model if crate::assets_fs::is_gltf(&entry.path) => "GLTF",
        AssetKind::Model => "FBX",
        AssetKind::Texture => "PNG",
        AssetKind::Hdr => "HDR",
        AssetKind::Audio => "AUDIO",
        AssetKind::Script => "LUA",
        AssetKind::Other => "FILE",
    }
}

fn entry_interaction(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    entry: &AssetEntry,
    response: &egui::Response,
    ordered: &[&str],
) {
    if response.clicked() {
        let modifiers = ui.input(|i| i.modifiers);
        state.project_files.select(
            &entry.path,
            ordered,
            modifiers.command || modifiers.ctrl,
            modifiers.shift,
        );
        state.project_selection = state
            .project_files
            .paths
            .contains(&entry.path)
            .then(|| entry.path.clone());
        // Как в Unity: щелчок по файлу или папке показывает их свойства в Inspector,
        // значения перечитываются с диска при каждом выборе.
        state.inspected_asset = state.project_selection.clone();
        state.asset_edit = None;
    }
    if response.drag_started_by(egui::PointerButton::Primary) {
        let scene_asset = !entry.is_dir
            && matches!(
                AssetKind::of(&entry.path),
                AssetKind::Material | AssetKind::Model | AssetKind::Prefab,
            );
        let already_selected = state.project_files.paths.contains(&entry.path);
        if !already_selected && !scene_asset {
            state
                .project_files
                .select(&entry.path, ordered, false, false);
            state.project_selection = Some(entry.path.clone());
        }
        state.project_files.drag_paths = if !already_selected && scene_asset {
            vec![entry.path.clone()]
        } else {
            state.project_files.paths.iter().cloned().collect()
        };
        // Keep the single-asset payload understood by Scene, Hierarchy and Inspector.
        egui::DragAndDrop::set_payload(ui.ctx(), AssetDrag(entry.path.clone()));
    }
    if entry.is_dir {
        folder_drop(ui, state, response, &entry.path);
    }
}

fn folder_drop(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    response: &egui::Response,
    folder: &str,
) {
    if response.dnd_hover_payload::<AssetDrag>().is_some() {
        ui.painter().rect_stroke(
            response.rect,
            3.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if let Some(payload) = response.dnd_release_payload::<AssetDrag>() {
        let paths = if state.project_files.drag_paths.contains(&payload.0) {
            state.project_files.drag_paths.clone()
        } else {
            vec![payload.0.clone()]
        };
        move_assets(state, &paths, folder);
    }
}

fn move_assets(state: &mut EditorState, paths: &[String], folder: &str) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    let assets = project.assets_dir.clone();
    let root = project.root.clone();
    let moves = match assets.plan_moves(paths, folder) {
        Ok(moves) => moves,
        Err(error) => {
            state.log.error(error.to_string());
            return;
        }
    };
    let sources = moves
        .iter()
        .map(|(path, _)| path.as_str())
        .collect::<Vec<_>>();
    if let Err(error) = ensure_terrain_assets_clean(state, &sources) {
        state.log.error(error);
        return;
    }
    let has_moves = !moves.is_empty();
    match asset_refs::move_batch(&root, &assets, &moves) {
        Ok(written) => {
            // Follow the active scene's own move first; all written document names are final.
            let scene_path = state
                .scene
                .as_ref()
                .and_then(|scene| scene.path())
                .map(|p| p.as_str().to_owned());
            let mut moves = moves;
            moves.sort_by_key(|(old, new)| {
                !scene_path.as_deref().is_some_and(|scene| {
                    PathRemap::new(old, new)
                        .map_asset_path(scene.trim_start_matches('/'))
                        .is_some()
                })
            });
            for (path, target) in moves {
                follow_rename(state, &PathRemap::new(&path, &target), &written, true);
                state.log.info(format!("{path} перемещён в {target}"));
            }
            if has_moves {
                state.action(Action::AssetsRelocated);
            }
        }
        Err(error) => state.log.error(error),
    }
}

fn tile(
    ui: &mut egui::Ui,
    state: &mut EditorState,
    entry: &AssetEntry,
    ordered: &[&str],
    colors: chrome::Surfaces,
) -> egui::Rect {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(TILE_SIZE, TILE_SIZE),
        egui::Sense::click_and_drag(),
    );
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        let painter = ui.painter();
        let selected = state.project_files.paths.contains(&entry.path)
            || state.project_selection.as_deref() == Some(entry.path.as_str());
        let text_color = if selected {
            chrome::selected_ink(ui)
        } else {
            ui.visuals()
                .text_color()
                .lerp_to_gamma(ui.visuals().strong_text_color(), 0.16)
        };
        let surface = if selected {
            super::appearance::item_fill(ui.ctx())
        } else if response.hovered() {
            colors.hover
        } else {
            colors.card
        };
        painter.rect_filled(rect, 6, surface);
        if response.has_focus() {
            let ink = if selected {
                text_color
            } else {
                ui.visuals().selection.stroke.color
            };
            painter.rect_stroke(
                rect,
                6,
                egui::Stroke::new(1.0, ink),
                egui::StrokeKind::Inside,
            );
        }
        // The well stays neutral even on a bright custom selection; the original
        // RVE pictograms and texture thumbnails keep their authored colors.
        let well = egui::Rect::from_min_max(
            rect.min + egui::vec2(4.0, 4.0),
            egui::pos2(rect.right() - 4.0, rect.top() + 54.0),
        );
        painter.rect_filled(well, 4, colors.shelf);
        let image_rect = egui::Rect::from_center_size(well.center(), egui::Vec2::splat(46.0));
        let preview = if !entry.is_dir
            && let Some(id) = state.project_previews.get(&entry.path)
        {
            Some(id)
        } else {
            (!entry.is_dir
                && matches!(
                    AssetKind::of(&entry.path),
                    AssetKind::Texture | AssetKind::Hdr
                ))
            .then(|| {
                let project = state.project.as_ref();
                state.previews.get(&entry.path, || {
                    project.and_then(|project| project.assets_dir.resolve(&entry.path).ok())
                })
            })
            .flatten()
        };
        let icon = if entry.is_dir {
            folder_icon(&entry.name, !entry.children.is_empty())
        } else {
            project_file_icon(&entry.path)
        };
        let icon = state.icons.get(icon);
        match preview.or(icon) {
            Some(texture) => {
                painter.image(
                    texture,
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            None => {
                painter.text(
                    image_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    kind_label(entry),
                    egui::FontId::proportional(12.0),
                    visuals.text_color(),
                );
            }
        }
        if !entry.is_dir && crate::image_convert::is_convertible(&entry.path) {
            painter.text(
                image_rect.right_top(),
                egui::Align2::RIGHT_TOP,
                "→PNG",
                egui::FontId::proportional(10.0),
                ui.visuals().warn_fg_color,
            );
        }
        let name_rect = egui::Rect::from_min_max(
            egui::pos2(rect.min.x + 3.0, well.max.y + 3.0),
            rect.max - egui::vec2(3.0, 1.0),
        );
        let mut job = egui::text::LayoutJob::simple(
            entry.name.clone(),
            egui::FontId::proportional(11.0),
            text_color,
            name_rect.width(),
        );
        job.halign = egui::Align::Center;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        let pos = egui::pos2(
            name_rect.center().x,
            name_rect.center().y - galley.size().y * 0.5,
        );
        painter
            .with_clip_rect(name_rect)
            .galley(pos, galley, text_color);
    }
    let response = if !entry.is_dir && crate::image_convert::is_convertible(&entry.path) {
        response.on_hover_text(format!(
            "{}\nФормат не загружается движком: конвертируйте в PNG в Inspector",
            entry.path
        ))
    } else {
        response.on_hover_text(&entry.path)
    };
    if response.double_clicked() {
        if AssetKind::of(&entry.path) == AssetKind::Ui && !entry.is_dir {
            crate::ui_editor::open(state, &entry.path);
        } else if !entry.is_dir && is_pad_preset(&entry.path) {
            state.open_pad_preset(&entry.path);
        } else if entry.is_dir {
            navigate(state, &entry.path);
        } else if AssetKind::of(&entry.path) == AssetKind::Scene {
            state.action(Action::OpenScene(Some(entry.path.clone())));
        } else if matches!(
            AssetKind::of(&entry.path),
            AssetKind::Prefab | AssetKind::Material | AssetKind::Terrain
        ) || crate::assets_fs::is_tree(&entry.path)
            || entry.path.to_ascii_lowercase().ends_with(".fbx")
        {
            state.action(Action::OpenAsset(entry.path.clone()));
        } else if AssetKind::of(&entry.path) == AssetKind::Shader
            && let Some(project) = state.project.as_ref()
            && let Err(error) = state.external_editor.open(project, &entry.path)
        {
            state.log.error(error);
        }
    }
    entry_interaction(ui, state, entry, &response, ordered);
    project_menu(&response, state, Some(entry), "");
    rect
}

/// Снимок выбранных ресурсов и их ссылок для общего диалога корзины.
fn request_delete(state: &mut EditorState, paths: Vec<String>) {
    let Some(project) = &state.project else {
        return;
    };
    let plan = match project.assets_dir.plan_trash(&paths) {
        Ok(plan) => plan,
        Err(error) => {
            state.log.error(error.to_string());
            return;
        }
    };
    let paths: Vec<_> = plan.into_iter().map(|(path, _)| path).collect();
    if paths.is_empty() {
        return;
    }
    let paths_to_check = paths.iter().map(String::as_str).collect::<Vec<_>>();
    if let Err(error) = ensure_terrain_assets_clean(state, &paths_to_check) {
        state.log.error(error);
        return;
    }
    let mut references = AssetReferences::default();
    for path in &paths {
        let found = find_references(state, path);
        for reference in found.files {
            if let Some(existing) = references
                .files
                .iter_mut()
                .find(|existing| existing.source == reference.source)
            {
                existing.count += reference.count;
            } else {
                references.files.push(reference);
            }
        }
        for document in found.unsaved {
            if !references.unsaved.contains(&document) {
                references.unsaved.push(document);
            }
        }
    }
    state.project_dialog = Some(ProjectDialog::Delete { paths, references });
}

fn is_pad_preset(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case(engine_input::PAD_PRESET_EXTENSION)
    })
}

/// Resolves where a Create action from Project should write its asset.
pub fn create_target(entry: Option<&AssetEntry>, current_folder: &str) -> String {
    match entry {
        Some(entry) if entry.is_dir => entry.path.clone(),
        Some(entry) => entry
            .path
            .rsplit_once('/')
            .map_or("", |(parent, _)| parent)
            .to_owned(),
        None => current_folder.to_owned(),
    }
}

enum ProjectMenu {
    Create(ProjectDialog),
    Reveal,
    Import,
    Rename,
    Delete,
}

fn project_menu(
    response: &egui::Response,
    state: &mut EditorState,
    entry: Option<&AssetEntry>,
    current: &str,
) {
    use super::context_menu::Entry::*;
    let chosen = super::context_menu::show(response, || {
        let folder = create_target(entry, current);
        let mut items = vec![
            Group(
                "Create",
                vec![
                    Item(
                        "Folder",
                        ProjectMenu::Create(ProjectDialog::NewFolder {
                            folder: folder.clone(),
                            name: "New Folder".into(),
                        }),
                    ),
                    Separator,
                    Item(
                        "Scene",
                        ProjectMenu::Create(ProjectDialog::NewScene {
                            folder: folder.clone(),
                            name: "New Scene".into(),
                        }),
                    ),
                    Item(
                        "Terrain",
                        ProjectMenu::Create(ProjectDialog::NewTerrain {
                            folder: folder.clone(),
                            name: "New Terrain".into(),
                            with_object: false,
                        }),
                    ),
                    Item(
                        "Camera Settings",
                        ProjectMenu::Create(ProjectDialog::NewCameraSettings {
                            folder: folder.clone(),
                            name: "New Camera Settings".into(),
                        }),
                    ),
                    Item(
                        "Post Processing",
                        ProjectMenu::Create(ProjectDialog::NewPostProcess {
                            folder: folder.clone(),
                            name: "New Post Processing".into(),
                        }),
                    ),
                    Item(
                        "Physics Material",
                        ProjectMenu::Create(ProjectDialog::NewPhysicsMaterial {
                            folder: folder.clone(),
                            name: "New Physics Material".into(),
                        }),
                    ),
                    Item(
                        "Acoustic Material",
                        ProjectMenu::Create(ProjectDialog::NewAcousticMaterial {
                            folder: folder.clone(),
                            name: "New Acoustic Material".into(),
                            draft: super::asset_inspector::AcousticMaterialDraft::Preset(
                                AcousticMaterialPreset::Generic,
                            ),
                        }),
                    ),
                    Item(
                        "Material",
                        ProjectMenu::Create(ProjectDialog::NewMaterial {
                            folder: folder.clone(),
                            name: "New Material".to_owned(),
                        }),
                    ),
                    Item(
                        "Shader",
                        ProjectMenu::Create(ProjectDialog::NewShader {
                            folder: folder.clone(),
                            name: "New Shader".to_owned(),
                        }),
                    ),
                    Item(
                        "Tree",
                        ProjectMenu::Create(ProjectDialog::NewTree {
                            folder: folder.clone(),
                            name: "New Tree".into(),
                        }),
                    ),
                    Item(
                        "Pad Preset",
                        ProjectMenu::Create(ProjectDialog::NewPadPreset {
                            folder: folder.clone(),
                            name: "New Pad Preset".into(),
                        }),
                    ),
                    Item(
                        "UI Canvas",
                        ProjectMenu::Create(ProjectDialog::NewUi {
                            folder,
                            name: "Canvas".into(),
                        }),
                    ),
                ],
            ),
            Separator,
        ];
        if state.project.is_some() {
            items.extend([
                Item(FILE_MANAGER_BUTTON, ProjectMenu::Reveal),
                Item("Import…", ProjectMenu::Import),
            ]);
        } else {
            items.extend([
                Disabled(FILE_MANAGER_BUTTON, "Open a project first"),
                Disabled("Import…", "Open a project first"),
            ]);
        }
        if entry.is_some() {
            items.extend([
                Separator,
                Item("Rename", ProjectMenu::Rename),
                Item("Delete", ProjectMenu::Delete),
            ]);
        }
        items
    });
    match (chosen, entry) {
        (Some(ProjectMenu::Create(dialog)), _) => state.project_dialog = Some(dialog),
        (Some(ProjectMenu::Reveal), _) => open_folder(state, &create_target(entry, current)),
        (Some(ProjectMenu::Import), _) => {
            navigate(state, &create_target(entry, current));
            state.action(Action::ImportDialog);
        }
        (Some(ProjectMenu::Rename), Some(entry)) => {
            let references = find_references(state, &entry.path);
            state.project_dialog = Some(ProjectDialog::Rename {
                path: entry.path.clone(),
                name: entry.name.clone(),
                update_references: !references.is_empty(),
                references,
            });
        }
        (Some(ProjectMenu::Delete), Some(entry)) => {
            let paths = if state.project_files.paths.contains(&entry.path) {
                state.project_files.paths.iter().cloned().collect()
            } else {
                vec![entry.path.clone()]
            };
            request_delete(state, paths);
        }
        _ => {}
    }
}

/// Показывает модальный диалог файловой операции и выполняет её при подтверждении.
pub fn show_dialog(ctx: &egui::Context, state: &mut EditorState) {
    let Some(mut dialog) = state.project_dialog.clone() else {
        return;
    };
    let mut confirmed = false;
    let mut close = false;
    egui::Modal::new(egui::Id::new("project_dialog")).show(ctx, |ui| {
        ui.set_max_width(380.0);
        match &mut dialog {
            ProjectDialog::NewUi { name, .. } => {
                ui.heading("New UI Canvas");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewTerrain { name, .. } => {
                ui.heading("New Terrain");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewFolder { name, .. } => {
                ui.heading("New Folder");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewPadPreset { name, .. } => {
                ui.heading("New Pad Preset");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewTree { name, .. } => {
                ui.heading("New Tree");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewPhysicsMaterial { name, .. } => {
                ui.heading("New Physics Material");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewAcousticMaterial { name, draft, .. } => {
                ui.heading("New Acoustic Material");
                super::new_name_field(ui, name);
                super::asset_inspector::acoustic_material_fields(
                    ui,
                    "new_acoustic_material",
                    draft,
                );
            }
            ProjectDialog::NewCameraSettings { name, .. }
            | ProjectDialog::NewPostProcess { name, .. }
            | ProjectDialog::NewScene { name, .. } => {
                ui.heading("Create Asset");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewMaterial { name, .. } => {
                ui.heading("New Material");
                super::new_name_field(ui, name);
            }
            ProjectDialog::NewShader { name, .. } => {
                ui.heading("New Shader");
                super::new_name_field(ui, name);
            }
            ProjectDialog::Rename {
                name,
                references,
                update_references,
                ..
            } => {
                ui.heading("Rename");
                ui.text_edit_singleline(name).request_focus();
                if !references.is_empty() {
                    ui.add_space(4.0);
                    ui.checkbox(update_references, "Обновить ссылки в файлах:");
                    show_references(ui, references);
                    if !*update_references {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Ссылки останутся на старый путь и перестанут загружаться.",
                        );
                    }
                }
            }
            ProjectDialog::Delete { paths, references } => {
                ui.heading("Delete");
                ui.label("Переместить в системную корзину? Папки отправятся вместе с содержимым.");
                egui::ScrollArea::vertical()
                    .id_salt("trash_paths")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        for path in paths {
                            ui.label(path.as_str());
                        }
                    });
                if !references.is_empty() {
                    ui.add_space(4.0);
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "На эти ресурсы ссылаются файлы; после удаления ссылки останутся битыми:",
                    );
                    show_references(ui, references);
                }
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let label = match dialog {
                ProjectDialog::Delete { .. } => "Delete",
                _ => "OK",
            };
            confirmed =
                ui.button(label).clicked() || ui.input(|input| input.key_pressed(egui::Key::Enter));
            close = ui.button("Cancel").clicked()
                || ui.input(|input| input.key_pressed(egui::Key::Escape));
        });
    });
    if close {
        state.project_dialog = None;
    } else if confirmed {
        state.project_dialog = None;
        run_dialog(state, &dialog);
    } else {
        state.project_dialog = Some(dialog);
    }
}

fn run_dialog(state: &mut EditorState, dialog: &ProjectDialog) {
    let Some(project) = state.project.as_ref() else {
        return;
    };
    if let ProjectDialog::NewUi { folder, name } = dialog {
        let name = if name.ends_with(".rveui") {
            name.clone()
        } else {
            format!("{name}.rveui")
        };
        let text = "[canvas]\nlayer = 0\n";
        match project.assets_dir.create_file(folder, &name, text) {
            Ok(path) => {
                state.action(Action::RefreshTree);
                crate::ui_editor::open(state, &path);
            }
            Err(error) => state.log.error(error.to_string()),
        }
        return;
    }
    if let ProjectDialog::NewTerrain {
        folder,
        name,
        with_object,
    } = dialog
    {
        match project.create_terrain_asset_with_writes(folder, name) {
            Ok(asset) => {
                let path = asset.path;
                let terrain = asset.terrain;
                if let Some(scene) = &mut state.scene {
                    scene
                        .terrains_mut()
                        .register_expected_writes(asset.expected_writes);
                }
                if *with_object {
                    let Some(virtual_path) = engine_files::VirtualPath::parse(&path).ok() else {
                        state
                            .log
                            .error(format!("{path}: некорректный путь тирейна"));
                        return;
                    };
                    let object_name = engine_terrain::TerrainDesc::manifest_stem(&virtual_path)
                        .ok()
                        .and_then(|stem| stem.rsplit('/').next())
                        .unwrap_or(name)
                        .to_owned();
                    let position = crate::viewport::placement::scene_position(state.camera.target);
                    match state.edit_scene(|scene| {
                        scene.create_terrain_from_asset(
                            virtual_path,
                            terrain,
                            position,
                            &object_name,
                        )
                    }) {
                        Some(id) => {
                            state.pending_frame = Some(id.clone());
                            state.log.info(format!("Создан объект Terrain {id}"));
                            state.name_new_object(id);
                        }
                        None => state.log.error("Не удалось добавить тирейн в сцену"),
                    }
                } else {
                    state.log.info(format!("Создан тирейн {path}"));
                }
                state.action(Action::RefreshTree);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewPadPreset { folder, name } = dialog {
        match crate::pad_preset_edit::create(&project.assets_dir, folder, name) {
            Ok(path) => {
                state.log.info(format!("Создан пресет геймпада {path}"));
                state.action(Action::RefreshTree);
                state.open_pad_preset(&path);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewTree { folder, name } = dialog {
        match crate::tree_edit::create(&project.assets_dir, folder, name) {
            Ok(path) => {
                state.log.info(format!("Создано дерево {path}"));
                state.action(Action::RefreshTree);
                crate::tree_edit::open(state, &path);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewPhysicsMaterial { folder, name } = dialog {
        match project.create_physics_material(folder, name) {
            Ok(path) => {
                state.log.info(format!("Создан физический материал {path}"));
                state.action(Action::RefreshTree);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewAcousticMaterial {
        folder,
        name,
        draft,
    } = dialog
    {
        let source = match super::asset_inspector::acoustic_material_source(draft) {
            Ok(source) => source,
            Err(error) => {
                state.log.error(error.to_string());
                return;
            }
        };
        match project.create_acoustic_material(folder, name, &source) {
            Ok(path) => {
                state
                    .log
                    .info(format!("Создан акустический материал {path}"));
                state.action(Action::RefreshTree);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewMaterial { folder, name } = dialog {
        match project.create_material(folder, name) {
            Ok(path) => {
                state.log.info(format!("Создан материал {path}"));
                state.action(Action::RefreshTree);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::NewShader { folder, name } = dialog {
        match project.create_shader(folder, name) {
            Ok(path) => {
                state.log.info(format!("Создан шейдер {path}"));
                state.action(Action::RefreshTree);
            }
            Err(error) => state.log.error(error),
        }
        return;
    }
    if let ProjectDialog::Delete { paths, .. } = dialog {
        let paths_to_check = paths.iter().map(String::as_str).collect::<Vec<_>>();
        if let Err(error) = ensure_terrain_assets_clean(state, &paths_to_check) {
            state.log.error(error);
            return;
        }
        match project.assets_dir.trash(paths) {
            Ok(outcome) => apply_trash_outcome(state, outcome),
            Err(error) => state.log.error(error.to_string()),
        }
        return;
    }
    let project_root = project.root.clone();
    let assets = project.assets_dir.clone();
    let result = match dialog {
        ProjectDialog::NewFolder { folder, name } => assets
            .create_folder(folder, name)
            .map(|path| format!("Создана папка {path}")),
        ProjectDialog::NewCameraSettings { folder, name } => project
            .create_camera_settings(folder, name)
            .map(|path| format!("Создан {path}"))
            .map_err(std::io::Error::other),
        ProjectDialog::NewPostProcess { folder, name } => project
            .create_post_process(folder, name)
            .map(|path| format!("Создан {path}"))
            .map_err(std::io::Error::other),
        ProjectDialog::NewScene { folder, name } => project
            .create_scene(folder, name)
            .map(|path| format!("Создан {path}"))
            .map_err(std::io::Error::other),
        ProjectDialog::Rename {
            path,
            name,
            references,
            update_references,
        } => {
            if let Err(error) = ensure_terrain_assets_clean(state, &[path]) {
                Err(std::io::Error::other(error))
            } else {
                match asset_refs::rename_with_references(
                    &project_root,
                    &assets,
                    path,
                    name,
                    &references.files,
                    *update_references,
                ) {
                    Ok((target, written)) => {
                        let message = format!("{path} переименован в {target}");
                        let remap = PathRemap::new(path, &target);
                        follow_rename(state, &remap, &written, *update_references);
                        Ok(message)
                    }
                    Err(error) => Err(std::io::Error::other(error)),
                }
            }
        }
        ProjectDialog::NewPhysicsMaterial { .. }
        | ProjectDialog::NewAcousticMaterial { .. }
        | ProjectDialog::NewTerrain { .. }
        | ProjectDialog::NewUi { .. }
        | ProjectDialog::NewPadPreset { .. }
        | ProjectDialog::NewTree { .. } => return,
        ProjectDialog::NewMaterial { .. } | ProjectDialog::NewShader { .. } => return,
        ProjectDialog::Delete { .. } => return,
    };
    match result {
        Ok(message) => {
            state.log.info(message);
            state.action(Action::AssetsRelocated);
        }
        Err(error) => state.log.error(error.to_string()),
    }
}

pub(crate) fn apply_trash_outcome(
    state: &mut EditorState,
    outcome: crate::assets_fs::TrashOutcome,
) {
    for error in outcome.errors {
        state.log.error(error);
    }
    if outcome.trashed.is_empty() {
        return;
    }
    let removed = |path: &str| {
        outcome.trashed.iter().any(|parent| {
            path == parent
                || path
                    .strip_prefix(parent)
                    .is_some_and(|tail| tail.starts_with('/'))
        })
    };
    state.project_files.paths.retain(|path| !removed(path));
    for path in [
        &mut state.project_selection,
        &mut state.project_files.anchor,
        &mut state.inspected_asset,
    ] {
        if path.as_deref().is_some_and(removed) {
            *path = None;
        }
    }
    if state
        .asset_edit
        .as_ref()
        .is_some_and(|edit| removed(&edit.path))
    {
        state.asset_edit = None;
    }
    state
        .folder_history
        .reconcile(&mut state.current_folder, |p| !removed(p));
    state.project_files.cancel_drag();
    for path in outcome.trashed {
        state.log.info(format!("В корзину: {path}"));
    }
    state.action(Action::RefreshTree);
}

/// Файлы, ссылающиеся на ресурс, который переименовывают или удаляют.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AssetReferences {
    /// Сцены, префабы и `prefabs.rveprefabs` на диске.
    pub files: Vec<Reference>,
    /// Открытые документы, у которых ссылки есть только в несохранённых правках.
    pub unsaved: Vec<String>,
}

impl AssetReferences {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.unsaved.is_empty()
    }
}

/// Ищет ссылки на `path` в файлах проекта и в несохранённых открытых документах.
pub fn find_references(state: &mut EditorState, path: &str) -> AssetReferences {
    let Some(project) = state.project.as_ref() else {
        return AssetReferences::default();
    };
    let remap = PathRemap::new(path, path);
    let scan = asset_refs::scan(&project.root, &project.assets_dir, &remap);
    for error in scan.errors {
        state
            .log
            .warn(format!("Поиск ссылок на {path}: не прочитан {error}"));
    }
    let on_disk = |source: &ReferenceSource| scan.references.iter().any(|r| &r.source == source);
    let mut unsaved = Vec::new();
    for scene in state
        .scene
        .iter()
        .chain(state.viewer.iter().filter_map(|v| v.scene.as_ref()))
        .filter(|s| s.is_dirty() && s.count_asset_references(&remap) > 0)
    {
        let source = scene
            .path()
            .map(|path| ReferenceSource::Asset(path.as_str().to_owned()));
        if !source.as_ref().is_some_and(on_disk) {
            unsaved.push(source.map_or("Untitled".to_owned(), |source| source.to_string()));
        }
    }
    if let Some(prefabs) = state
        .project_prefabs
        .as_ref()
        .filter(|list| list.is_dirty())
        && prefabs.count_references(&remap) > 0
        && !on_disk(&ReferenceSource::ProjectPrefabs)
    {
        unsaved.push(ReferenceSource::ProjectPrefabs.to_string());
    }
    AssetReferences {
        files: scan.references,
        unsaved,
    }
}

fn show_references(ui: &mut egui::Ui, references: &AssetReferences) {
    egui::ScrollArea::vertical()
        .max_height(160.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for reference in &references.files {
                ui.label(format!("{} — {}", reference.source, reference.count));
            }
            for label in &references.unsaved {
                ui.label(format!("{label} — несохранённые правки"));
            }
        });
}

/// После успешного переименования с переписанными файлами `written` переводит открытые документы
/// на новые пути и переносит путь открытой сцены, если переименован её файл или папка.
fn follow_rename(
    state: &mut EditorState,
    remap: &PathRemap,
    written: &[ReferenceSource],
    update_references: bool,
) {
    state
        .folder_history
        .remap(&mut state.current_folder, |path| remap.map_asset_path(path));
    state.project_files.paths = state
        .project_files
        .paths
        .iter()
        .map(|path| remap.map_asset_path(path).unwrap_or_else(|| path.clone()))
        .collect();
    for path in [
        &mut state.project_selection,
        &mut state.project_files.anchor,
        &mut state.inspected_asset,
    ] {
        if let Some(value) = path
            && let Some(mapped) = remap.map_asset_path(value)
        {
            *value = mapped;
        }
    }
    if let Some(edit) = &mut state.asset_edit
        && let Some(mapped) = remap.map_asset_path(&edit.path)
    {
        edit.path = mapped;
    }
    if let Some(document) = &mut state.ui_document
        && let Some(mapped) = remap.map_asset_path(&document.path)
    {
        document.path = mapped;
    }
    if let Some(document) = &mut state.pad_preset
        && let Some(mapped) = remap.map_asset_path(&document.path)
    {
        document.path = mapped;
    }
    if let (Some(document), Some(project)) = (&mut state.tree_document, &state.project) {
        document.follow_rename(&project.assets_dir, remap, update_references);
    }
    if let Some(project) = &state.project
        && let Some(last) = crate::editor_session::last_scene(&project.root)
        && let Some(new) = remap.map_asset_path(last.trim_start_matches('/'))
        && let Err(error) = crate::editor_session::remember_scene(&project.root, &new)
    {
        state.log.warn(error);
    }
    if update_references {
        state.materials.remap_paths(remap);
    }
    if !written.is_empty() {
        let list = written
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        state.log.info(format!("Обновлены ссылки: {list}"));
    }
    if let Some(viewer) = &mut state.viewer
        && let Some(mapped) = remap.map_asset_path(&viewer.path)
    {
        viewer.path = mapped;
    }
    let preview = state.asset_preview();
    for (scene, synthetic) in state.scene.iter_mut().map(|scene| (scene, preview)).chain(
        state
            .viewer
            .iter_mut()
            .filter_map(|v| v.scene.as_mut())
            .map(|scene| (scene, false)),
    ) {
        let update_references = update_references || synthetic;
        if let Err(error) = scene.follow_rename(remap, update_references) {
            state
                .log
                .error(format!("Загруженные тирейны не обновлены: {error}"));
        }
        if update_references {
            let on_disk = synthetic
                || scene.path().is_some_and(|path| {
                    written.contains(&ReferenceSource::Asset(path.as_str().to_owned()))
                });
            if let Err(error) = scene.remap_asset_paths(remap, on_disk) {
                state
                    .log
                    .error(format!("Ссылки открытой сцены не обновлены: {error}"));
            }
        }
        if update_references && let Some(project) = &state.project {
            scene
                .terrains_mut()
                .remap_saved_generators(remap, written, project.assets_dir.root());
        }
    }
    if update_references && let Some(prefabs) = state.project_prefabs.as_mut() {
        prefabs.remap_paths(remap, written.contains(&ReferenceSource::ProjectPrefabs));
    }
}

fn ensure_terrain_assets_clean(state: &EditorState, paths: &[&str]) -> Result<(), String> {
    for scene in state
        .scene
        .iter()
        .chain(state.viewer.iter().filter_map(|v| v.scene.as_ref()))
    {
        for path in paths {
            for slot in scene.terrains().touched_by(path) {
                if let Some(terrain) = scene.terrains().by_slot(slot)
                    && terrain.is_dirty()
                {
                    return Err(format!(
                        "Нельзя переместить или удалить {path}: тирейн {} содержит несохранённые изменения",
                        terrain.path()
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_viewer_follows_fbx_rename_without_external_references() {
        let mut state = EditorState::new(None);
        state.park_scene("box.fbx".into());
        state.scene = Some(
            crate::scene_edit::EditorScene::asset_preview(
                engine_files::VirtualPath::parse("box.fbx").unwrap(),
                std::path::Path::new("."),
            )
            .unwrap(),
        );
        follow_rename(
            &mut state,
            &PathRemap::new("box.fbx", "cube.fbx"),
            &[],
            false,
        );
        let scene = state.scene.as_ref().unwrap();
        assert_eq!(state.viewer.as_ref().unwrap().path, "cube.fbx");
        assert_eq!(
            scene
                .object("asset")
                .unwrap()
                .mesh_renderer
                .as_ref()
                .unwrap()
                .model
                .as_str(),
            "cube.fbx"
        );
        assert!(!scene.is_dirty());
    }

    #[test]
    fn dirty_terrain_blocks_moving_or_deleting_its_manifest_chunks_and_textures() {
        use crate::scene_edit::EditorScene;
        use crate::terrain_edit::TerrainEdit;
        use engine_terrain::{Terrain, TerrainDesc, TerrainLayer};

        let mut state = EditorState::new(None);
        let desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/Textures/grass.png")]);
        let terrain = Terrain::new(desc.clone()).unwrap();
        let mut scene = EditorScene::new_untitled().unwrap();
        let slot = scene
            .terrains_mut()
            .add_loaded("Terrains/World.rveterrain".to_owned(), terrain)
            .unwrap();
        let mut changed = desc.clone();
        changed.layers[0].name = "Ground".to_owned();
        scene
            .apply_terrain_edit(TerrainEdit::SetManifest {
                slot,
                before: desc,
                after: changed,
            })
            .unwrap();
        state.scene = Some(scene);

        for path in [
            "Terrains/World.rveterrain",
            "Terrains/World.chunks",
            "Textures",
        ] {
            assert!(
                ensure_terrain_assets_clean(&state, &[path]).is_err(),
                "{path}"
            );
        }
        assert!(ensure_terrain_assets_clean(&state, &["Textures/other.png"]).is_ok());
    }

    #[test]
    fn successful_trash_clears_deleted_paths_and_leaves_failed_items_selected() {
        let mut state = EditorState::new(None);
        state.current_folder = "group/sub/inner".into();
        state.project_files.paths = [
            "group".into(),
            "group/sub/material.rvemat".into(),
            "keep.txt".into(),
        ]
        .into();
        state.project_files.anchor = Some("group/sub/material.rvemat".into());
        state.project_selection = Some("group/sub/material.rvemat".into());
        state.inspected_asset = state.project_selection.clone();
        state.asset_edit = Some(super::super::asset_inspector::AssetEdit {
            path: "group/material.rvephysmat".into(),
            data: Err("not loaded".into()),
        });
        apply_trash_outcome(
            &mut state,
            crate::assets_fs::TrashOutcome {
                trashed: vec!["group".into()],
                errors: vec!["keep.txt: locked".into()],
            },
        );
        assert_eq!(state.project_files.paths, ["keep.txt".into()].into());
        assert!(state.project_files.anchor.is_none());
        assert!(state.project_selection.is_none());
        assert!(state.inspected_asset.is_none());
        assert!(state.asset_edit.is_none());
        assert!(state.current_folder.is_empty());
        assert!(
            state
                .actions
                .iter()
                .any(|action| matches!(action, Action::RefreshTree))
        );
        assert!(
            state
                .log
                .entries()
                .any(|entry| entry.message == "keep.txt: locked")
        );
    }

    #[test]
    fn failed_trash_keeps_the_current_folder_and_selection() {
        let mut state = EditorState::new(None);
        state.current_folder = "group/sub".into();
        state.project_files.paths = ["group".into()].into();
        state.project_files.anchor = Some("group".into());
        apply_trash_outcome(
            &mut state,
            crate::assets_fs::TrashOutcome {
                trashed: Vec::new(),
                errors: vec!["group: locked".into()],
            },
        );
        assert_eq!(state.current_folder, "group/sub");
        assert_eq!(state.project_files.paths, ["group".into()].into());
        assert_eq!(state.project_files.anchor.as_deref(), Some("group"));
        assert!(state.actions.is_empty());
    }

    #[test]
    fn file_selection_supports_toggle_ranges_and_missing_anchor() {
        let ordered = ["a", "b", "c", "d"];
        let mut selection = FileSelection::default();
        selection.select("b", &ordered, false, false);
        selection.select("d", &ordered, false, true);
        assert_eq!(
            selection
                .paths
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["b", "c", "d"]
        );
        selection.select("c", &ordered, true, false);
        assert_eq!(
            selection
                .paths
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["b", "d"]
        );
        selection.select("a", &ordered, true, true);
        assert_eq!(selection.paths.len(), 4);
        selection.select("x", &["x", "y"], false, true);
        assert_eq!(
            selection
                .paths
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["x"]
        );
    }

    fn folder(name: &str, path: &str, children: Vec<AssetEntry>) -> AssetEntry {
        AssetEntry {
            name: name.to_owned(),
            path: path.to_owned(),
            is_dir: true,
            children,
        }
    }

    #[test]
    fn nested_folders_are_found_by_path() {
        let tree = vec![folder(
            "a",
            "a",
            vec![folder("b", "a/b", vec![folder("c", "a/b/c", Vec::new())])],
        )];
        assert_eq!(find_folder(&tree, "").unwrap().len(), 1);
        assert_eq!(find_folder(&tree, "a/b").unwrap()[0].name, "c");
        assert!(find_folder(&tree, "a/x").is_none());
    }

    #[test]
    fn search_finds_nested_files_and_folders_ignoring_case() {
        let file = |name: &str, path: &str| AssetEntry {
            name: name.to_owned(),
            path: path.to_owned(),
            is_dir: false,
            children: Vec::new(),
        };
        let tree = vec![
            folder(
                "Models",
                "Models",
                vec![folder(
                    "Cars",
                    "Models/Cars",
                    vec![file("Car.fbx", "Models/Cars/Car.fbx")],
                )],
            ),
            file("car.png", "car.png"),
            file("tree.fbx", "tree.fbx"),
        ];
        let paths = search_entries(&tree, "CAR")
            .into_iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["Models/Cars", "Models/Cars/Car.fbx", "car.png"]);
        assert!(search_entries(&tree, "missing").is_empty());
    }

    #[test]
    fn create_target_uses_folder_file_parent_or_current_folder() {
        let folder = folder("Models", "Models", Vec::new());
        let file = AssetEntry {
            name: "ball.rvemat".to_owned(),
            path: "Materials/ball.rvemat".to_owned(),
            is_dir: false,
            children: Vec::new(),
        };
        assert_eq!(create_target(Some(&folder), "Current"), "Models");
        assert_eq!(create_target(Some(&file), "Current"), "Materials");
        assert_eq!(create_target(None, "Current"), "Current");
        assert_eq!(create_target(None, ""), "");
    }
}

#[cfg(test)]
mod move_regression {
    use super::*;
    use crate::primitive_assets::{Primitive, ensure_asset};
    use engine_scene::{MaterialAsset, SceneDocument};
    use std::fs;

    #[test]
    fn project_move_reopens_material_and_loads_all_texture_bytes_without_cache() {
        let root = std::env::temp_dir().join(format!("rve-move-{}", std::process::id()));
        for mode in ["single", "batch", "folder"] {
            let root = root.join(mode);
            fs::create_dir_all(root.join("Assets/Textutes/stone")).unwrap();
            fs::create_dir_all(root.join("Assets/scenes")).unwrap();
            fs::write(root.join("project.rveproject"),
                "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n").unwrap();
            fs::write(
                root.join("bootstrap.rves"),
                r#"project = "project.rveproject""#,
            )
            .unwrap();
            let project = crate::project::OpenProject::open(&root).unwrap();
            let mesh = ensure_asset(&project.assets_dir, Primitive::Cube).unwrap();
            let relative = ["diff", "disp", "nor_gl", "rough"]
                .map(|suffix| format!("Textutes/japanese_wooden_wall_{suffix}_4k.png"));
            let props = [
                "base_color_texture",
                "height_texture",
                "normal_texture",
                "roughness_texture",
            ];
            let mut material_text = String::from("[properties]\n");
            for (idx, (prop, path)) in props.into_iter().zip(&relative).enumerate() {
                let reference = if idx % 2 == 0 {
                    format!("/{path}")
                } else {
                    path.clone()
                };
                material_text.push_str(&format!("{prop} = {reference:?}\n"));
                image::RgbaImage::from_pixel(1, 1, image::Rgba([idx as u8 + 20, 12, 34, 255]))
                    .save(root.join("Assets").join(path))
                    .unwrap();
            }
            fs::write(root.join("Assets/Textutes/wall.rvemat"), material_text).unwrap();
            let scene_text = format!(
                "[[assets]]\npath = \"/{}\"\n[[assets]]\npath = \"/Textutes/wall.rvemat\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"cube\"\n[objects.mesh_renderer]\nmodel = \"/{}\"\nmaterials = [\"/Textutes/wall.rvemat\"]\n",
                mesh.as_str(),
                mesh.as_str()
            );
            fs::write(root.join("Assets/scenes/start.rvescene"), &scene_text).unwrap();
            let mut state = EditorState::new(None);
            state.scene = Some(
                crate::scene_edit::EditorScene::parse(
                    engine_files::VirtualPath::parse("scenes/start.rvescene").unwrap(),
                    &scene_text,
                    project.prefab_loader(),
                )
                .unwrap(),
            );
            state.project = Some(project);
            let mut inputs = relative.to_vec();
            inputs.push("Textutes/wall.rvemat".to_owned());
            let new_folder = match mode {
                "folder" => {
                    fs::create_dir_all(root.join("Assets/Destination")).unwrap();
                    move_assets(&mut state, &["Textutes".into()], "Destination");
                    "Destination/Textutes"
                }
                "single" => {
                    for input in &inputs {
                        move_assets(&mut state, std::slice::from_ref(input), "Textutes/stone");
                    }
                    "Textutes/stone"
                }
                _ => {
                    move_assets(&mut state, &inputs, "Textutes/stone");
                    "Textutes/stone"
                }
            };
            assert!(
                !state
                    .log
                    .entries()
                    .any(|entry| entry.level == crate::console::LogLevel::Error),
                "{:?}",
                state.log.entries().collect::<Vec<_>>()
            );
            let reopened = crate::project::OpenProject::open(&root).unwrap();
            let disk = SceneDocument::parse(
                "scenes/start.rvescene",
                &reopened.read_text("scenes/start.rvescene").unwrap(),
            )
            .unwrap();
            let new_material = format!("{new_folder}/wall.rvemat");
            let material_path = |document: &SceneDocument| {
                document
                    .objects
                    .iter()
                    .find(|o| o.id == "cube")
                    .unwrap()
                    .mesh_renderer
                    .as_ref()
                    .unwrap()
                    .materials[0]
                    .as_ref()
                    .unwrap()
                    .as_str()
                    .to_owned()
            };
            assert_eq!(material_path(&disk), new_material);
            assert_eq!(
                material_path(state.scene.as_ref().unwrap().document()),
                new_material
            );
            let disk_mat =
                MaterialAsset::parse(&new_material, &reopened.read_text(&new_material).unwrap())
                    .unwrap();
            for (idx, (key, old)) in props.into_iter().zip(&relative).enumerate() {
                let path = disk_mat.properties[key]
                    .as_str()
                    .unwrap()
                    .trim_start_matches('/');
                assert_eq!(
                    path,
                    format!("{new_folder}/{}", old.rsplit('/').next().unwrap())
                );
                assert!(!root.join("Assets").join(old).exists());
                assert_eq!(
                    reopened.assets.load_texture(path).unwrap().rgba,
                    [idx as u8 + 20, 12, 34, 255]
                );
            }
            fs::remove_dir_all(root).unwrap();
        }
    }
}
