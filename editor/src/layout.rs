//! Расположение панелей и их отображение через egui_dock.

use crate::state::EditorState;
use crate::ui;
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use std::collections::BTreeSet;

/// Панель редактора; каждая существует в одном экземпляре.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum Tab {
    Scene,
    /// Временная вкладка, открываемая только из ресурса.
    AssetViewer,
    Game,
    Hierarchy,
    Inspector,
    Project,
    Console,
    /// Подокно `.rveprefab` в `[[assets]]` сцены.
    SceneAssets,
    /// Подокно списка тяжёлых префабов `prefabs.rveprefabs` проекта.
    ProjectPrefabs,
    /// Подокно тегов и слоёв `[tags]` и `[layers]` в `project.rveproject`.
    ProjectSettings,
    Profiler,
    UiEditor,
    MaterialPreview,
    /// Окно пресетов геймпада `.rvepadpreset`.
    PadPresets,
    /// Окно генератора деревьев `.rvetree`.
    TreeEditor,
}

impl Tab {
    pub const ALL: [Self; 14] = [
        Self::Scene,
        Self::Game,
        Self::Hierarchy,
        Self::Inspector,
        Self::Project,
        Self::Console,
        Self::SceneAssets,
        Self::ProjectPrefabs,
        Self::ProjectSettings,
        Self::Profiler,
        Self::UiEditor,
        Self::MaterialPreview,
        Self::PadPresets,
        Self::TreeEditor,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Scene => "Scene",
            Self::AssetViewer => "Asset Viewer",
            Self::Game => "Game",
            Self::Hierarchy => "Hierarchy",
            Self::Inspector => "Inspector",
            Self::Project => "Project",
            Self::Console => "Console",
            Self::SceneAssets => "Scene Assets",
            Self::ProjectPrefabs => "Project Prefabs",
            Self::ProjectSettings => "Project Settings",
            Self::Profiler => "Profiler",
            Self::UiEditor => "UI Editor",
            Self::MaterialPreview => "Material Preview",
            Self::PadPresets => "Pad Presets",
            Self::TreeEditor => "Tree Generator",
        }
    }
}

/// Раскладка в стиле Unity: в центре Scene и Game, слева Hierarchy, справа Inspector, снизу Project и Console.
pub fn default_layout() -> DockState<Tab> {
    let mut dock = DockState::new(vec![Tab::Scene, Tab::Game]);
    let surface = dock.main_surface_mut();
    let [center, inspector] = surface.split_right(NodeIndex::root(), 0.758, vec![Tab::Inspector]);
    surface.split_below(inspector, 0.5, vec![Tab::MaterialPreview]);
    let [center, _hierarchy] = surface.split_left(center, 0.265, vec![Tab::Hierarchy]);
    surface.split_below(center, 0.68, vec![Tab::Project, Tab::Console]);
    dock
}

/// Открытые панели, отсутствующие в раскладке, возвращаются через меню Window.
pub fn is_open(dock: &DockState<Tab>, tab: Tab) -> bool {
    dock.iter_all_tabs().any(|(_, open)| *open == tab)
}

/// Показывает Tree Generator: закрытое окно открывается плавающим в центре `screen`, открытое
/// выходит на передний план.
pub fn open_tree_editor(dock: &mut DockState<Tab>, screen: egui::Rect) {
    if !is_open(dock, Tab::TreeEditor) {
        let size = egui::vec2(980.0, 680.0).min(screen.size() * 0.9);
        let surface = dock.add_window(vec![Tab::TreeEditor]);
        if let Some(window) = dock.get_window_state_mut(surface) {
            window
                .set_position(screen.center() - size * 0.5)
                .set_size(size);
        }
    }
    if let Some(path) = dock.find_tab(&Tab::TreeEditor) {
        dock.set_focused_node_and_surface(path.node_path());
        let _ = dock.set_active_tab(path);
    }
}

pub fn focus_asset(dock: &mut DockState<Tab>) {
    if !is_open(dock, Tab::AssetViewer) {
        if let Some(path) = dock
            .find_tab(&Tab::Scene)
            .or_else(|| dock.find_tab(&Tab::Game))
        {
            dock.set_focused_node_and_surface(path.node_path());
        }
        dock.push_to_focused_leaf(Tab::AssetViewer);
    }
    if let Some(path) = dock.find_tab(&Tab::AssetViewer) {
        let _ = dock.set_active_tab(path);
        dock.set_focused_node_and_surface(path.node_path());
    }
}

pub fn remove_asset(dock: &mut DockState<Tab>) {
    if let Some(path) = dock.find_tab(&Tab::AssetViewer) {
        dock.remove_tab(path);
    }
}

/// Pins belong to the user's layout, not to the project or scene. Only the tab set persists.
#[derive(Default)]
pub struct DockPins {
    pub tabs: BTreeSet<Tab>,
    // Responses and hit testing both refer to the last egui pass. Remember only actual
    // widget IDs, not hover coordinates (which move, clip and overlap in floating panes).
    header_ids: Vec<egui::Id>,
    locked_drag: Option<egui::Id>,
    menu: Option<(Tab, egui::Response)>,
}

