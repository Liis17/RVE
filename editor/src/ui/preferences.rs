//! Editor Settings: MCP, External Tools, Appearance, Cache, Libraries and About.

use super::workspace_chrome as chrome;
use crate::ide::{Ide, IdeSetting};
use crate::mcp::McpStatus;
use crate::project_cache::{CacheJob, CacheReport, PROJECT_CACHES, format_size};
use crate::settings::McpSettings;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PreferencesTab {
    #[default]
    Mcp,
    ExternalTools,
    Appearance,
    Cache,
    Libraries,
    About,
}

/// Состояние редактора, нужное вкладкам Cache и About.
pub struct PreferencesContext {
    pub project_root: Option<PathBuf>,
    /// Play, сборка или компиляция скриптов используют кеши: очистка недоступна.
    pub cache_locked: bool,
}

#[derive(Default)]
pub struct Preferences {
    open: bool,
    tab: PreferencesTab,
    draft: McpSettings,
    pending: Option<McpSettings>,
    error: Option<String>,
    /// Сохранённый выбор редактора кода и редакторы, найденные при открытии окна.
    ide: IdeSetting,
    detected_ides: Vec<Ide>,
    pending_ide: Option<IdeSetting>,
    appearance: crate::settings::AppearanceSettings,
    #[cfg(any(windows, test))]
    pub(crate) backdrop: crate::window_backdrop::Session,
    cache_job: Option<CacheJob>,
    clear: Option<(PathBuf, Vec<usize>)>,
    /// Отчёт и проект, к которому он относится.
    cache_report: Option<(PathBuf, CacheReport)>,
}

impl Preferences {
    pub fn clearing_previews(&self, root: &std::path::Path) -> bool {
        self.cache_job
            .as_ref()
            .is_some_and(|job| job.clearing_previews(root))
    }

    pub(super) fn start_cache_clear(&mut self, previews: &mut crate::previews::ProjectPreviews) {
        if let Some((root, indices)) = self.clear.take() {
            if indices
                .iter()
                .any(|&i| PROJECT_CACHES[i].dir == crate::project_cache::PREVIEW_DIR)
            {
                previews.clear();
            }
            self.cache_job = Some(CacheJob::start(root, indices));
        }
    }
    pub fn appearance(&self) -> crate::settings::AppearanceSettings {
        self.appearance
    }
    pub fn set_appearance(&mut self, appearance: crate::settings::AppearanceSettings) {
        self.appearance = appearance;
    }

    pub(crate) fn shows_dock_gaps(&self) -> bool {
        #[cfg(any(windows, test))]
        {
            self.backdrop.shows_dock_gaps()
        }
        #[cfg(not(any(windows, test)))]
        {
            false
        }
    }

    pub fn open(&mut self, settings: &McpSettings) {
        self.draft = settings.clone();
        self.error = None;
        self.detected_ides = crate::ide::detect();
        self.cache_report = None;
        self.open = true;
    }

    pub fn take_pending(&mut self) -> Option<McpSettings> {
        self.pending.take()
    }

    pub fn applied(&mut self, settings: &McpSettings) {
        self.draft = settings.clone();
    }

    /// Выбор редактора кода, изменённый во вкладке External Tools.
    pub fn take_pending_ide(&mut self) -> Option<IdeSetting> {
        self.pending_ide.take()
    }

    /// Текущий сохранённый выбор редактора кода.
    pub fn set_ide(&mut self, setting: IdeSetting) {
        self.ide = setting;
    }

    #[cfg(test)]
    pub fn set_detected_ides(&mut self, ides: Vec<Ide>) {
        self.detected_ides = ides;
    }

    #[cfg(test)]
    pub fn select_tab(&mut self, tab: PreferencesTab) {
        self.open = true;
        self.tab = tab;
    }
}

