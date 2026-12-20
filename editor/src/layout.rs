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
}

impl Tab {
    pub const ALL: [Self; 13] = [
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
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Scene => "Scene",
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

/// Pins belong to the user's layout, not to the project or scene. Only the tab set persists.
#[derive(Default)]
pub struct DockPins {
    pub tabs: BTreeSet<Tab>,
    // Responses and hit testing both refer to the last egui pass. Remember only actual
    // widget IDs, not hover coordinates (which move, clip and overlap in floating panes).
    header_ids: Vec<egui::Id>,
    locked_drag: Option<egui::Id>,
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
        .draggable_tabs(!locked_drag)
        .show_inside(ui, &mut EditorTabs { state });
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
                .scene
                .as_ref()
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

    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Tab, _: egui_dock::NodePath) {
        let pins = &mut self.state.dock_pins.tabs;
        let pinned = pins.contains(tab);
        if ui
            .add(
                self.state
                    .icons
                    .button(ui, "pin", if pinned { "Unpin" } else { "Pin" }),
            )
            .clicked()
        {
            if pinned {
                pins.remove(tab);
            } else {
                pins.insert(*tab);
            }
            ui.close();
        }
    }

    fn on_tab_button(&mut self, tab: &mut Tab, response: &egui::Response) {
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
            Tab::Scene => ui::scene_view::show(ui, self.state),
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
            // Scene Assets, Project Prefabs, Project Settings, UI Editor and Pad Presets open
            // from menus.
            let optional = matches!(
                tab,
                Tab::SceneAssets
                    | Tab::ProjectPrefabs
                    | Tab::ProjectSettings
                    | Tab::UiEditor
                    | Tab::PadPresets
            );
            let expected = usize::from(!optional);
            assert_eq!(count, expected, "{tab:?}");
        }
        assert!(!is_open(&dock, Tab::Profiler));
    }

    #[test]
    fn closed_panel_is_reported_and_can_be_reopened() {
        let mut dock = DockState::new(vec![Tab::Scene]);
        assert!(!is_open(&dock, Tab::Console));
        dock.push_to_first_leaf(Tab::Console);
        assert!(is_open(&dock, Tab::Console));
    }
}