/// Disable docking only for a drag whose source was a pinned tab. egui_dock starts a
/// move only while the source ID is dragged and draggable_tabs is true; gate *before* show.
/// Closing, clicking, resizing, and drags that started on a different tab stay native.
pub fn show_dock(ui: &mut egui::Ui, state: &mut EditorState, dock: &mut DockState<Tab>) {
    let mut style = Style::from_egui(ui.style().as_ref());
    ui::workspace_chrome::dock(ui, &mut style);
    if state.backdrop_dock_gaps {
        // This changes only the main window's shell, not the colors or opacity of panel content.
        style.separator.width = 5.0;
        style.separator.color_idle = egui::Color32::TRANSPARENT;
        // Docking feedback keeps its normal highlight, but must not expose the desktop
        // through whole panels when egui_dock fades the other surfaces during a drag.
        style.overlay.surface_fade_opacity = 1.0;
    }
    let pins = &mut state.dock_pins;
    pins.locked_drag = ui
        .ctx()
        .dragged_id()
        .filter(|id| pins.locked_drag == Some(*id) || pins.header_ids.contains(id));
    let locked_drag = pins.locked_drag.is_some();
    pins.header_ids.clear();
    DockArea::new(dock)
        .style(style)
        .tab_context_menus(false)
        .draggable_tabs(!locked_drag)
        .show_inside(ui, &mut EditorTabs { state });
    if let Some((tab, response)) = state.dock_pins.menu.take()
        && let Some(path) = dock.find_tab(&tab)
    {
        use ui::context_menu::Entry::*;
        enum Action {
            Pin,
            Eject,
            Close,
        }
        let pins = &mut state.dock_pins.tabs;
        let pinned = pins.contains(&tab);
        let action = ui::context_menu::show(&response, || {
            let mut entries = vec![Item(if pinned { "Unpin" } else { "Pin" }, Action::Pin)];
            if !pinned && (path.surface.is_main() || dock[path.surface].num_tabs() > 1) {
                entries.push(Item("Eject", Action::Eject));
            }
            entries.extend([Separator, Item("Close", Action::Close)]);
            entries
        });
        match action {
            Some(Action::Pin) => {
                if !pins.remove(&tab) {
                    pins.insert(tab);
                }
            }
            Some(Action::Eject) => {
                let rect = dock[path.node_path()].rect().unwrap_or(ui.max_rect());
                dock.detach_tab(
                    path,
                    egui::Rect::from_min_size(response.rect.left_bottom(), rect.size()),
                );
            }
            Some(Action::Close) => {
                dock.remove_tab(path);
            }
            None => {}
        }
    }
    if state.viewer.is_some() && !is_open(dock, Tab::AssetViewer) {
        state.action(crate::state::Action::CloseAsset);
    }
    if locked_drag {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
    // The X, a middle click, Close All and closing a floating surface share this cleanup.
    state.dock_pins.tabs.retain(|tab| is_open(dock, *tab));
}

pub struct EditorTabs<'a> {
    pub state: &'a mut EditorState,
}