pub fn show(
    ctx: &egui::Context,
    preferences: &mut Preferences,
    status: &McpStatus,
    context: &PreferencesContext,
) {
    if !preferences.open {
        return;
    }
    let mut open = preferences.open;
    egui::Window::new("Editor Settings")
        .id(egui::Id::new("editor_preferences"))
        .default_size([520.0, 430.0])
        .min_size([280.0, 180.0])
        .constrain(true)
        .resizable(true)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_min_width(280.0);
            chrome::shelf(ui, |ui| {
                chrome::quiet_controls(ui);
                ui.horizontal_wrapped(|ui| {
                    for (tab, label) in [
                        (PreferencesTab::Mcp, "MCP"),
                        (PreferencesTab::ExternalTools, "External Tools"),
                        (PreferencesTab::Appearance, "Appearance"),
                        (PreferencesTab::Cache, "Cache"),
                        (PreferencesTab::Libraries, "Libraries"),
                        (PreferencesTab::About, "About"),
                    ] {
                        let response = ui.add(chrome::choice(label, preferences.tab == tab));
                        chrome::focus(ui, &response);
                        if response.clicked() {
                            preferences.tab = tab;
                        }
                    }
                });
            });
            ui.add_space(5.0);
            if preferences.tab == PreferencesTab::About {
                show_about(ui);
            } else if preferences.tab == PreferencesTab::Libraries {
                show_libraries(ui);
            } else {
                egui::ScrollArea::both()
                    .id_salt(("settings_body", preferences.tab as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match preferences.tab {
                        PreferencesTab::Mcp => show_mcp(ui, preferences, status),
                        PreferencesTab::ExternalTools => show_external_tools(ui, preferences),
                        PreferencesTab::Appearance => show_appearance(ui, preferences),
                        PreferencesTab::Cache => show_cache(ui, preferences, context),
                        PreferencesTab::Libraries | PreferencesTab::About => unreachable!(),
                    });
            }
        });
    preferences.open = open;
}

fn show_appearance(ui: &mut egui::Ui, preferences: &mut Preferences) {
    chrome::banner(
        ui,
        "Personalization",
        "Set colors and the frame of the active panel.",
    );
    chrome::section(ui, "Colors");
    let native = ui.visuals().selection.bg_fill;
    color_setting(
        ui,
        "Accent color",
        &mut preferences.appearance.accent_color,
        native,
    );
    color_setting(
        ui,
        "Active panel border color",
        &mut preferences.appearance.focus_border_color,
        super::ITEM_SELECTION,
    );
    ui.add(
        egui::Slider::new(
            &mut preferences.appearance.focus_border,
            crate::settings::FOCUS_BORDER_RANGE,
        )
        .step_by(0.5)
        .suffix(" px")
        .text("Active panel border"),
    );
    #[cfg(any(windows, test))]
    {
        ui.add_space(6.0);
        chrome::section(ui, "Window material");
        window_backdrop_setting(
            ui,
            &mut preferences.appearance.window_backdrop,
            preferences.backdrop,
        );
    }
}

#[cfg(any(windows, test))]
fn window_backdrop_setting(
    ui: &mut egui::Ui,
    mode: &mut crate::settings::WindowBackdrop,
    session: crate::window_backdrop::Session,
) {
    use crate::settings::WindowBackdrop;

    ui.horizontal_wrapped(|ui| {
        let label = ui.label("Window backdrop");
        egui::ComboBox::from_id_salt("window_backdrop")
            .selected_text(mode.label())
            .show_ui(ui, |ui| {
                for option in [
                    WindowBackdrop::Solid,
                    WindowBackdrop::Mica,
                    WindowBackdrop::Acrylic,
                ] {
                    ui.selectable_value(mode, option, option.label());
                }
            })
            .response
            .labelled_by(label.id);
    });
    ui.weak(session.description());
    if *mode != session.requested {
        ui.label("Restart the editor to apply this change.");
    }
}

fn color_setting(
    ui: &mut egui::Ui,
    title: &str,
    value: &mut Option<[u8; 3]>,
    default: egui::Color32,
) {
    ui.push_id(title, |ui| {
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(title);
            let mut color = value.unwrap_or([default.r(), default.g(), default.b()]);
            if ui
                .color_edit_button_srgb(&mut color)
                .labelled_by(label.id)
                .on_hover_text(title)
                .changed()
            {
                *value = Some(color);
            }
            if ui
                .add_enabled(value.is_some(), egui::Button::new("Reset"))
                .on_hover_text(format!("Reset {title}"))
                .clicked()
            {
                *value = None;
            }
        })
    });
}

fn ide_label(setting: &IdeSetting, detected: &[Ide]) -> String {
    match setting {
        IdeSetting::Auto => match detected.first() {
            Some(ide) => format!("Auto ({})", ide.name),
            None => "Auto (system default)".to_owned(),
        },
        IdeSetting::System => "System default".to_owned(),
        IdeSetting::Program(ide) => ide.name.clone(),
    }
}