impl TabViewer for EditorTabs<'_> {
    type Tab = Tab;

    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        if *tab == Tab::AssetViewer
            && let Some(viewer) = &self.state.viewer
        {
            let name = viewer.path.rsplit('/').next().unwrap_or(&viewer.path);
            let dirty = if self.state.viewer_dirty() { " *" } else { "" };
            return format!("{name}{dirty}").into();
        }
        let title = if *tab == Tab::PadPresets
            && self
                .state
                .pad_preset
                .as_ref()
                .is_some_and(crate::pad_preset_edit::PadPresetDocument::is_dirty)
        {
            "Pad Presets *"
        } else if *tab == Tab::Scene
            && self
                .state
                .main_scene()
                .is_some_and(|scene| scene.is_dirty())
        {
            "Scene*"
        } else if *tab == Tab::UiEditor
            && self
                .state
                .ui_document
                .as_ref()
                .is_some_and(crate::ui_editor::CanvasEditor::is_dirty)
        {
            "UI Editor *"
        } else if *tab == Tab::TreeEditor
            && self
                .state
                .tree_document
                .as_ref()
                .is_some_and(crate::tree_edit::TreeDocument::is_dirty)
        {
            "Tree Generator *"
        } else {
            tab.title()
        };
        if self.state.dock_pins.tabs.contains(tab) {
            // U+1F4CC is included in egui's bundled NotoEmoji; no system font needed.
            format!("📌 {title}").into()
        } else {
            title.into()
        }
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
        if *tab == Tab::Scene && response.clicked() && self.state.viewer.is_some() {
            self.state.action(crate::state::Action::CloseAsset);
        }
        if response.secondary_clicked() || egui::Popup::context_menu(response).is_open() {
            self.state.dock_pins.menu = Some((*tab, response.clone()));
        }
        if self.state.dock_pins.tabs.contains(tab) {
            self.state.dock_pins.header_ids.push(response.id);
            if response.hovered() {
                response.ctx.set_cursor_icon(egui::CursorIcon::Default);
            }
        }
        if *tab == Tab::Console && response.clicked() {
            ui::console::request_focus(&response.ctx);
        }
    }

    fn allowed_in_windows(&self, tab: &mut Tab) -> bool {
        !self.state.dock_pins.tabs.contains(tab)
    }

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::new(tab.title())
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::AssetViewer => ui::asset_viewer::show(ui, self.state),
            Tab::Scene | Tab::Game if self.state.viewer.is_some() => {
                if ui.button("← Back to Scene").clicked() {
                    self.state.action(crate::state::Action::CloseAsset);
                }
            }
            Tab::Scene => ui::scene_view::show(ui, self.state),
            Tab::Hierarchy if self.state.viewer.is_some() && !self.state.ui_authoring => {
                ui::asset_viewer::hierarchy(ui, self.state)
            }
            Tab::Inspector if self.state.viewer.is_some() && !self.state.ui_authoring => {
                ui::asset_viewer::inspector(ui, self.state)
            }
            Tab::MaterialPreview
                if self
                    .state
                    .viewer
                    .as_ref()
                    .is_some_and(|v| v.kind == engine_scene::AssetKind::Material) =>
            {
                ui.weak("Material open in Asset Viewer");
            }
            Tab::TreeEditor if self.state.viewing_tree() => {
                ui.weak("Tree open in Asset Viewer");
            }
            Tab::SceneAssets if self.state.asset_preview() => {
                ui.weak("Back to Scene to edit scene assets");
            }
            Tab::Game => ui::game_view::show(ui, self.state),
            Tab::Hierarchy if self.state.ui_authoring => {
                crate::ui_editor::show_hierarchy(ui, self.state)
            }
            Tab::Hierarchy => ui::hierarchy::show(ui, self.state),
            Tab::Inspector if self.state.ui_authoring => {
                crate::ui_editor::show_inspector(ui, self.state)
            }
            Tab::Inspector => ui::inspector::show(ui, self.state),
            Tab::Project => ui::project_panel::show(ui, self.state),
            Tab::Console => ui::console::show(ui, self.state),
            Tab::SceneAssets => ui::scene_assets::show(ui, self.state),
            Tab::ProjectPrefabs => ui::project_prefabs::show(ui, self.state),
            Tab::ProjectSettings => ui::project_tags::show(ui, self.state),
            Tab::Profiler => ui::profiler::show(ui, self.state),
            Tab::UiEditor => {
                self.state.ui_editor_rect = Some(ui.max_rect());
                crate::ui_editor::show(ui, self.state);
            }
            Tab::MaterialPreview => ui::material_preview::show(ui, self.state),
            Tab::PadPresets => ui::pad_presets::show(ui, self.state),
            Tab::TreeEditor => ui::tree_editor::show(ui, self.state),
        }
    }

    fn clear_background(&self, tab: &Tab) -> bool {
        // Scene and Game normally use the opaque swapchain clear beneath their contents.
        // Give them an opaque egui body when the editor's dock shell clears to transparent.
        self.state.backdrop_dock_gaps || !matches!(tab, Tab::Scene | Tab::Game)
    }

    /// Панели сами управляют прокруткой; изображение сцены занимает всю область.
    fn scroll_bars(&self, _tab: &Tab) -> [bool; 2] {
        [false, false]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_contains_every_panel_once() {
        let dock = default_layout();
        // Profiler открывается из меню вкладок и по умолчанию закрыт.
        for tab in Tab::ALL.into_iter().filter(|tab| *tab != Tab::Profiler) {
            let count = dock
                .iter_all_tabs()
                .filter(|(_, open)| **open == tab)
                .count();
            // Scene Assets, Project Prefabs, Project Settings, UI Editor, Pad Presets and Tree
            // Generator open from menus.
            let optional = matches!(
                tab,
                Tab::SceneAssets
                    | Tab::ProjectPrefabs
                    | Tab::ProjectSettings
                    | Tab::UiEditor
                    | Tab::PadPresets
                    | Tab::TreeEditor
            );
            let expected = usize::from(!optional);
            assert_eq!(count, expected, "{tab:?}");
        }
        assert!(!is_open(&dock, Tab::Profiler));
    }

    #[test]
    fn tree_editor_opens_as_a_floating_window_once() {
        let mut dock = default_layout();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        for _ in 0..2 {
            open_tree_editor(&mut dock, screen);
            let path = dock.find_tab(&Tab::TreeEditor).unwrap();
            assert!(!path.surface.is_main());
            let tabs = dock
                .iter_all_tabs()
                .filter(|(_, tab)| **tab == Tab::TreeEditor)
                .count();
            assert_eq!(tabs, 1);
            assert_eq!(
                dock.find_active_focused().map(|(_, tab)| *tab),
                Some(Tab::TreeEditor)
            );
        }
    }

    #[test]
    fn closed_panel_is_reported_and_can_be_reopened() {
        let mut dock = DockState::new(vec![Tab::Scene]);
        assert!(!is_open(&dock, Tab::Console));
        dock.push_to_first_leaf(Tab::Console);
        assert!(is_open(&dock, Tab::Console));
    }
}