fn show_external_tools(ui: &mut egui::Ui, preferences: &mut Preferences) {
    chrome::banner(
        ui,
        "Code Editor",
        "Opens Lua scripts, shaders and materials from Open in Editor.",
    );
    chrome::section(ui, "Editor application");
    let mut choice = preferences.ide.clone();
    egui::ComboBox::from_id_salt("preferences_ide")
        .width(ui.available_width().min(320.0))
        .selected_text(ide_label(&choice, &preferences.detected_ides))
        .show_ui(ui, |ui| {
            ui.selectable_value(
                &mut choice,
                IdeSetting::Auto,
                ide_label(&IdeSetting::Auto, &preferences.detected_ides),
            );
            for ide in &preferences.detected_ides {
                ui.selectable_value(&mut choice, IdeSetting::Program(ide.clone()), &ide.name);
            }
            ui.selectable_value(&mut choice, IdeSetting::System, "System default");
        });
    if let Some(ide) = choice.resolve(&preferences.detected_ides) {
        ui.label(ide.path.display().to_string());
    }
    if preferences.detected_ides.is_empty() {
        ui.label("No code editors found. Install Visual Studio Code or another editor.");
    }
    if choice != preferences.ide {
        preferences.ide = choice.clone();
        preferences.pending_ide = Some(choice);
    }
}

fn show_cache(ui: &mut egui::Ui, preferences: &mut Preferences, context: &PreferencesContext) {
    chrome::banner(
        ui,
        "Project Cache",
        "Inspect generated files and the space they use.",
    );
    let Some(root) = &context.project_root else {
        ui.label("Open a project to see its cache.");
        return;
    };
    ui.add(
        egui::Label::new(egui::RichText::new(root.join(".rve").display().to_string()).monospace())
            .wrap(),
    );
    if context.cache_locked {
        ui.label("Stop Play and wait for builds to finish to clear the cache.");
    }
    chrome::section(ui, "Disk usage");
    if let Some(job) = &preferences.cache_job
        && let Some(report) = job.poll()
    {
        let job_root = job.root.clone();
        preferences.cache_job = None;
        preferences.cache_report = Some((job_root, report));
    }
    let stale = preferences
        .cache_report
        .as_ref()
        .is_none_or(|(report_root, _)| report_root != root);
    if stale && preferences.cache_job.is_none() {
        preferences.cache_job = Some(CacheJob::start(root.clone(), Vec::new()));
    }
    let busy = preferences.cache_job.is_some();
    if busy {
        // Поток не будит UI: опрашиваем, пока подсчёт идёт.
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    let report = preferences
        .cache_report
        .as_ref()
        .filter(|(report_root, _)| report_root == root)
        .map(|(_, report)| report);
    if let Some(volume) = report.and_then(|report| report.volume.as_ref()) {
        show_volume(ui, volume);
    } else {
        ui.label(if busy {
            "Measuring project volume…"
        } else {
            "Project volume statistics are unavailable."
        });
    }
    ui.add_space(4.0);
    chrome::section(ui, "Managed caches");
    let can_clear = !busy && !context.cache_locked;
    let mut clear = None;
    egui::Grid::new("preferences_cache")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            for (index, cache) in PROJECT_CACHES.iter().enumerate() {
                ui.label(cache.label)
                    .on_hover_text(format!(".rve/{}", cache.dir));
                let size = report.and_then(|report| report.sizes.get(index).copied());
                ui.label(size.map_or_else(|| "…".to_owned(), format_size));
                if ui
                    .add_enabled(
                        can_clear && size.is_some_and(|size| size > 0),
                        egui::Button::new("Clear"),
                    )
                    .clicked()
                {
                    clear = Some(vec![index]);
                }
                ui.end_row();
            }
        });
    let total = report.map(|report| report.sizes.iter().sum::<u64>());
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!(
            "Total: {}",
            total.map_or_else(|| "…".to_owned(), format_size)
        ));
        if ui
            .add_enabled(
                can_clear && total.is_some_and(|total| total > 0),
                egui::Button::new("Clear All"),
            )
            .clicked()
        {
            clear = Some((0..PROJECT_CACHES.len()).collect());
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Refresh"))
            .clicked()
        {
            preferences.cache_job = Some(CacheJob::start(root.clone(), Vec::new()));
        }
    });
    if !context.cache_locked {
        ui.label("Previews rebuild on project open or asset changes. Other caches rebuild on the next build.");
    }
    if let Some(error) = report.and_then(|report| report.error.as_deref()) {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    if let Some(indices) = clear {
        preferences.clear = Some((root.clone(), indices));
    }
}

fn show_volume(ui: &mut egui::Ui, volume: &crate::project_cache::VolumeReport) {
    const COLORS: [egui::Color32; 4] = [
        egui::Color32::from_rgb(92, 151, 213),
        egui::Color32::from_rgb(200, 134, 74),
        egui::Color32::from_rgb(144, 115, 154),
        egui::Color32::from_rgb(88, 127, 98),
    ];
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), 13.0),
        egui::Sense::hover(),
    );
    let mut left = rect.left();
    let fractions = volume.segments();
    for (bytes, color) in fractions.into_iter().zip(COLORS) {
        let part = bytes as f64 / volume.total.max(1) as f64;
        let right = left + rect.width() * part as f32;
        if right > left {
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(left, rect.top()),
                    egui::pos2(right, rect.bottom()),
                ),
                0.0,
                color,
            );
        }
        left = right;
    }
    let labels = [
        "Project without cache",
        "Cache on this volume",
        "Other used (estimated)",
        "Free",
    ];
    let real_sizes = [
        volume.project_without_cache,
        volume.cache_on_volume,
        fractions[2],
        fractions[3],
    ];
    for (((label, real), shown), color) in labels
        .into_iter()
        .zip(real_sizes)
        .zip(fractions)
        .zip(COLORS)
    {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(color, "■");
            ui.label(format!(
                "{label}: {} ({:.1}%)",
                format_size(real),
                100.0 * shown as f64 / volume.total.max(1) as f64
            ));
        });
    }
    ui.label(format!(
        "Project including cache on this volume: {} · Volume capacity: {}",
        format_size(
            volume
                .project_without_cache
                .saturating_add(volume.cache_on_volume)
        ),
        format_size(volume.total)
    ));
    ui.small("Project and cache are logical file sizes; the bar is an estimate, not allocated disk blocks.");
    if volume.partial {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "Some project files could not be read; sizes are partial.",
        );
    }
}

/// Версии редактора, SDK, ABI скриптов и крейтов движка в сборке редактора.
pub fn engine_versions() -> Vec<(&'static str, String)> {
    let mut versions = vec![
        ("rve-editor", crate::VERSION.to_owned()),
        ("rve-sdk", rve_sdk::VERSION.to_owned()),
        (
            "Script ABI",
            format!(
                "{} (supports {}–{})",
                rve_sdk::abi::RVE_SCRIPT_ABI_VERSION,
                rve_sdk::abi::RVE_SCRIPT_ABI_MIN_VERSION,
                rve_sdk::abi::RVE_SCRIPT_ABI_VERSION
            ),
        ),
    ];
    versions.extend(
        [
            ("engine-core", engine_core::VERSION),
            ("engine-window", engine_window::VERSION),
            ("engine-render", engine_render::VERSION),
            ("engine-platform", engine_platform::VERSION),
            ("engine-scene", engine_scene::VERSION),
            ("engine-scene-render", engine_scene_render::VERSION),
            ("engine-assets", engine_assets::VERSION),
            ("engine-resources", engine_resources::VERSION),
            ("engine-project", engine_project::VERSION),
            ("engine-script", engine_script::VERSION),
            ("engine-physics", engine_physics::VERSION),
            ("engine-animation", engine_animation::VERSION),
            ("engine-audio", engine_audio::VERSION),
            ("engine-input", engine_input::VERSION),
            ("engine-nav", engine_nav::VERSION),
            ("engine-nav-scene", engine_nav_scene::VERSION),
            ("engine-network", engine_network::VERSION),
            ("engine-gui", engine_gui::VERSION),
            ("engine-ui", engine_ui::VERSION),
            ("engine-console", engine_console::VERSION),
            ("engine-mcp", engine_mcp::VERSION),
            ("rve-play-ipc", rve_play_ipc::VERSION),
        ]
        .map(|(name, version)| (name, version.to_owned())),
    );
    versions
}

fn show_about(ui: &mut egui::Ui) {
    chrome::banner(
        ui,
        format!("RVE Editor {}", crate::VERSION),
        format!(
            "Platform: {} {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    let versions = engine_versions();
    ui.horizontal(|ui| {
        chrome::quiet_controls(ui);
        let response = ui.add(chrome::action("Copy versions"));
        chrome::focus(ui, &response);
        if response.clicked() {
            let text = versions
                .iter()
                .map(|(name, version)| format!("{name} {version}"))
                .collect::<Vec<_>>()
                .join("\n");
            ui.ctx().copy_text(text);
        }
    });
    chrome::section(ui, "Component versions");
    version_list(ui, "preferences_versions_scroll", |ui| {
        version_rows(ui, versions)
    });
}

type Versions = &'static [(&'static str, &'static str)];
const LIBRARIES: (Versions, Versions) = include!(concat!(env!("OUT_DIR"), "/library_versions.rs"));

fn show_libraries(ui: &mut egui::Ui) {
    chrome::banner(
        ui,
        "Libraries",
        "Workspace versions include build tools and dependencies for other platforms.",
    );
    version_list(ui, "preferences_libraries_scroll", |ui| {
        chrome::section(ui, "Steam");
        version_rows(
            ui,
            [
                ("Steam Input interface", "ISteamInput006"),
                (
                    "steamworks-sys (SDK package)",
                    include_str!("../../../engine/engine-input/steamworks-sys.version").trim(),
                ),
                ("Steam Audio SDK required", "4.8.1"),
            ],
        );
        chrome::section(ui, "RVE workspace");
        version_rows(ui, LIBRARIES.0.iter().copied());
        chrome::section(ui, "SDL3 and direct dependencies");
        version_rows(ui, LIBRARIES.1.iter().copied());
    });
}

fn version_list(
    ui: &mut egui::Ui,
    id: &'static str,
    rows: impl FnOnce(&mut egui::Ui),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    // A non-floating scrollbar reserves its column; long ABI text cannot paint beneath it.
    ui.scope(|ui| {
        ui.spacing_mut().scroll.floating = false;
        ui.spacing_mut().interact_size.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink([false, false])
            .show(ui, rows)
    })
    .inner
}

fn version_rows(
    ui: &mut egui::Ui,
    versions: impl IntoIterator<Item = (&'static str, impl Into<String>)>,
) {
    let gap = ui.spacing().item_spacing.x;
    let width = ui.available_width();
    let first = (width * 0.45).clamp(48.0, 205.0);
    let second = (width - first - gap).max(35.0);
    let painter = ui.painter().clone();
    let row_fill = chrome::Surfaces::new(ui).card;
    for (index, (name, version)) in versions.into_iter().enumerate() {
        let backing = (index % 2 == 0).then(|| painter.add(egui::Shape::Noop));
        let row = ui.horizontal(|ui| {
            let label = egui::Label::new(name).wrap();
            ui.add_sized([first, 0.0], label);
            ui.add_sized(
                [second, 0.0],
                egui::Label::new(egui::RichText::new(version).monospace()).wrap(),
            );
        });
        if let Some(backing) = backing {
            painter.set(
                backing,
                egui::Shape::rect_filled(row.response.rect, 4, row_fill),
            );
        }
    }
}

fn show_mcp(ui: &mut egui::Ui, preferences: &mut Preferences, status: &McpStatus) {
    let ctx = ui.ctx().clone();
    let ctx = &ctx;
    chrome::banner(ui, "MCP Server", "Connect a local tool to this editor.");
    chrome::section(ui, "Connection");
    ui.checkbox(&mut preferences.draft.enabled, "Enable local MCP server");
    ui.horizontal(|ui| {
        ui.label("Port");
        ui.add(egui::DragValue::new(&mut preferences.draft.port).range(1024..=u16::MAX));
    });
    ui.label(format!("Status: {}", status.label()));

    ui.horizontal(|ui| {
        ui.label("Bearer token");
        ui.add_sized(
            [ui.available_width() - 110.0, 24.0],
            egui::TextEdit::singleline(&mut preferences.draft.token)
                .password(true)
                .hint_text(if preferences.draft.token_hash.is_empty() {
                    "not set"
                } else {
                    "stored as hash"
                }),
        );
        if ui
            .add_enabled(preferences.draft.token_known(), egui::Button::new("Copy"))
            .clicked()
        {
            ctx.copy_text(preferences.draft.token.clone());
        }
    });
    if !preferences.draft.token_known() && !preferences.draft.token_hash.is_empty() {
        ui.label(
            "Only a hash of the token is stored. Connected clients keep working; \
             press Regenerate to get a new token for another client.",
        );
    } else if preferences.draft.token_known() {
        ui.label("The token is shown only until the editor restarts; copy it now.");
    }
    ui.horizontal(|ui| {
        if ui.button("Regenerate").clicked()
            && let Err(error) = preferences.draft.regenerate_token()
        {
            preferences.error = Some(error);
        }
        if ui
            .add_enabled(
                preferences.draft.token_known(),
                egui::Button::new("Copy connection command"),
            )
            .clicked()
        {
            ctx.copy_text(connection_command(&preferences.draft));
        }
    });

    ui.add_space(4.0);
    chrome::section(ui, "Permissions");
    ui.checkbox(&mut preferences.draft.permissions.edit_scene, "Edit scene");
    ui.checkbox(&mut preferences.draft.permissions.assets, "Write assets");
    if preferences.draft.permissions.assets {
        ui.colored_label(
            chrome::readable_ink(ui.visuals().warn_fg_color, ui.visuals().panel_fill),
            "Copies external files into the project; open_project can open any directory with project.rveproject.",
        );
    }
    ui.checkbox(&mut preferences.draft.permissions.play, "Control Play");
    ui.checkbox(&mut preferences.draft.permissions.build, "Build");
    if preferences.draft.permissions.build {
        ui.colored_label(
            chrome::readable_ink(ui.visuals().warn_fg_color, ui.visuals().panel_fill),
            "Runs cargo for heavy scripts and writes player builds to any output_dir, even outside the project.",
        );
    }

    if let Some(error) = &preferences.error {
        ui.colored_label(
            chrome::readable_ink(ui.visuals().error_fg_color, ui.visuals().panel_fill),
            error,
        );
    }
    if ui.button("Apply").clicked() {
        if preferences.draft.port < 1024 {
            preferences.error = Some("Port must be between 1024 and 65535".to_owned());
        } else {
            preferences.pending = Some(preferences.draft.clone());
            preferences.error = None;
        }
    }
}

fn connection_command(settings: &McpSettings) -> String {
    format!(
        "claude mcp add --transport http rve-editor http://127.0.0.1:{}/mcp --header \"Authorization: Bearer {}\"",
        settings.port, settings.token
    )
}

#[cfg(test)]
mod about_layout_tests {
    use super::*;

    #[test]
    fn libraries_include_workspace_and_resolved_external_versions() {
        let (rve, external) = LIBRARIES;
        for (name, version) in engine_versions() {
            if name != "Script ABI" {
                assert!(rve.contains(&(name, version.as_str())), "{name} {version}");
            }
        }
        assert!(external.iter().any(|(name, _)| *name == "egui"));
        let version = |name| external.iter().find(|row| row.0 == name).unwrap().1;
        assert_eq!(
            version("sdl3-sys").split_once("+SDL-").unwrap().1,
            version("SDL3")
        );
        assert!(!external.iter().any(|(name, _)| name.starts_with("engine-")));
    }

    #[test]
    fn switching_settings_tabs_keeps_window_size() {
        let ctx = egui::Context::default();
        let mut preferences = Preferences::default();
        let status = McpStatus::default();
        let context = PreferencesContext {
            project_root: None,
            cache_locked: false,
        };
        let mut sizes = Vec::new();
        for tab in [
            PreferencesTab::About,
            PreferencesTab::Libraries,
            PreferencesTab::Appearance,
            PreferencesTab::Cache,
            PreferencesTab::Mcp,
            PreferencesTab::About,
        ] {
            preferences.select_tab(tab);
            for _ in 0..5 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024.0, 740.0),
                        )),
                        ..Default::default()
                    },
                    |ui| show(ui.ctx(), &mut preferences, &status, &context),
                );
                output.textures_delta.clear();
            }
            sizes.push(
                ctx.memory(|memory| memory.area_rect(egui::Id::new("editor_preferences")))
                    .unwrap()
                    .size(),
            );
        }
        assert!(
            sizes.iter().all(|size| (*size - sizes[0]).length() < 2.0),
            "{sizes:?}"
        );
    }

    #[test]
    fn about_list_fills_narrow_and_wide_viewports_and_scrolls_only_when_needed() {
        for [width, height] in [[320.0, 185.0], [800.0, 660.0]] {
            let ctx = egui::Context::default();
            let mut measured = Vec::new();
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let outer = ui.available_rect_before_wrap();
                            let report =
                                version_list(ui, "about", |ui| version_rows(ui, engine_versions()));
                            measured.push((outer, report.inner_rect, report.content_size));
                        });
                    },
                );
                output.textures_delta.clear();
            }
            let (outer, inner, content) = measured.last().unwrap();
            assert!(outer.max.x - inner.max.x < 30.0, "{outer:?} {inner:?}");
            assert!(
                (outer.max.y - inner.max.y).abs() < 2.0,
                "{outer:?} {inner:?}"
            );
            assert!(content.x <= inner.width() + 2.0, "{content:?} {inner:?}");
            assert_eq!(content.y > inner.height(), height < 300.0);
        }
    }
}
