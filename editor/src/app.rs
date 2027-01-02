//! Приложение редактора: окно, цикл кадра egui + renderer и выполнение действий.

mod asset_viewer;
mod terrain_save;
mod terrain_watch;
use terrain_save::{AfterSave, PendingSave};

use crate::acoustic_bake::{AcousticBakeManager, AcousticBakeStatus};
use crate::asset_watch::{AssetChanges, AssetWatcher, ChangeBatch};
use crate::autosave::{AUTOSAVE_INTERVAL, AutosaveStore, autosave_due};
use crate::clipboard::SystemClipboard;
use crate::console::LogLevel;
use crate::layout::Tab;
use crate::mcp::{McpHost, capture};
use crate::play::{PlayPrefabs, PlayScene, PlaySession, editor_gamepads, gamepad_tuning};
use crate::play_cursor;
use crate::play_process::{self, PlayEvent, PlayProcess, PlayerLaunch, Waker};
use crate::project::OpenProject;
use crate::project_prefabs::{ProjectPrefabs, play_catalog};
use crate::scene_edit::EditorScene;
use crate::settings::{SettingsStore, UserSettings};
use crate::state::{Action, EditorState, RecoveryCopy, RecoveryPrompt, UnsavedPrompt, ViewCommand};
use crate::ui;
use crate::ui::game_view;
use crate::ui::preferences::Preferences;
use crate::ui::scene_view::object_sphere;
use crate::viewport::camera::View;
use crate::viewport::render::thumbnail::ThumbnailRenderer;
use crate::viewport::render::{Panel, SceneRenderer, ViewScene};
use egui_dock::DockState;
use engine_console::{
    CommandCatalog, ConsoleBuffer, ConsoleLevel, ConsoleLine, install_logger, parse_command_line,
};
use engine_files::VirtualPath;
use engine_project::BootstrapReflexMode;
use engine_render::{
    CaptureTicket, CapturedImage, DebugView, DirectionalLight, FogVolume, Frame, FrameCamera,
    FrameStatus, LatencyHandle, LatencyMarker, LowLatencyMode, RenderError, Renderer,
    RendererConfig, UiImage, UiPrimitive, ViewSettings, ViewportId,
};
use engine_scene::{CameraSettings, World};
use engine_script::ScriptLibrary;
use engine_script::UiTick;
use engine_ui::console::ConsoleOverlay;
use engine_ui::render::{ConvertedMesh, UiBridge};
use engine_window::{Key, MouseButton, Window, WindowEvent, WindowHandler, WindowProxy};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use winit::event::ElementState;
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

/// Цвет окна за панелями; всё окно закрыто UI, поэтому заметен только при первом кадре.
const WINDOW_CLEAR: [f32; 4] = [0.02, 0.02, 0.025, 1.0];
/// Как часто проверять готовность фоновых превью и моделей.
const PREVIEW_POLL: Duration = Duration::from_millis(30);
/// Как часто забирать вывод идущей сборки.
const BUILD_POLL: Duration = Duration::from_millis(50);
/// Как часто дренировать очередь геймпадов вне Play: без этого события копятся до следующего Play.
const IDLE_GAMEPAD_POLL: Duration = Duration::from_secs(1);
/// Шаг опроса геймпадов вне Play, пока играет тест пресета: время пресета идёт в опросе.
const PAD_TEST_POLL: Duration = Duration::from_millis(16);
/// Как часто забирать готовый захват `capture_view`, пока задача активна.
const CAPTURE_POLL: Duration = Duration::from_millis(16);

fn player_save_path(project_root: &Path) -> PathBuf {
    project_root
        .join(".rve")
        .join("playersave")
        .join("save.toml")
}

/// Схема сохранений Play из `[save]` проекта; Lua-мигратор читается как ресурс проекта.
fn play_save_schema(
    settings: &engine_project::SaveSettings,
    read_text: impl Fn(&str) -> Result<String, String>,
) -> Result<engine_script::SaveSchema, String> {
    let lua_migration = match settings.migration_path() {
        Some(path) => Some(engine_script::LuaSaveMigration {
            source: read_text(&format!("/{path}"))?,
            path: path.as_str().to_owned(),
        }),
        None => None,
    };
    Ok(engine_script::SaveSchema {
        version: settings.version,
        lua_migration,
    })
}

fn load_project_starting_scene(project: &OpenProject) -> Result<EditorScene, String> {
    let starting_scene = project
        .settings
        .starting_scene()
        .ok_or_else(|| "В проекте не указана стартовая сцена".to_owned())?;
    project.read_text(starting_scene).and_then(|text| {
        let path = VirtualPath::parse(starting_scene).map_err(|error| error.to_string())?;
        let mut scene = EditorScene::parse(path, &text, project.prefab_loader())?;
        scene.load_terrains(project.assets_dir.root())?;
        Ok(scene)
    })
}

fn open_scene_for_play(scene: Option<&EditorScene>) -> Option<&EditorScene> {
    scene.filter(|scene| !scene.document().is_prefab())
}

/// Play показывает сплешскрины, только когда открыта стартовая сцена проекта и включён
/// `show_in_start_scene`; другие сцены и запуск без открытой сцены идут без них.
fn play_shows_splash(
    settings: &engine_project::ProjectSettings,
    open: Option<&EditorScene>,
) -> bool {
    settings.splash.is_active()
        && settings.splash.show_in_start_scene
        && open
            .filter(|scene| !scene.document().is_prefab())
            .and_then(EditorScene::path)
            .zip(settings.starting_scene())
            .is_some_and(|(path, start)| {
                VirtualPath::parse(start).is_ok_and(|start| &start == path)
            })
}

enum PlaySceneSource<'a> {
    Open(&'a EditorScene),
    ProjectStart(Box<EditorScene>),
}

impl PlaySceneSource<'_> {
    fn scene(&self) -> &EditorScene {
        match self {
            Self::Open(scene) => scene,
            Self::ProjectStart(scene) => scene,
        }
    }
}

fn select_play_scene<'a>(
    project: &OpenProject,
    scene: Option<&'a EditorScene>,
) -> Result<PlaySceneSource<'a>, String> {
    match open_scene_for_play(scene) {
        Some(scene) => Ok(PlaySceneSource::Open(scene)),
        None => load_project_starting_scene(project)
            .map(Box::new)
            .map(PlaySceneSource::ProjectStart),
    }
}

/// Включённые сцены проекта: только они принимаются `rve.scene.load` в Play.
fn enabled_scene_paths(project: &OpenProject) -> Vec<String> {
    project
        .settings
        .scenes
        .iter()
        .filter(|scene| scene.enabled)
        .map(|scene| scene.path.clone())
        .collect()
}

/// Готовит сцену для `rve.scene.load` из файлов проекта. Документ редактора не читается как
/// цель записи: сцена собирается отдельно и попадает только в сессию Play.
fn prepare_play_scene(
    project: &OpenProject,
    edited_prefabs: Option<&ProjectPrefabs>,
    path: &str,
) -> Result<(PlayScene, Vec<String>), String> {
    let text = project.read_text(path)?;
    let virtual_path = VirtualPath::parse(path).map_err(|error| error.to_string())?;
    let mut editor_scene = EditorScene::parse(virtual_path, &text, project.prefab_loader())?;
    let (mut prefabs, mut warnings) = load_play_prefabs(project, edited_prefabs, &editor_scene)?;
    let mut world = World::from_document(editor_scene.view()).map_err(|error| error.to_string())?;
    project.apply_camera_settings(&mut world)?;
    project.apply_physics_materials(&mut world)?;
    warnings.extend(editor_scene.load_terrains(project.assets_dir.root())?);
    prefabs.prepare_terrain_physics(&world, editor_scene.terrains())?;
    prefabs.prepare_ui(&world, &project.assets)?;
    let mut scene = PlayScene::prepare(
        path,
        world,
        prefabs,
        |label| project.read_text(label),
        &project.assets,
    )?;
    if let Err(warning) = scene.load_navigation(&project.resource_handle(), editor_scene.terrains())
    {
        warnings.push(warning);
    }
    scene.set_render_scene(editor_scene);
    Ok((scene, warnings))
}

fn load_play_prefabs(
    project: &OpenProject,
    edited_prefabs: Option<&ProjectPrefabs>,
    editor_scene: &EditorScene,
) -> Result<(PlayPrefabs, Vec<String>), String> {
    let heavy = play_catalog(&project.root, edited_prefabs)?;
    let (prefabs, warnings) = PlayPrefabs::load(
        editor_scene.view(),
        &mut |label| project.read_text(label),
        editor_scene.instanced_prefabs(),
        &heavy,
    );
    Ok((prefabs.with_resources(project.resource_handle()), warnings))
}

/// Выполняет запросы окна и диалогов скриптов Play. Диалог открывается синхронно, как другие
/// диалоги редактора; окно редактора скрипты не переключают и не снимают.
fn apply_play_platform_requests(
    state: &mut EditorState,
    mut open_dialog: impl FnMut(&engine_script::FileDialogRequest) -> Vec<std::path::PathBuf>,
) {
    let Some(play) = state.play.as_mut() else {
        return;
    };
    for request in play.take_platform_requests() {
        match request {
            engine_script::PlatformRequest::FileDialog { id, request } => {
                let paths = open_dialog(&request);
                play.complete_file_dialog(id, paths);
            }
            engine_script::PlatformRequest::SetFullscreen(_) => state.log.push(
                LogLevel::Warn,
                "полноэкранный режим скриптов недоступен в Play редактора".to_owned(),
            ),
            engine_script::PlatformRequest::Screenshot(_) => state.log.push(
                LogLevel::Warn,
                "скриншот окна скриптов недоступен в Play редактора".to_owned(),
            ),
        }
    }
}

/// Системный диалог файлов для скриптов Play.
fn run_play_file_dialog(request: &engine_script::FileDialogRequest) -> Vec<std::path::PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(title) = &request.title {
        dialog = dialog.set_title(title);
    }
    if let Some(directory) = &request.directory {
        dialog = dialog.set_directory(directory);
    }
    if let Some(file_name) = &request.file_name {
        dialog = dialog.set_file_name(file_name);
    }
    for filter in &request.filters {
        dialog = dialog.add_filter(&filter.name, &filter.extensions);
    }
    let single = |path: Option<std::path::PathBuf>| path.into_iter().collect();
    match request.kind {
        engine_script::FileDialogKind::OpenFile => single(dialog.pick_file()),
        engine_script::FileDialogKind::OpenFiles => dialog.pick_files().unwrap_or_default(),
        engine_script::FileDialogKind::SaveFile => single(dialog.save_file()),
        engine_script::FileDialogKind::PickFolder => single(dialog.pick_folder()),
    }
}

/// Выполняет запрос `rve.scene.load`, принятый в Play. Ошибка подготовки или замены не меняет
/// сессию; текущая сцена продолжает работать.
fn apply_play_scene_request(state: &mut EditorState) {
    let Some(play) = state.play.as_mut() else {
        return;
    };
    let Some(path) = play.take_scene_request() else {
        return;
    };
    let result = match state.project.as_ref() {
        Some(project) => prepare_play_scene(project, state.project_prefabs.as_ref(), &path)
            .and_then(|(scene, warnings)| {
                for warning in warnings {
                    state.log.push(LogLevel::Warn, warning);
                }
                play.replace_scene(scene)
            }),
        None => Err("проект не открыт".to_owned()),
    };
    if let Err(error) = result {
        play.report_scene_failure(&path, &error);
    }
}

pub struct EditorApp {
    state: EditorState,
    acoustic_bake: AcousticBakeManager,
    terrain_clock: Instant,
    control_click: bool,
    /// Окно в фокусе по событиям winit; без фокуса Play не захватывает курсор.
    window_focused: bool,
    /// Модификаторы из `ModifiersChanged`: numpad-команды Scene различаются по Ctrl.
    modifiers: ModifiersState,
    dock: DockState<Tab>,
    /// Файл настроек пользователя; `None`, если каталог настроек ОС неизвестен.
    settings: Option<SettingsStore>,
    user_settings: UserSettings,
    preferences: Preferences,
    #[cfg(windows)]
    native_backdrop: Option<crate::window_backdrop::AppliedBackdrop>,
    mcp_host: McpHost,
    terrain_writer: Option<PendingSave>,
    terrain_watch: terrain_watch::Watch,
    mcp_save_call: Option<Arc<engine_mcp::ToolCall>>,
    mcp_cli_enabled: bool,
    stored_mcp_enabled: bool,
    initial_project: Option<PathBuf>,
    gpu: Option<GpuState>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    native_drag: crate::file_drag::NativeDrag,
    console_overlay: ConsoleOverlay,
    bridge: UiBridge,
    engine_log: Arc<Mutex<ConsoleBuffer>>,
    repaint_at: Option<Instant>,
    /// Режим NVIDIA Reflex из bootstrap проекта; применяется при создании renderer.
    reflex: Option<BootstrapReflexMode>,
    /// Reflex-handle renderer; `None`, если Reflex выключен или не поддержан.
    latency: Option<LatencyHandle>,
    /// Счётчик кадров редактора: id маркеров Reflex и `set_latency_frame`.
    latency_frame: u64,
    /// Перерисовка непрерывна (Play или превью): только тогда кадр ждёт разрешения Reflex.
    continuous_redraw: bool,
    /// Ревизия сцены в последней копии автосохранения и время записи.
    autosaved_revision: Option<u64>,
    last_autosave: Instant,
    /// Предупреждения последней записи копии; одинаковые не выводятся в Console повторно.
    autosave_warnings: Vec<String>,
    exit: bool,
    pub exit_code: u8,
    window_title: String,
    window: Option<Arc<Window>>,
    proxy: Option<WindowProxy>,
    asset_watcher: Option<AssetWatcher>,
    asset_changes: ChangeBatch,
    pipeline_cache_path: Option<PathBuf>,
    pipeline_cache: Vec<u8>,
}

fn preview_drawable(window: &Window) -> bool {
    let size = window.inner_size();
    size.width > 0 && size.height > 0 && window.is_minimized() != Some(true)
}

fn route_captures<K: PartialEq, V>(
    results: &mut Vec<(K, V)>,
    thumbnail: Option<K>,
    mcp: Option<K>,
) -> Option<V> {
    let image = take_ticket(results, thumbnail);
    // A freed viewport can report a late failure after its ticket was cancelled.
    results.retain(|(ticket, _)| Some(ticket) == mcp.as_ref());
    image
}

fn take_ticket<K: PartialEq, V>(results: &mut Vec<(K, V)>, ticket: Option<K>) -> Option<V> {
    let ticket = ticket?;
    let index = results.iter().position(|(key, _)| *key == ticket)?;
    Some(results.swap_remove(index).1)
}

struct GpuState {
    thumbnail: ThumbnailRenderer,
    captures: Vec<(CaptureTicket, Result<CapturedImage, RenderError>)>,
    renderer: Renderer,
    scene: SceneRenderer,
    game_ui: engine_ui::game::GameUi<String>,
}

impl EditorApp {
    #[cfg(test)]
    pub(crate) fn new_for_mcp_tests_with_state(state: EditorState) -> Self {
        let user_settings = UserSettings::default();
        Self {
            state,
            acoustic_bake: AcousticBakeManager::default(),
            terrain_clock: Instant::now(),
            control_click: false,
            window_focused: false,
            modifiers: ModifiersState::empty(),
            dock: user_settings.layout_or_default(),
            settings: None,
            user_settings,
            preferences: Preferences::default(),
            #[cfg(windows)]
            native_backdrop: None,
            mcp_host: McpHost::default(),
            terrain_writer: None,
            terrain_watch: Default::default(),
            mcp_save_call: None,
            mcp_cli_enabled: false,
            stored_mcp_enabled: false,
            initial_project: None,
            gpu: None,
            egui_ctx: ui::editor_context(),
            egui_state: None,
            native_drag: Default::default(),
            console_overlay: ConsoleOverlay::default(),
            bridge: UiBridge::default(),
            engine_log: Arc::new(Mutex::new(ConsoleBuffer::default())),
            repaint_at: None,
            reflex: None,
            latency: None,
            latency_frame: 0,
            continuous_redraw: false,
            autosaved_revision: None,
            last_autosave: Instant::now(),
            autosave_warnings: Vec::new(),
            exit: false,
            exit_code: 0,
            window_title: String::new(),
            window: None,
            proxy: None,
            asset_watcher: None,
            asset_changes: ChangeBatch::default(),
            pipeline_cache_path: None,
            pipeline_cache: Vec::new(),
        }
    }

    pub fn new(
        project: Option<PathBuf>,
        scripts: Option<PathBuf>,
        reflex: Option<BootstrapReflexMode>,
        mcp: bool,
    ) -> Self {
        let engine_log = editor_log_buffer();
        let mut state = EditorState::new(scripts);
        let pipeline_cache_path = engine_platform::pipeline_cache_path(None, "rve-editor");
        let pipeline_cache = engine_platform::load_pipeline_cache(pipeline_cache_path.as_deref());
        let settings = SettingsStore::default_location();
        let (mut user, problem) = settings
            .as_ref()
            .map(SettingsStore::load)
            .unwrap_or_default();
        if let Some(problem) = problem {
            state.log.push(LogLevel::Warn, problem);
        }
        let stored_mcp_enabled = user.mcp.enabled;
        if mcp {
            user.mcp.enabled = true;
        }
        let dock = user.layout_or_default();
        state.dock_pins.tabs = user.pinned_tabs.clone();
        state
            .dock_pins
            .tabs
            .retain(|tab| crate::layout::is_open(&dock, *tab));
        state.scroll_navigation = user.scroll_navigation;
        state.play_in_process = user.play_in_process;
        state.recent_projects = user.recent_projects.clone();
        state.external_editor.ide = user.ide.resolve(&crate::ide::detect());
        let mut preferences = Preferences::default();
        preferences.set_ide(user.ide.clone());
        preferences.set_appearance(user.appearance);
        let egui_ctx = ui::editor_context();
        ui::appearance::set_accent(&egui_ctx, user.appearance.accent_color);
        Self {
            state,
            acoustic_bake: AcousticBakeManager::default(),
            terrain_clock: Instant::now(),
            control_click: false,
            window_focused: false,
            modifiers: ModifiersState::empty(),
            dock,
            settings,
            user_settings: user,
            preferences,
            #[cfg(windows)]
            native_backdrop: None,
            mcp_host: McpHost::default(),
            terrain_writer: None,
            terrain_watch: Default::default(),
            mcp_save_call: None,
            mcp_cli_enabled: mcp,
            stored_mcp_enabled,
            initial_project: project,
            gpu: None,
            egui_ctx,
            egui_state: None,
            native_drag: Default::default(),
            console_overlay: ConsoleOverlay::default(),
            bridge: UiBridge::default(),
            engine_log,
            repaint_at: None,
            reflex,
            latency: None,
            latency_frame: 0,
            continuous_redraw: false,
            autosaved_revision: None,
            last_autosave: Instant::now(),
            autosave_warnings: Vec::new(),
            exit: false,
            exit_code: 0,
            window_title: String::new(),
            window: None,
            proxy: None,
            asset_watcher: None,
            asset_changes: ChangeBatch::default(),
            pipeline_cache_path,
            pipeline_cache,
        }
    }

    pub fn save_pipeline_cache(&self) {
        let Some(renderer) = self.gpu.as_ref().map(|gpu| &gpu.renderer) else {
            return;
        };
        match renderer.pipeline_cache_data() {
            Ok(data) => {
                engine_platform::save_pipeline_cache(self.pipeline_cache_path.as_deref(), &data)
            }
            Err(error) => eprintln!("failed to retrieve pipeline cache: {error}"),
        }
    }

    fn fail(&mut self, error: &RenderError) {
        eprintln!("ошибка renderer: {error}");
        self.exit_code = 1;
        self.exit = true;
    }

    fn toggle_console(&mut self) -> bool {
        if !toggle_console(&mut self.state, &mut self.console_overlay) {
            return false;
        }
        if self.state.console_open
            && let Some(play) = &mut self.state.play
        {
            play.clear_input();
        }
        true
    }

    /// Открывает проект из UI. Если ему не хватает частей для запуска и сборки, вместо открытия
    /// показывает окно восстановления.
    fn request_open_project(&mut self, dir: &Path) -> Result<(), String> {
        match crate::project_repair::inspect(dir) {
            Ok(plan) if !plan.steps.is_empty() => {
                self.state.project_repair = Some(crate::project_repair::ProjectRepairDialog::new(
                    dir.to_owned(),
                    plan,
                ));
                Ok(())
            }
            Ok(plan) => {
                self.open_project(dir, true)?;
                for warning in plan.warnings {
                    self.state.log.push(LogLevel::Warn, warning);
                }
                Ok(())
            }
            Err(_) => self.open_project(dir, true),
        }
    }

    /// Выполняет следующий шаг восстановления проекта; `true` — нужен ещё кадр.
    fn project_repair_tick(&mut self) -> bool {
        use crate::project_repair::RepairPhase;
        let Some(dialog) = &mut self.state.project_repair else {
            return false;
        };
        match dialog.phase {
            RepairPhase::Running { done } if done < dialog.plan.steps.len() => {
                dialog.phase = match dialog.plan.steps[done].apply(&dialog.dir) {
                    Ok(()) => RepairPhase::Running { done: done + 1 },
                    Err(error) => RepairPhase::Failed(error),
                };
                true
            }
            RepairPhase::Running { .. } => {
                let dir = dialog.dir.clone();
                let warnings = dialog.plan.warnings.clone();
                let result = self.open_project(&dir, true);
                for warning in warnings {
                    self.state.log.push(LogLevel::Warn, warning);
                }
                let phase = match result {
                    Err(error) => Some(RepairPhase::Failed(error)),
                    Ok(()) if self.state.scripts_job.is_some() => {
                        Some(RepairPhase::BuildingScripts)
                    }
                    Ok(()) => None,
                };
                self.set_project_repair_phase(phase);
                true
            }
            RepairPhase::BuildingScripts if self.state.scripts_job.is_none() => {
                let phase = (self.state.build_succeeded == Some(false)).then(|| {
                    RepairPhase::Failed(
                        "Сборка Rust-скриптов не удалась; подробности в консоли".to_owned(),
                    )
                });
                self.set_project_repair_phase(phase);
                true
            }
            _ => false,
        }
    }

    /// `None` закрывает окно восстановления.
    fn set_project_repair_phase(&mut self, phase: Option<crate::project_repair::RepairPhase>) {
        match phase {
            Some(phase) => {
                if let Some(dialog) = &mut self.state.project_repair {
                    dialog.phase = phase;
                }
            }
            None => self.state.project_repair = None,
        }
    }

    fn open_project(&mut self, dir: &Path, build_scripts: bool) -> Result<(), String> {
        let project = OpenProject::open(dir)?;
        self.cancel_project_jobs();
        self.stop_play();
        let previous_generation = self.state.script_generation.take();
        self.state.library = None;
        if let Some(generation) = previous_generation
            && let Err(error) = std::fs::remove_file(&generation.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            self.state.log.push(
                LogLevel::Warn,
                format!("{}: {error}", generation.path.display()),
            );
        }
        if self.state.scripts_path.is_none()
            && let Err(error) = crate::build::cleanup_script_generations(&project.root)
        {
            self.state.log.push(
                LogLevel::Warn,
                format!(
                    "{}: {error}",
                    project.root.join(".rve/editor/scripts").display()
                ),
            );
        }
        for error in crate::play_scenes::remove_stale(project.assets_dir.root()) {
            self.state.log.push(LogLevel::Warn, error);
        }
        self.state
            .log
            .info(format!("Открыт проект {}", project.settings.name));
        let start = project.settings.starting_scene().map(str::to_owned);
        let last = crate::editor_session::last_scene(&project.root);
        UserSettings::remember_project(&mut self.state.recent_projects, project.root.clone());
        self.state.advance_mcp_generation();
        self.state.save_scene_preferences();
        self.state.project_previews.reset();
        self.state.asset_tree.clear();
        self.state.project = Some(project);
        self.state.project_replaced();
        self.state.load_scene_preferences();
        self.save_settings();
        self.reset_project_assets();
        self.watch_project_assets();
        self.refresh_tree_only();
        if let Some(project) = self.state.project.as_ref() {
            self.state
                .materials
                .refresh_all(project, &self.state.asset_tree);
        }
        if self.state.scripts_path.is_some() {
            self.load_manual_library();
        } else if build_scripts
            && self
                .state
                .project
                .as_ref()
                .is_some_and(|project| project.settings.heavy_scripts.is_some())
        {
            self.start_scripts_build();
        }
        if let Some(last) = last.as_deref() {
            match self.open_scene_with_recovery(last, true) {
                Ok(()) => return Ok(()),
                Err(error) if start.as_deref() == Some(last) => {
                    self.state.log.error(error);
                    return Ok(());
                }
                Err(_) => {}
            }
        }
        match start {
            Some(path) => self.open_scene(&path),
            None => self.new_scene(),
        }
        Ok(())
    }

    pub(crate) fn mcp_state_mut(&mut self) -> &mut EditorState {
        &mut self.state
    }

    pub(crate) fn mcp_start_acoustic_bake(&mut self) -> Result<(), String> {
        if self.state.is_playing() || self.state.pending_play {
            return Err("stop Play before baking acoustic data".to_owned());
        }
        self.acoustic_bake
            .start_manual(crate::acoustic_bake::prepare_request(&self.state))?;
        self.sync_acoustic_bake_state();
        Ok(())
    }

    pub(crate) fn mcp_acoustic_bake_status(&self) -> &AcousticBakeStatus {
        self.acoustic_bake.status()
    }

    fn sync_acoustic_bake_state(&mut self) {
        self.state.acoustic_bake_status = self.acoustic_bake.status().clone();
        self.state.acoustic_bake_unavailable =
            crate::acoustic_bake::unavailable_reason(&self.state);
    }

    fn schedule_acoustic_bake_after_save(&mut self) {
        let request = crate::acoustic_bake::prepare_request(&self.state);
        self.acoustic_bake.schedule_after_save(request);
        self.sync_acoustic_bake_state();
    }

    fn schedule_acoustic_bake_after_material_save(&mut self) {
        let state = &self.state;
        self.acoustic_bake
            .schedule_after_material_save(|| crate::acoustic_bake::prepare_request(state));
        self.sync_acoustic_bake_state();
    }

    pub(crate) fn take_capture(
        &mut self,
        ticket: Option<CaptureTicket>,
    ) -> Option<Result<CapturedImage, RenderError>> {
        take_ticket(&mut self.gpu.as_mut()?.captures, ticket)
    }

    /// Renderer и рендер сцены для захвата; `None`, пока окно и renderer не созданы.
    pub(crate) fn mcp_capture_gpu(&mut self) -> Option<(&mut Renderer, &mut SceneRenderer)> {
        self.gpu
            .as_mut()
            .map(|gpu| (&mut gpu.renderer, &mut gpu.scene))
    }

    pub(crate) fn mcp_execute_tool(
        &mut self,
        name: &str,
        arguments: &serde_json::Value,
        permissions: engine_mcp::Permissions,
    ) -> Result<serde_json::Value, String> {
        crate::mcp::dispatch(self, name, arguments, permissions)
    }

    /// `build_scripts` — право Build: без него `heavy_scripts` не собирается (cargo не запускается).
    pub(crate) fn mcp_open_project(
        &mut self,
        dir: &Path,
        build_scripts: bool,
        discard: bool,
    ) -> Result<(), String> {
        if self.state.viewer.is_some() {
            return Err("close the asset viewer first".into());
        }
        if self.state.is_playing() {
            return Err("stop Play before opening a project".to_owned());
        }
        let discarded = self.discarded_scene_autosave(discard);
        self.open_project(dir, build_scripts)?;
        self.remove_discarded_autosave(discarded);
        self.state.recovery_prompt = None;
        Ok(())
    }

    /// Нужна ли сборка `heavy_scripts` перед Play или после открытия проекта; MCP без права Build её не запускает.
    pub(crate) fn mcp_scripts_build_needed(&self) -> bool {
        self.state.scripts_path.is_none()
            && self
                .state
                .project
                .as_ref()
                .is_some_and(|project| project.settings.heavy_scripts.is_some())
    }

    pub(crate) fn mcp_open_scene(&mut self, path: &str, discard: bool) -> Result<(), String> {
        if self.state.viewer.is_some() {
            return Err("close the asset viewer first".into());
        }
        if self.state.is_playing() {
            return Err("stop Play before opening a scene".to_owned());
        }
        let discarded = self.discarded_scene_autosave(discard);
        self.open_scene_with_recovery(path, false)?;
        self.remove_discarded_autosave(discarded);
        Ok(())
    }

    pub(crate) fn mcp_new_scene(&mut self, discard: bool) -> Result<(), String> {
        if self.state.viewer.is_some() {
            return Err("close the asset viewer first".into());
        }
        if self.state.project.is_none() {
            return Err("project is not open".to_owned());
        }
        if self.state.is_playing() {
            return Err("stop Play before creating a scene".to_owned());
        }
        let discarded = self.discarded_scene_autosave(discard);
        let loader = self.state.project.as_ref().map(OpenProject::prefab_loader);
        let mut scene = EditorScene::new_untitled()?;
        if let Some(loader) = loader {
            scene.set_prefab_loader(loader)?;
        }
        self.set_scene(scene);
        self.remove_discarded_autosave(discarded);
        Ok(())
    }

    pub(crate) fn mcp_save_scene(&mut self, path: Option<&str>) -> Result<String, String> {
        if self.state.is_playing() {
            return Err("scene cannot be saved during Play".to_owned());
        }
        let target = match path {
            Some(path) => {
                VirtualPath::parse(path).map_err(|_| format!("{path}: invalid scene path"))?
            }
            None => self
                .state
                .scene
                .as_ref()
                .and_then(|scene| scene.path().cloned())
                .ok_or_else(|| "path is required for an untitled scene".to_owned())?,
        };
        let project = self
            .state
            .project
            .as_ref()
            .ok_or_else(|| "project is not open".to_owned())?;
        crate::mcp::paths::resolve_write_path(&project.root, target.as_str())?;
        self.run_explicit_path_action(Action::SaveAsAt(target.as_str().to_owned()))?;
        Ok(target.as_str().to_owned())
    }

    /// `build_scripts` — право Build: без него Play, которому нужна сборка скриптов, не стартует.
    pub(crate) fn mcp_start_play(
        &mut self,
        network: Option<bool>,
        build_scripts: bool,
    ) -> Result<String, String> {
        if self.state.viewer.is_some() {
            return Err("close the asset viewer first".into());
        }
        if self.state.is_playing() || self.state.pending_play {
            return Err("Play is already running or starting".to_owned());
        }
        if !build_scripts && self.mcp_scripts_build_needed() {
            return Err(
                "starting Play requires building scripts; enable the Build permission".to_owned(),
            );
        }
        if let Some(network) = network {
            if network {
                let project = self
                    .state
                    .project
                    .as_ref()
                    .ok_or_else(|| "project is not open".to_owned())?;
                if !project.settings.network.enabled {
                    return Err("network play is disabled in project.rveproject".to_owned());
                }
                self.state.play_network.mode = crate::play_network::PlayNetworkMode::Host;
            } else {
                self.state.play_network.mode = crate::play_network::PlayNetworkMode::Offline;
            }
        }
        self.start_play();
        if self.state.play_process.is_some() || self.state.terrain_saving.is_some() {
            Ok("starting".to_owned())
        } else if self.state.is_playing() {
            Ok("running".to_owned())
        } else if self.state.pending_play {
            Ok("building_scripts".to_owned())
        } else {
            Err("Play could not start; see Console for details".to_owned())
        }
    }

    /// Статус для MCP: `stopping`, пока отдельный процесс ещё не вышел, иначе `stopped`.
    pub(crate) fn mcp_stop_play(&mut self) -> &'static str {
        let separate_process = self.state.play_process.is_some();
        self.stop_play();
        if separate_process {
            "stopping"
        } else {
            "stopped"
        }
    }

    pub(crate) fn mcp_console_command(&mut self, command: &str) {
        submit_console_command(&mut self.state, command);
    }

    pub(crate) fn mcp_start_scripts_build(&mut self) -> Result<String, String> {
        if self.state.scripts_job.is_some() {
            return Ok("running".to_owned());
        }
        let project = self
            .state
            .project
            .as_ref()
            .ok_or_else(|| "project is not open".to_owned())?;
        if self.state.scripts_path.is_some() {
            return Err(
                "a manual scripts library is configured; no scripts build is needed".to_owned(),
            );
        }
        if project.settings.heavy_scripts.is_none() {
            return Err("project has no heavy_scripts configuration".to_owned());
        }
        if self.start_scripts_build() {
            Ok("running".to_owned())
        } else {
            Err("scripts build could not start; see Console for details".to_owned())
        }
    }

    pub(crate) fn mcp_start_build(
        &mut self,
        output: &Path,
        with_server: bool,
    ) -> Result<(), String> {
        if self.state.is_playing() {
            return Err("stop Play before building".to_owned());
        }
        if self.state.has_unsaved_changes() {
            return Err("save or discard unsaved changes before building".to_owned());
        }
        self.run_explicit_path_action(Action::BuildPlayerAt {
            profile: crate::build::BuildProfile::Release,
            output: output.to_owned(),
            with_server,
        })
    }

    pub(crate) fn mcp_refresh_tree(&mut self) {
        self.refresh_tree_only();
    }

    pub(crate) fn mcp_create_prefab(&mut self, id: &str) -> Result<String, String> {
        if self.state.asset_preview() {
            return Err("scene edits are unavailable in asset previews".into());
        }
        if self.state.is_playing() {
            return Err("stop Play before editing the scene".to_owned());
        }
        self.create_prefab(id)
    }

    pub(crate) fn mcp_apply_to_prefab(&mut self, id: &str) -> Result<String, String> {
        if self.state.asset_preview() {
            return Err("scene edits are unavailable in asset previews".into());
        }
        if self.state.is_playing() {
            return Err("stop Play before editing the scene".to_owned());
        }
        self.apply_to_prefab(id)
    }

    fn run_explicit_path_action(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::SaveAsAt(path) => {
                let target =
                    VirtualPath::parse(&path).map_err(|_| format!("{path}: invalid scene path"))?;
                self.save_target(target)
            }
            Action::BuildPlayerAt {
                output,
                with_server,
                profile,
            } => {
                let result = self.start_build_at(&output, with_server, profile);
                if let Err(error) = &result
                    && self.state.build.is_none()
                    && self.state.scripts_job.is_none()
                {
                    self.state.build_succeeded = Some(false);
                    self.state.build_output_tail = vec![format!("Build failed to start: {error}")];
                }
                result
            }
            _ => Err("action does not carry an explicit path".to_owned()),
        }
    }

    fn reset_terrain_compression(&mut self) {
        self.state.compression.reset(|id| {
            if let Some(gpu) = &mut self.gpu {
                let _ = gpu.renderer.clear_terrain_preview(id);
            }
        });
    }

    fn cancel_project_jobs(&mut self) {
        self.reset_terrain_compression();
        self.state.build_settings = None;
        self.state.terrain_generate.reset();
        self.state.terrain_geo_import.close();
        self.state.nav_bake.reset();
        self.acoustic_bake.reset();
        if let Some(job) = self.state.build.take() {
            job.kill();
        }
        if let Some(job) = self.state.scripts_job.take() {
            job.kill();
        }
        self.state.pending_play = false;
    }

    fn reset_project_assets(&mut self) {
        self.state.project_files = Default::default();
        self.state.project_selection = None;
        self.asset_changes = ChangeBatch::default();
        self.state.inspected_asset = None;
        self.state.materials = crate::materials::MaterialLibrary::default();
        self.invalidate_relocated_assets();
    }

    // Discard queued decodes for paths that a successful internal move just retired.
    // Keep the watcher running: external edits and real deletes still follow normal rules.
    fn invalidate_relocated_assets(&mut self) {
        self.state.previews.clear();
        self.state.clear_lite_schemas();
        self.state.models.clear();
        self.state.shown_scene = None;
        self.state.pick_cache.clear();
        self.state.screen_shader_errors.clear();
        if let Some(texture) = self.state.material_preview_texture.take() {
            self.bridge.unregister(texture);
        }
        if let Some(assets) = self
            .state
            .project
            .as_ref()
            .map(|project| project.assets.clone())
        {
            self.state.model_loader.restart(assets);
        }
        if let Some(gpu) = &mut self.gpu
            && let Err(error) = gpu
                .scene
                .free_material_preview_viewport(&mut gpu.renderer)
                .and_then(|()| {
                    gpu.scene
                        .clear_cache(&mut gpu.renderer, &mut self.state.models)
                })
        {
            self.fail(&error);
        }
    }

    fn watch_project_assets(&mut self) {
        self.asset_watcher = None;
        let (Some(proxy), Some(project)) = (&self.proxy, &self.state.project) else {
            return;
        };
        match AssetWatcher::new(project.assets_dir.root(), proxy.clone()) {
            Ok(watcher) => self.asset_watcher = Some(watcher),
            Err(error) => self.state.log.push(
                LogLevel::Warn,
                format!("Автообновление ресурсов недоступно: {error}"),
            ),
        }
    }

    fn start_scripts_build(&mut self) -> bool {
        if self.state.build.is_some() {
            return false;
        }
        if self.state.scripts_job.is_some() {
            return true;
        }
        let Some(project) = &self.state.project else {
            return false;
        };
        if project.settings.heavy_scripts.is_none() || self.state.scripts_path.is_some() {
            return false;
        }
        let project_dir = project.root.clone();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_owned));
        let tool = match crate::build::locate_build_tool(
            exe_dir.as_deref(),
            &crate::build::checkout_workspace(),
            std::env::var_os("CARGO"),
        ) {
            Ok(tool) => tool,
            Err(error) => {
                self.state.log.error(error);
                return false;
            }
        };
        let command = tool.scripts_command(&project_dir);
        match crate::build::ScriptsJob::spawn(command, project_dir.clone()) {
            Ok(job) => {
                self.state.build_output_tail.clear();
                self.state.build_succeeded = None;
                self.state
                    .log
                    .info(format!("Build scripts: {}", project_dir.display()));
                self.state.scripts_job = Some(job);
                true
            }
            Err(error) => {
                self.state.log.error(format!("rve-build scripts: {error}"));
                false
            }
        }
    }

    /// Превью, модели или изображения сцены ещё готовятся в фоне: окно должно проснуться,
    /// чтобы показать их.
    fn background_pending(&self) -> bool {
        self.state.terrain_saving.is_some()
            || self.terrain_watch.pending()
            || self.state.pending_pick.is_some()
            || self.state.scene.as_ref().is_some_and(|s| {
                s.terrains()
                    .iter()
                    .any(|entry| entry.pages().is_some_and(|p| p.pending()))
            })
            || (self.state.project_previews.pending()
                && self.window.as_deref().is_some_and(preview_drawable))
            || self
                .gpu
                .as_ref()
                .is_some_and(|gpu| gpu.thumbnail.ticket().is_some())
            || self.state.previews.has_pending()
            || (self.state.tree_preview.view.visible && self.state.tree_preview.is_building())
            || self.state.model_loader.has_pending()
            || self.acoustic_bake.is_running()
            || self.state.nav_bake.is_running()
            || self
                .gpu
                .as_ref()
                .is_some_and(|gpu| gpu.scene.images_pending())
    }

    /// Записывает недавние проекты и раскладку панелей; ошибка только пишется в Console.
    pub(crate) fn save_settings(&mut self) {
        let Some(store) = &self.settings else {
            return;
        };
        self.user_settings.recent_projects = self.state.recent_projects.clone();
        let mut layout = self.dock.clone();
        crate::layout::remove_asset(&mut layout);
        self.user_settings.layout = Some(layout);
        self.user_settings
            .pinned_tabs
            .clone_from(&self.state.dock_pins.tabs);
        self.user_settings.scroll_navigation = self.state.scroll_navigation;
        self.user_settings.play_in_process = self.state.play_in_process;
        let runtime_enabled = self.user_settings.mcp.enabled;
        if self.mcp_cli_enabled {
            self.user_settings.mcp.enabled = self.stored_mcp_enabled;
        }
        let result = store.save(&self.user_settings);
        if self.mcp_cli_enabled {
            self.user_settings.mcp.enabled = runtime_enabled;
        }
        if let Err(error) = result {
            self.state.log.push(LogLevel::Warn, error);
        }
    }

    /// Сохраняет редактор кода, выбранный во вкладке External Tools.
    fn apply_ide_preference(&mut self) {
        let Some(setting) = self.preferences.take_pending_ide() else {
            return;
        };
        self.state.external_editor.ide = setting.resolve(&crate::ide::detect());
        self.user_settings.ide = setting;
        self.save_settings();
    }

    fn apply_mcp_preferences(&mut self) {
        let Some(mut settings) = self.preferences.take_pending() else {
            return;
        };
        settings.hash_known_token();
        if settings.enabled
            && settings.token_hash.is_empty()
            && let Err(error) = settings.regenerate_token()
        {
            self.state
                .log
                .error(format!("[MCP] token generation failed: {error}"));
        }
        self.user_settings.mcp = settings;
        // Явный выбор в Preferences сохраняется, даже если сервер включён флагом `--mcp` на этот запуск.
        self.stored_mcp_enabled = self.user_settings.mcp.enabled;
        self.preferences.applied(&self.user_settings.mcp);
        self.save_settings();
    }

    fn drain_asset_events(&mut self, now: Instant) {
        let watcher_errors = self
            .asset_watcher
            .as_mut()
            .map(|watcher| watcher.drain(&mut self.asset_changes, now))
            .unwrap_or_default();
        for error in watcher_errors {
            self.state.log.push(LogLevel::Warn, error);
        }
    }

    fn terrain_sources_pending(&self) -> bool {
        self.asset_changes.deadline().is_some() || self.terrain_watch.pending()
    }

    fn apply_asset_changes(&mut self, changes: AssetChanges) {
        if let Some(viewer) = &mut self.state.viewer {
            viewer.changes.extend(changes.clone());
        }
        self.state.project_previews.changed(&changes);
        let scene_file_changed = self
            .state
            .scene
            .as_ref()
            .and_then(EditorScene::path)
            .is_some_and(|path| changes.rescan || changes.contains_path_or_parent(path));
        if scene_file_changed {
            self.state.check_scene_file();
        }
        self.apply_terrain_asset_changes(&changes);
        if let (Some(editor), Some(project)) = (&mut self.state.ui_document, &self.state.project) {
            editor.refresh_external(project, &changes);
        }
        if let (Some(document), Some(project)) =
            (&mut self.state.tree_document, &self.state.project)
        {
            document.refresh_external(&project.assets_dir, &changes);
            self.state
                .tree_preview
                .refresh_textures(&document.tree, &changes);
        }
        if changes.tree_changed || changes.rescan {
            self.refresh_tree_only();
        }
        if changes.rescan {
            self.state.previews.refresh_all();
        } else {
            self.state.previews.refresh_paths(&changes.paths);
        }
        if let Some(project) = self.state.project.as_ref() {
            project.clear_sound_event_cache();
            if changes.rescan || changes.tree_changed {
                self.state
                    .materials
                    .refresh_all(project, &self.state.asset_tree);
            } else {
                self.state.materials.refresh_changed(project, &changes);
            }
        }
        self.state.refresh_lite_schemas(&changes);

        let prefab_reload = self.state.project.as_ref().map(|project| {
            let cached = project.cached_prefab_paths();
            let mut paths = changes
                .prefab_paths()
                .cloned()
                .collect::<std::collections::HashSet<_>>();
            paths.extend(
                cached
                    .iter()
                    .filter(|path| changes.rescan || changes.contains_path_or_parent(path))
                    .cloned(),
            );
            let reload_scene = !paths.is_empty();
            let (previous, errors) = project.reload_prefabs(&paths);
            (previous, reload_scene, errors)
        });
        let (prefab_previous, reload_scene, prefab_errors) = prefab_reload.unwrap_or_default();
        for error in prefab_errors {
            self.state.log.error(error);
        }
        if reload_scene
            && let Some(scene) = &mut self.state.scene
            && let Err(error) = scene.reload_prefabs()
        {
            self.state.log.error(error);
            if let Some(project) = &self.state.project {
                project.restore_prefabs(prefab_previous);
            }
        }

        let camera_settings_changed = changes.rescan
            || changes.camera_settings_paths().next().is_some()
            || changes.post_process_paths().next().is_some()
            || self.state.scene.as_ref().is_some_and(|scene| {
                scene.view().assets.iter().any(|asset| {
                    let lower = asset.path.as_str().to_ascii_lowercase();
                    (lower.ends_with(".camerasettings") || lower.ends_with(".postprocess"))
                        && changes.contains_path_or_parent(&asset.path)
                })
            });
        if camera_settings_changed {
            self.state.camera_settings_changed();
            self.state.reload_scene_post();
        }

        if let Some(project) = &self.state.project
            && let Some(gpu) = &mut self.gpu
            && let Err(error) = gpu.scene.reload_changed(
                &mut gpu.renderer,
                project,
                &changes,
                &mut self.state.model_loader,
                &mut self.state.log,
                &mut self.state.screen_shader_errors,
            )
        {
            self.fail(&error);
        }
    }

    fn new_scene(&mut self) {
        let loader = self.state.project.as_ref().map(OpenProject::prefab_loader);
        let scene = EditorScene::new_untitled().and_then(|mut scene| {
            if let Some(loader) = loader {
                scene.set_prefab_loader(loader)?;
            }
            Ok(scene)
        });
        match scene {
            Ok(scene) => {
                self.set_scene(scene);
                self.offer_recovery();
            }
            Err(error) => self.state.log.error(error),
        }
    }

    fn autosave_store(&self) -> Option<AutosaveStore> {
        Some(AutosaveStore::for_project(
            &self.state.project.as_ref()?.root,
        ))
    }

    /// Предлагает восстановить автосохранение открытой сцены, если оно осталось или не читается.
    fn offer_recovery(&mut self) {
        let scene = self
            .state
            .scene
            .as_ref()
            .and_then(|scene| scene.path().cloned());
        let Some(store) = self.autosave_store() else {
            return;
        };
        let found = store.read(scene.as_ref());
        for error in &found.errors {
            self.state.log.error(error.clone());
        }
        if found.copies.is_empty() && found.errors.is_empty() {
            return;
        }
        self.state.recovery_prompt = Some(RecoveryPrompt {
            scene,
            copies: found
                .copies
                .into_iter()
                .map(|copy| RecoveryCopy {
                    contents: copy.contents,
                    saved_at: copy.saved_at,
                    restore_error: None,
                })
                .collect(),
            errors: found.errors,
        });
    }

    fn remove_autosave(&mut self, scene: Option<&VirtualPath>) {
        if let Some(store) = self.autosave_store()
            && let Err(error) = store.remove(scene)
        {
            self.state.log.push(LogLevel::Warn, error);
        }
    }

    /// Удаляет копии сцены из окна восстановления. При неудаче окно остаётся открытым, а путь и
    /// причина попадают в список ошибок окна и в Console.
    fn discard_autosave(&mut self) {
        let Some(prompt) = &self.state.recovery_prompt else {
            return;
        };
        let scene = prompt.scene.clone();
        let removed = self
            .autosave_store()
            .map_or(Ok(()), |store| store.remove(scene.as_ref()));
        match removed {
            Ok(()) => self.state.recovery_prompt = None,
            Err(error) => {
                self.state.log.push(LogLevel::Error, error.clone());
                if let Some(prompt) = &mut self.state.recovery_prompt
                    && !prompt.errors.contains(&error)
                {
                    prompt.errors.push(error);
                }
            }
        }
    }

    /// Копия изменённой сцены, которую `discard_changes` велит отбросить. Берётся до смены сцены или проекта,
    /// потому что после смены проекта каталог копий уже другой; удаляется только после успешной смены.
    fn discarded_scene_autosave(
        &self,
        discard: bool,
    ) -> Option<(AutosaveStore, Option<VirtualPath>)> {
        if !discard || !self.state.scene.as_ref().is_some_and(EditorScene::is_dirty) {
            return None;
        }
        let store = self.autosave_store()?;
        let scene = self
            .state
            .scene
            .as_ref()
            .and_then(|scene| scene.path().cloned());
        Some((store, scene))
    }

    fn remove_discarded_autosave(
        &mut self,
        discarded: Option<(AutosaveStore, Option<VirtualPath>)>,
    ) {
        if let Some((store, scene)) = discarded
            && let Err(error) = store.remove(scene.as_ref())
        {
            self.state.log.push(LogLevel::Warn, error);
        }
    }

    /// Записывает копию изменённой сцены не чаще `AUTOSAVE_INTERVAL`.
    fn autosave_tick(&mut self) {
        if self.state.terrain_generate.modal_open() || self.state.asset_preview() {
            return;
        }
        let Some(scene) = &self.state.scene else {
            return;
        };
        let revision = scene.revision();
        if self.state.is_playing()
            || scene.terrain_stroke_active()
            || !autosave_due(
                scene.document_is_dirty(),
                revision,
                self.autosaved_revision,
                self.last_autosave.elapsed(),
            )
        {
            return;
        }
        self.write_autosave();
    }

    /// Сразу записывает копию изменённой сцены, если последняя копия устарела. Вызывается и перед
    /// Play: зависший Rust-скрипт останавливает главный поток, и правки иначе потерялись бы.
    fn write_autosave(&mut self) {
        let Some(scene) = &self.state.scene else {
            return;
        };
        let revision = scene.revision();
        // Пока решение о копии прошлого сеанса не принято, её нельзя перезаписать.
        if self.state.recovery_prompt.is_some()
            || self.state.asset_preview()
            || !scene.document_is_dirty()
            || self.autosaved_revision == Some(revision)
        {
            return;
        }
        let Some(store) = self.autosave_store() else {
            return;
        };
        // Неудачная запись повторится через интервал, а не только после новой правки.
        self.last_autosave = Instant::now();
        let result = scene
            .document()
            .to_toml()
            .map_err(|error| error.to_string())
            .and_then(|text| store.write(scene.path(), &text));
        match result {
            Ok(warnings) => {
                self.autosaved_revision = Some(revision);
                if warnings != self.autosave_warnings {
                    for warning in &warnings {
                        self.state
                            .log
                            .push(LogLevel::Warn, format!("автосохранение: {warning}"));
                    }
                    self.autosave_warnings = warnings;
                }
            }
            Err(error) => self
                .state
                .log
                .push(LogLevel::Warn, format!("автосохранение: {error}")),
        }
    }

    /// Срок следующего автосохранения, если в сцене есть незаписанные изменения.
    fn autosave_deadline(&self) -> Option<Instant> {
        let scene = self.state.scene.as_ref()?;
        let waiting = !self.state.asset_preview()
            && scene.document_is_dirty()
            && !self.state.is_playing()
            && self.state.recovery_prompt.is_none()
            && self.autosaved_revision != Some(scene.revision());
        waiting.then(|| self.last_autosave + AUTOSAVE_INTERVAL)
    }

    /// Открывает копию с индексом `index`. При ошибке окно остаётся открытым, чтобы выбрать другую копию.
    fn restore_autosave(&mut self, index: usize) {
        let Some(prompt) = &self.state.recovery_prompt else {
            return;
        };
        let Some(copy) = prompt.copies.get(index) else {
            return;
        };
        let scene = prompt.scene.clone();
        let contents = copy.contents.clone();
        let loader = self.state.project.as_ref().map(OpenProject::prefab_loader);
        let recovered = match loader {
            Some(loader) => EditorScene::recover_with_loader(scene, &contents, loader),
            None => EditorScene::recover(scene, &contents),
        };
        match recovered {
            Ok(mut scene) => {
                if let Some(project) = &self.state.project {
                    match scene.load_terrains(project.assets_dir.root()) {
                        Ok(warnings) => {
                            for warning in warnings {
                                self.state.log.push(LogLevel::Warn, warning);
                            }
                        }
                        Err(error) => {
                            self.state.log.error(error);
                            return;
                        }
                    }
                }
                self.set_scene(scene);
                self.state.log.info("Восстановлено автосохранение");
            }
            Err(error) => {
                self.state
                    .log
                    .error(format!("автосохранение не восстановлено: {error}"));
                if let Some(copy) = self
                    .state
                    .recovery_prompt
                    .as_mut()
                    .and_then(|prompt| prompt.copies.get_mut(index))
                {
                    copy.restore_error = Some(error);
                }
            }
        }
    }

    fn open_scene(&mut self, path: &str) {
        if let Err(error) = self.open_scene_with_recovery(path, true) {
            self.state.log.error(error);
        }
    }

    fn open_scene_with_recovery(&mut self, path: &str, offer_recovery: bool) -> Result<(), String> {
        let Some(project) = &self.state.project else {
            return Err("project is not open".to_owned());
        };
        let result = VirtualPath::parse(path)
            .map_err(|_| format!("{path}: некорректный путь сцены"))
            .and_then(|path| {
                let contents = project.read_text(path.as_str())?;
                let mut scene = EditorScene::parse(path, &contents, project.prefab_loader())?;
                let warnings = scene.load_terrains(project.assets_dir.root())?;
                Ok((scene, warnings))
            });
        match result {
            Ok((scene, warnings)) => {
                for warning in warnings {
                    self.state.log.push(LogLevel::Warn, warning);
                }
                let remember = !scene.document().is_prefab();
                self.set_scene(scene);
                if remember {
                    self.remember_scene(path);
                }
                if offer_recovery {
                    self.offer_recovery();
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn remember_scene(&mut self, path: &str) {
        if let Some(project) = &self.state.project
            && let Err(error) = crate::editor_session::remember_scene(&project.root, path)
        {
            self.state.log.push(LogLevel::Warn, error);
        }
    }

    fn set_scene(&mut self, scene: EditorScene) {
        self.reset_terrain_compression();
        if let Some(scene) = &mut self.state.scene {
            scene.commit_terrain_stroke();
        }
        self.state.terrain_generate.reset();
        if self.state.viewer.is_none() {
            self.state.nav_bake.reset();
            self.acoustic_bake.reset();
        }
        self.state.advance_mcp_generation();
        self.state.scene = Some(scene);
        self.state.scene_replaced();
        self.sync_acoustic_bake_state();
        self.state.recovery_prompt = None;
        self.autosaved_revision = None;
        self.last_autosave = Instant::now();
    }

    /// Спрашивает о несохранённых изменениях перед действием, отбрасывающим сцену.
    fn run_guarded(&mut self, action: Action) {
        if self.state.viewer.is_some() && !matches!(action, Action::BuildPlayerAt { .. }) {
            self.request_asset(Action::LeaveAsset(Box::new(action)));
        } else if self.state.has_unsaved_changes() {
            self.state.unsaved_prompt = Some(UnsavedPrompt { then: action });
        } else {
            self.run_confirmed(action);
        }
    }

    fn run_confirmed(&mut self, action: Action) {
        match action {
            Action::OpenAsset(path) => {
                if let Err(error) = self.open_asset(path) {
                    self.state.log.error(error);
                }
            }
            Action::CloseAsset => self.close_asset(),
            Action::LeaveAsset(then) => {
                self.close_asset();
                if *then == Action::Play {
                    self.start_play();
                } else {
                    self.run_guarded(*then);
                }
            }
            Action::NewScene => self.new_scene(),
            Action::OpenScene(Some(path)) => self.open_scene(&path),
            Action::OpenScene(None) => {
                if let Some(path) = self.pick_scene_file()
                    && let Some(path) = self.virtual_path_of(&path)
                {
                    self.open_scene(path.as_str());
                }
            }
            Action::OpenProject => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder()
                    && let Err(error) = self.request_open_project(&dir)
                {
                    self.state.log.error(error);
                }
            }
            Action::OpenProjectAt(dir) => {
                if let Err(error) = self.request_open_project(&dir) {
                    self.state.log.error(error);
                }
            }
            Action::SaveAsAt(path) => {
                if let Err(error) = self.run_explicit_path_action(Action::SaveAsAt(path)) {
                    self.state.log.error(error);
                }
            }
            action @ Action::BuildPlayerAt { .. } => {
                if let Err(error) = self.run_explicit_path_action(action) {
                    self.state.log.error(error);
                }
            }
            Action::NewProject | Action::CreateProject { .. } => {}
            Action::Exit => self.exit = true,
            Action::CreatePrefab(id) => {
                if let Err(error) = self.create_prefab(&id) {
                    self.state.log.error(error);
                }
            }
            _ => {}
        }
    }

    fn open_build_settings(&mut self, with_server: bool) {
        let Some(project) = self.state.project.as_ref() else {
            return;
        };
        if self.state.is_playing() || self.state.pending_play {
            return;
        }
        let tool = crate::build::BuildTool::for_editor();
        let debug_error = tool
            .as_ref()
            .ok()
            .and_then(|tool| tool.check_debug(with_server).err());
        self.state.build_settings = Some(crate::build::BuildSettings {
            folder: project.root.join("Builds").display().to_string(),
            with_server,
            profile: crate::build::BuildProfile::Release,
            tool_error: tool.err(),
            debug_error,
            error: None,
        });
        self.egui_ctx.memory_mut(|memory| memory.stop_text_input());
    }

    fn start_build_at(
        &mut self,
        output: &Path,
        with_server: bool,
        profile: crate::build::BuildProfile,
    ) -> Result<(), String> {
        if self.state.build.is_some() {
            return Err("a build is already running".into());
        }
        if self.state.is_playing() || self.state.pending_play {
            return Err("stop Play before building".into());
        }
        if self.state.scripts_job.is_some() {
            return Err(
                "Scripts are still compiling. Wait for them to finish before exporting.".into(),
            );
        }
        let project_dir = self
            .state
            .project
            .as_ref()
            .map(|project| project.root.clone())
            .ok_or_else(|| "project is not open".to_owned())?;
        let output = std::path::absolute(output)
            .map_err(|error| format!("{}: {error}", output.display()))?;
        if output.exists() {
            return Err(format!(
                "{}: output directory already exists",
                output.display()
            ));
        }
        let tool = crate::build::BuildTool::for_editor()?;
        if profile == crate::build::BuildProfile::Debug {
            tool.check_debug(with_server)?;
        }
        let command = tool.command(&project_dir, &output, with_server, profile);
        let job = crate::build::BuildJob::spawn(command, output.clone())
            .map_err(|error| format!("rve-build: {error}"))?;
        self.state.build_output_tail.clear();
        self.state.build_succeeded = None;
        self.state.log.info(format!(
            "Build Player ({}): {}",
            profile.label(),
            output.display()
        ));
        self.state.build_profile = profile;
        self.egui_ctx.memory_mut(|memory| memory.stop_text_input());
        self.state.build = Some(job);
        Ok(())
    }

    /// Сохраняет поддерево объекта в `Assets/prefabs/<id>.rveprefab` и заменяет его
    /// экземпляром. Запись файла не входит в undo: undo вернёт поддерево, файл останется.
    fn create_prefab(&mut self, id: &str) -> Result<String, String> {
        let (Some(project), Some(scene)) = (&self.state.project, &mut self.state.scene) else {
            return Err("project and scene must be open".to_owned());
        };
        let result = VirtualPath::parse(&format!("prefabs/{id}.rveprefab"))
            .map_err(|_| format!("{id}: некорректное имя префаба"))
            .and_then(|path| {
                let file = project
                    .assets_dir
                    .resolve(path.as_str())
                    .map_err(|error| error.to_string())?;
                if file.exists() {
                    return Err(format!("/{}: файл уже существует", path.as_str()));
                }
                let prefab = scene.prefab_from_subtree(id, &format!("/{}", path.as_str()))?;
                let text = prefab.to_toml().map_err(|error| error.to_string())?;
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("{}: {error}", parent.display()))?;
                }
                crate::scene_edit::write_atomic(&file, text.as_bytes())?;
                project.clear_prefabs();
                scene.replace_with_instance(id, &path)?;
                Ok(path)
            });
        match result {
            Ok(path) => {
                self.state
                    .log
                    .info(format!("Создан префаб /{}", path.as_str()));
                self.refresh_tree_only();
                Ok(path.as_str().to_owned())
            }
            Err(error) => Err(error),
        }
    }

    /// Переносит overrides объекта экземпляра в файл префаба и убирает их из сцены.
    /// Запись файла атомарна и не входит в undo сцены.
    fn apply_to_prefab(&mut self, id: &str) -> Result<String, String> {
        let (Some(project), Some(scene)) = (&self.state.project, &mut self.state.scene) else {
            return Err("project and scene must be open".to_owned());
        };
        let result = scene.prefab_with_override(id).and_then(|(path, prefab)| {
            let file = project
                .assets_dir
                .resolve(path.as_str())
                .map_err(|error| error.to_string())?;
            let text = prefab.to_toml().map_err(|error| error.to_string())?;
            crate::scene_edit::write_atomic(&file, text.as_bytes())?;
            project.clear_prefabs();
            scene.drop_override(id)?;
            Ok(path)
        });
        match result {
            Ok(path) => {
                self.state
                    .log
                    .info(format!("Overrides перенесены в /{}", path.as_str()));
                self.refresh_tree_only();
                Ok(path.as_str().to_owned())
            }
            Err(error) => Err(error),
        }
    }

    /// Переносит вывод сборки в Console; возвращает, появились ли строки.
    fn poll_build(&mut self) -> bool {
        let Some(job) = &mut self.state.build else {
            return false;
        };
        let lines = job.poll();
        let finished = job.is_finished();
        let succeeded = job.completion().map(|completion| completion.success);
        if finished {
            self.state.build_succeeded = succeeded;
            self.state.build = None;
        }
        let any = !lines.is_empty();
        for (level, line) in lines {
            self.state.build_output_tail.push(line.clone());
            if self.state.build_output_tail.len() > 100 {
                self.state.build_output_tail.remove(0);
            }
            self.state.log.push(level, line);
        }
        any
    }

    fn poll_scripts_build(&mut self) -> bool {
        let Some(job) = &mut self.state.scripts_job else {
            return false;
        };
        let lines = job.poll();
        let finished = job.is_finished();
        let completion = job.completion().cloned();
        let any = !lines.is_empty();
        for (level, line) in lines {
            self.state.build_output_tail.push(line.clone());
            if self.state.build_output_tail.len() > 100 {
                self.state.build_output_tail.remove(0);
            }
            self.state.log.push(level, line);
        }
        if !finished {
            return any;
        }
        self.state.scripts_job = None;
        let succeeded = match completion {
            Some(completion) => match crate::build::scripts_library_from_completion(&completion) {
                Ok(Some(path)) => match self.reload_generated_library(&path) {
                    Ok(()) => true,
                    Err(error) => {
                        self.state.log.error(error);
                        false
                    }
                },
                Ok(None) => {
                    self.clear_generated_library();
                    true
                }
                Err(error) => {
                    self.state.log.error(error);
                    false
                }
            },
            None => {
                self.state
                    .log
                    .error("scripts build finished without an exit result");
                false
            }
        };
        self.state.build_succeeded = Some(succeeded);
        if self.state.finish_pending_play(succeeded) {
            self.start_play_now();
        }
        true
    }

    fn reload_generated_library(&mut self, source: &Path) -> Result<(), String> {
        if self.state.is_playing() {
            return Err("scripts cannot be reloaded during Play".to_owned());
        }
        let project = self
            .state
            .project
            .as_ref()
            .ok_or_else(|| "no project is open".to_owned())?;
        let generation = crate::build::copy_script_generation(
            &project.root,
            source,
            self.state.script_generation.as_ref(),
        )
        .map_err(|error| format!("{}: {error}", source.display()))?;
        let Some(generation) = generation else {
            return Ok(());
        };

        let old_generation = self.state.script_generation.take();
        drop(self.state.library.take());
        if let Some(old) = old_generation
            && let Err(error) = std::fs::remove_file(&old.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let _ = std::fs::remove_file(&generation.path);
            return Err(format!("{}: {error}", old.path.display()));
        }
        // SAFETY: generated project code is trusted for Play; the generation copy remains present.
        match unsafe { ScriptLibrary::load(&generation.path) } {
            Ok(library) => {
                self.state.library = Some(library);
                self.state.script_generation = Some(generation);
                Ok(())
            }
            Err(error) => {
                let _ = std::fs::remove_file(&generation.path);
                Err(format!("{}: {error}", generation.path.display()))
            }
        }
    }

    fn clear_generated_library(&mut self) {
        let generation = self.state.script_generation.take();
        drop(self.state.library.take());
        if let Some(generation) = generation
            && let Err(error) = std::fs::remove_file(&generation.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            self.state.log.push(
                LogLevel::Warn,
                format!("{}: {error}", generation.path.display()),
            );
        }
    }

    fn assets_root(&self) -> Option<PathBuf> {
        Some(self.state.project.as_ref()?.assets_dir.root().to_owned())
    }

    fn pick_scene_file(&self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_directory(self.assets_root()?)
            .add_filter("RVE Scene", &["rvescene"])
            .add_filter("RVE Prefab", &["rveprefab"])
            .pick_file()
    }

    fn virtual_path_of(&mut self, file: &Path) -> Option<VirtualPath> {
        let project = self.state.project.as_ref()?;
        match project.assets_dir.virtual_path_of(file) {
            Ok(path) => Some(path),
            Err(error) => {
                self.state.log.error(error.to_string());
                None
            }
        }
    }

    fn save(&mut self, choose_path: bool) -> bool {
        if self.state.viewer.is_some() && (!choose_path || self.state.asset_preview()) {
            return match self.save_asset() {
                Ok(()) => true,
                Err(error) => {
                    self.state.log.error(error);
                    false
                }
            };
        }
        if let Err(error) = self.state.save_project_prefabs() {
            self.state.log.error(error);
            return false;
        }
        if self.state.scene.is_none() {
            self.state.log.info("Сохранено");
            return true;
        }
        let existing = self
            .state
            .scene
            .as_ref()
            .and_then(|scene| scene.path().cloned());
        let target = match existing.clone() {
            Some(path) if !choose_path => path,
            _ => {
                let Some(root) = self.assets_root() else {
                    return false;
                };
                let prefab = self
                    .state
                    .scene
                    .as_ref()
                    .is_some_and(|scene| scene.document().is_prefab());
                let kind = if prefab {
                    ("RVE Prefab", "rveprefab", "prefab")
                } else {
                    ("RVE Scene", "rvescene", "scene")
                };
                let Some(file) = rfd::FileDialog::new()
                    .set_directory(root)
                    .add_filter(kind.0, &[kind.1])
                    .set_file_name(format!("{}.{}", kind.2, kind.1))
                    .save_file()
                else {
                    return false;
                };
                let Some(path) = self.virtual_path_of(&file) else {
                    return false;
                };
                path
            }
        };
        match self.save_target(target) {
            Ok(()) => true,
            Err(error) => {
                self.state.log.error(error);
                false
            }
        }
    }

    fn save_target(&mut self, target: VirtualPath) -> Result<(), String> {
        if self.state.asset_preview() {
            return Err("Предпросмотр нельзя сохранить как сцену".into());
        }
        if self.begin_terrain_save(AfterSave::Document(target.clone()))? {
            return Ok(());
        }
        self.write_saved_document(target)
    }
    fn write_saved_document(&mut self, target: VirtualPath) -> Result<(), String> {
        let existing = self.state.scene.as_ref().and_then(|s| s.path().cloned());
        let (Some(project), Some(scene)) = (&self.state.project, &mut self.state.scene) else {
            return Err("project and scene must be open".to_owned());
        };
        let file = project
            .assets_dir
            .resolve(target.as_str())
            .map_err(|error| error.to_string())?;
        scene.save(&file, target.clone())?;
        if let Some(viewer) = &mut self.state.viewer {
            viewer.path = target.as_str().to_owned();
        }
        if !scene.document().is_prefab() {
            self.remember_scene(target.as_str());
        }
        self.state
            .log
            .info(format!("Сохранено {}", target.as_str()));
        if let Some(project) = &self.state.project {
            project.clear_prefabs();
        }
        self.refresh_tree_only();
        self.remove_autosave(existing.as_ref());
        self.remove_autosave(Some(&target));
        if self.state.viewer.is_none() {
            self.schedule_acoustic_bake_after_save();
        }
        Ok(())
    }

    fn refresh_tree_only(&mut self) {
        if let Some(project) = &self.state.project {
            match project.assets_dir.list() {
                Ok(tree) => ui::project_panel::replace_tree(&mut self.state, tree),
                Err(error) => {
                    // Only a successful listing can authorize pruning missing files.
                    self.state.project_previews.reset();
                    self.state.log.error(error.to_string());
                }
            }
        }
    }

    fn acoustic_bake_play_block_reason(&self) -> Option<&'static str> {
        (!self.state.play_in_process && self.acoustic_bake.is_running())
            .then_some("Wait for the acoustic bake to finish before starting embedded Play")
    }

    fn start_play(&mut self) {
        if self.state.is_playing() {
            return;
        }
        if let Some(message) = self.acoustic_bake_play_block_reason() {
            self.state.log.error(message);
            return;
        }
        if !self.state.request_play() {
            if self.state.scripts_job.is_none() && !self.start_scripts_build() {
                self.state.pending_play = false;
            }
            return;
        }
        self.start_play_now();
    }

    fn start_play_now(&mut self) {
        self.state.terrain_generate.close();
        self.state.terrain_geo_import.close();
        self.state.stop_pad_preset_test();
        if self.state.project.is_none() {
            return;
        }
        if let Some(message) = self.acoustic_bake_play_block_reason() {
            self.state.log.error(message);
            return;
        }
        if let Some(scene) = &mut self.state.scene {
            scene.commit_terrain_stroke();
        }
        self.write_autosave();
        match self.begin_terrain_save(AfterSave::Play) {
            Ok(true) => (),
            Ok(false) => self.play_after_terrain_save(),
            Err(error) => self
                .state
                .log
                .error(format!("Не удалось сохранить тирейны перед Play: {error}")),
        }
    }
    fn play_after_terrain_save(&mut self) {
        if self.state.play_in_process {
            self.start_player_process();
            return;
        }
        let Some(project) = &self.state.project else {
            return;
        };
        let play_scene = match select_play_scene(project, self.state.scene.as_ref()) {
            Ok(scene) => scene,
            Err(error) => {
                self.state
                    .log
                    .error(format!("Не удалось загрузить стартовую сцену: {error}"));
                return;
            }
        };
        let editor_scene = play_scene.scene();
        let (prefabs, warnings) =
            match load_play_prefabs(project, self.state.project_prefabs.as_ref(), editor_scene) {
                Ok(scene) => scene,
                Err(error) => {
                    self.state
                        .log
                        .error(format!("Не удалось подготовить сцену для Play: {error}"));
                    return;
                }
            };
        let play_document = editor_scene.view().clone();
        let scene_path = editor_scene.path().cloned();
        let terrains = editor_scene.terrains().clone();
        let mut prefabs = prefabs.with_enabled_scenes(enabled_scene_paths(project));
        let mut world = match World::from_document(&play_document) {
            Ok(world) => world,
            Err(error) => {
                self.state.log.error(error.to_string());
                return;
            }
        };
        if let Err(error) = prefabs.prepare_terrain_physics(&world, editor_scene.terrains()) {
            self.state.log.error(error);
            return;
        }
        if let PlaySceneSource::ProjectStart(document) = play_scene {
            prefabs.render_scene = Some(document);
        }
        if let Err(error) = project.apply_physics_materials(&mut world) {
            self.state.log.error(error);
            return;
        }
        let needs_library = prefabs.has_heavy_scripts()
            || play_document
                .objects
                .iter()
                .any(|object| !object.heavy_scripts.is_empty());
        for warning in warnings {
            self.state.log.push(LogLevel::Warn, warning);
        }
        if needs_library && self.state.library.is_none() {
            if self.state.scripts_path.is_none() {
                self.state.log.error(
                    "В сцене или тяжёлых префабах есть Rust-скрипты, но библиотека не загружена",
                );
                return;
            }
            if !self.load_manual_library() {
                return;
            }
        }
        let Some(project) = &self.state.project else {
            return;
        };
        let protocol = engine_network::protocol_id(&project.settings.id, &project.settings.version);
        let network =
            match self
                .state
                .play_network
                .plan(&project.settings.network, protocol, || {
                    prefabs.network_scene_hash(&play_document, &world)
                }) {
                Ok(network) => network,
                Err(error) => {
                    self.state.log.error(error);
                    return;
                }
            };
        let network_summary = network.as_ref().map(|plan| plan.summary.clone());
        let tuning = gamepad_tuning(&project.settings.input.gamepad);
        let pads = editor_gamepads(&mut self.state.gamepads, tuning);
        pads.begin_session(tuning);
        pads.start_steam(project.settings.steam.map(|s| s.app_id));
        // Play забирает сессию бэкенда у теста пресета.
        self.state.pad_test_session = false;
        let mut ui_images = None;
        let player_save_path = player_save_path(&project.root);
        let mut save_warning = None;
        let mut navigation_warning = None;
        let splash = play_shows_splash(&project.settings, self.state.scene.as_ref()).then(|| {
            crate::play_splash::PlaySplash::new(
                &project.settings.splash,
                &project.resource_handle(),
            )
        });
        let result: Result<PlaySession, String> = (|| {
            project.apply_camera_settings(&mut world)?;
            prefabs.prepare_ui(&world, &project.assets)?;
            prefabs
                .prepare_localization(project.settings.localization.as_ref(), &project.assets)?;
            ui_images = Some(prefabs.ui_images().clone());
            let model_geometry =
                PlaySession::load_model_geometry(&world, &prefabs, &project.assets)?;
            let navigation = crate::nav_bake::load_for_play(
                &project.resource_handle(),
                scene_path.as_ref().map(VirtualPath::as_str),
                &world,
                &model_geometry,
                &terrains,
            )
            .unwrap_or_else(|warning| {
                navigation_warning = Some(warning);
                None
            });
            let animation = crate::viewport::animation::project_bridge(&world, &project.assets);
            let steam_audio_library = project
                .settings
                .audio
                .steam_audio_library_path(&project.root)?;
            let spatializer = match project.settings.audio.spatializer {
                engine_project::AudioSpatializer::Hrtf => engine_audio::Spatializer::Hrtf,
                engine_project::AudioSpatializer::Panning => engine_audio::Spatializer::Panning,
            };
            let mut session = PlaySession::start_with_world_and_physics(
                &play_document,
                world,
                self.state.library.as_ref(),
                &project.settings.input,
                |path| project.read_text(path),
                prefabs,
                model_geometry,
                &project.settings.physics,
                engine_audio::AudioConfig {
                    resources: Some(project.resource_handle()),
                    output: true,
                    mono_output: project.settings.audio.mono_output,
                    steam_audio_library,
                    spatializer,
                    acoustic_group_margin: project.settings.audio.acoustic_group_margin,
                },
                animation,
            )?;
            session.set_fog_quality(project.fog_quality);
            session.set_navigation(navigation);
            let loaded = play_save_schema(&project.settings.save, |path| project.read_text(path))
                .and_then(|schema| session.load_save_file(&player_save_path, &schema));
            if let Err(error) = loaded {
                save_warning = Some(error);
            }
            if let Some(plan) = network {
                session.attach_network(plan)?;
            }
            Ok(session)
        })();
        let acoustic_warning = crate::acoustic_bake::outdated_warning(&self.state);
        for warning in navigation_warning.into_iter().chain(acoustic_warning) {
            self.state.log.warn(warning);
        }
        if let Some(error) = save_warning {
            self.state
                .log
                .warn(format!("Play save data is unavailable: {error}"));
        }
        match result {
            Ok(session) => {
                if let (Some(gpu), Some(images)) = (&mut self.gpu, ui_images.as_ref())
                    && let Err(error) =
                        gpu.game_ui
                            .attach(&mut gpu.renderer, "play:base".to_owned(), images)
                {
                    self.state
                        .log
                        .error(format!("не удалось загрузить игровой UI: {error}"));
                    return;
                }
                self.state.enter_play(session);
                if let Some(splash) = splash {
                    self.state.begin_play_splash(splash);
                }
                self.state.play_cursor.reset();
                play_cursor::focus_game_tab(&mut self.dock);
                self.state.log.info("Play");
                if let Some(summary) = network_summary {
                    self.state.log.info(summary);
                }
            }
            Err(error) => self.state.log.error(error),
        }
    }

    /// Play в отдельном процессе: `rve-player --editor-ipc` читает проект с диска. Библиотека скриптов
    /// передаётся путём к копии, несохранённый список тяжёлых префабов — временным файлом. Редактор
    /// библиотеку на этом пути не загружает: её грузит только Inspector.
    fn start_player_process(&mut self) {
        self.state.stop_pad_preset_test();
        if let Some(warning) = crate::acoustic_bake::outdated_warning(&self.state) {
            self.state.log.warn(warning);
        }
        let Some(project) = &self.state.project else {
            return;
        };
        let root = project.root.clone();
        let editor_scene = open_scene_for_play(self.state.scene.as_ref());
        let splash = play_shows_splash(&project.settings, editor_scene);
        let network = match self
            .state
            .play_network
            .process_arguments(&project.settings.network)
        {
            Ok(network) => network,
            Err(error) => {
                self.state.log.error(error);
                return;
            }
        };
        let (network_args, network_summary, password) = match network {
            Some(network) => (network.args, Some(network.summary), network.password),
            None => (Vec::new(), None, None),
        };
        let program = match std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_owned))
            .ok_or_else(|| "не удалось определить каталог редактора".to_owned())
            .and_then(|dir| play_process::player_program(&dir))
        {
            Ok(program) => program,
            Err(error) => {
                self.state.log.error(error);
                return;
            }
        };
        let scripts = self.state.scripts_path.clone().or_else(|| {
            self.state
                .script_generation
                .as_ref()
                .map(|generation| generation.path.clone())
        });
        // Снимок нужен только для несохранённого списка: сохранённый player читает с диска.
        let snapshot = self
            .state
            .project_prefabs
            .as_ref()
            .filter(|list| list.is_dirty() && list.root() == root);
        let waker: Waker = match self.proxy.clone() {
            Some(proxy) => Arc::new(move || proxy.wake()),
            None => Arc::new(|| {}),
        };
        match spawn_play_process(
            &root,
            scripts.as_deref(),
            snapshot,
            editor_scene,
            splash,
            program,
            &network_args,
            password,
            waker,
        ) {
            Ok(process) => {
                self.state.play_process = Some(process);
                self.state.play_cursor.reset();
                self.state.log.info("Play в отдельном процессе");
                if let Some(summary) = network_summary {
                    self.state.log.info(summary);
                }
            }
            Err(error) => self.state.log.error(error),
        }
    }

    /// Переносит события Play-процесса в Console. Возвращает `true`, если процесс завершился.
    fn take_play_events(&mut self, events: Vec<PlayEvent>) -> bool {
        let mut finished = false;
        for event in events {
            match event {
                PlayEvent::Log { level, text } => self.state.log.push(level, text),
                PlayEvent::Finished { level, message } => {
                    self.state.log.push(level, message);
                    finished = true;
                }
            }
        }
        finished
    }

    /// Опрос из кадра: при завершении процесса редактор возвращается в edit mode, а действие,
    /// отложенное выходом или сменой проекта, выполняется. `true`, если было событие.
    fn poll_play_process(&mut self, now: Instant) -> bool {
        let Some(process) = self.state.play_process.as_mut() else {
            return false;
        };
        let events = process.poll(now);
        if events.is_empty() {
            return false;
        }
        if self.take_play_events(events) {
            self.state.play_process = None;
            if let Some(action) = self.state.play_deferred.take() {
                self.state.action(action);
                self.run_actions();
            }
        }
        true
    }

    /// Выход или смена проекта во время Play-процесса: процесс останавливается, действие выполнится
    /// после его выхода, поэтому окно редактора не закрывается раньше времени. Отложенный выход не
    /// перезаписывается: запрос на закрытие важнее смены проекта.
    fn defer_until_play_process_exits(&mut self, action: Action) {
        self.stop_play();
        if self.state.play_deferred != Some(Action::Exit) {
            self.state.play_deferred = Some(action);
        }
    }

    /// Loads the explicit `--scripts` library used for Inspector schemas and Play.
    fn load_manual_library(&mut self) -> bool {
        if self.state.library.is_some() {
            return true;
        }
        let Some(path) = self.state.scripts_path.clone() else {
            return false;
        };
        // SAFETY: библиотека скриптов — нативный код проекта, явно указанный пользователем.
        match unsafe { ScriptLibrary::load(&path) } {
            Ok(library) => {
                self.state.library = Some(library);
                true
            }
            Err(error) => {
                self.state.log.error(format!("{}: {error}", path.display()));
                false
            }
        }
    }

    fn stop_play(&mut self) {
        if let Some(process) = self.state.play_process.as_mut() {
            let events = process.request_stop(Instant::now());
            self.take_play_events(events);
            return;
        }
        Self::stop_play_session(&mut self.state, self.gpu.as_mut());
    }

    fn stop_play_if_requested(state: &mut EditorState, gpu: Option<&mut GpuState>) -> bool {
        let requested = state
            .play
            .as_mut()
            .is_some_and(PlaySession::take_quit_request);
        if !requested {
            return false;
        }
        state.log.info("Play stopped by script request");
        Self::stop_play_session(state, gpu);
        true
    }

    fn stop_play_session(state: &mut EditorState, gpu: Option<&mut GpuState>) {
        state.pending_play = false;
        if let Some(session) = state.play.take() {
            if let Some(gpu) = gpu {
                gpu.game_ui.release_all(&mut gpu.renderer);
            }
            state.end_play_gamepads();
            let events = session.stop();
            state.log.push_script_events(events);
            state.log.info("Stop");
        }
    }

    fn import(&mut self, files: &[PathBuf]) {
        let Some(project) = &self.state.project else {
            return;
        };
        for file in files {
            match project.assets_dir.import(file, &self.state.current_folder) {
                Ok(path) => self.state.log.info(format!("Импортирован {path}")),
                Err(error) => self.state.log.error(format!("{}: {error}", file.display())),
            }
        }
        self.refresh_tree_only();
    }

    fn run_actions(&mut self) {
        for action in std::mem::take(&mut self.state.actions) {
            if self.state.editor_modal_open() {
                // The dialog dismisses itself before posting its confirmed action.
                continue;
            }
            match action {
                action @ (Action::OpenAsset(_) | Action::CloseAsset | Action::LeaveAsset(_)) => {
                    self.request_asset(action);
                }
                Action::Save => {
                    if !self.state.is_playing() {
                        self.save(false);
                    }
                }
                Action::SaveAs => {
                    if !self.state.is_playing() {
                        self.save(true);
                    }
                }
                Action::SaveAsAt(path) => {
                    if self.state.is_playing() {
                        self.state.log.error("Сначала остановите Play-режим");
                    } else if let Err(error) = self.run_explicit_path_action(Action::SaveAsAt(path))
                    {
                        self.state.log.error(error);
                    }
                }
                Action::BakeAcoustics => {
                    if self.state.is_playing() || self.state.pending_play {
                        self.state
                            .log
                            .error("Stop Play before baking acoustic data");
                    } else if let Err(error) = self
                        .acoustic_bake
                        .start_manual(crate::acoustic_bake::prepare_request(&self.state))
                    {
                        self.state.log.error(error);
                    }
                    self.sync_acoustic_bake_state();
                }
                Action::CancelAcousticBake => {
                    self.acoustic_bake.cancel();
                    self.sync_acoustic_bake_state();
                }
                Action::AssetSaved(path) => {
                    if let Ok(path) = VirtualPath::parse(&path) {
                        self.apply_asset_changes(AssetChanges {
                            paths: [path].into(),
                            ..AssetChanges::default()
                        });
                    }
                }
                Action::AcousticMaterialSaved(path) => {
                    if crate::acoustic_bake::scene_uses_acoustic_material(&self.state, &path) {
                        self.schedule_acoustic_bake_after_material_save();
                    }
                }
                Action::Play if self.state.viewer.is_some() => {
                    self.request_asset(Action::LeaveAsset(Box::new(Action::Play)));
                }
                Action::Play => self.start_play(),
                Action::Stop => self.stop_play(),
                Action::NewProject => {
                    self.state.new_project_dialog =
                        Some(crate::new_project::NewProjectDialog::default());
                }
                Action::CreateProject { name, parent } => {
                    match crate::new_project::create_project(&name, &parent) {
                        Ok(dir) => {
                            self.state.new_project_dialog = None;
                            self.run_guarded(Action::OpenProjectAt(dir));
                        }
                        Err(error) => {
                            if let Some(dialog) = &mut self.state.new_project_dialog {
                                dialog.error = Some(error);
                            }
                        }
                    }
                }
                Action::ImportDialog => {
                    if let Some(files) = rfd::FileDialog::new().pick_files() {
                        self.import(&files);
                    }
                }
                Action::ImportFiles(files) => self.import(&files),
                Action::RefreshTree => self.refresh_tree_only(),
                Action::Clipboard(command) => {
                    crate::clipboard::run(&mut self.state, command, &mut SystemClipboard);
                }
                Action::AssetsRelocated => {
                    self.state.project_previews.changed(&AssetChanges {
                        rescan: true,
                        ..Default::default()
                    });
                    self.invalidate_relocated_assets();
                    self.refresh_tree_only();
                    if let Some(project) = &self.state.project {
                        self.state
                            .materials
                            .refresh_all(project, &self.state.asset_tree);
                    }
                }
                Action::BuildPlayer { with_server } => self.open_build_settings(with_server),
                action @ Action::BuildPlayerAt { .. } => {
                    if self.state.is_playing() {
                        self.state.log.error("Сначала остановите Play-режим");
                    } else {
                        self.run_guarded(action);
                    }
                }
                Action::Discard(then)
                    if matches!(*then, Action::OpenAsset(_) | Action::BuildPlayerAt { .. }) =>
                {
                    // Сборка читает файлы с диска, а open_asset проверяет новый ресурс до замены.
                    self.run_confirmed(*then);
                }
                Action::Discard(then) => {
                    if self.state.viewing_tree() {
                        self.state.tree_document = None;
                        self.state.tree_preview.clear();
                    } else if !self.state.asset_preview() {
                        let scene = self
                            .state
                            .scene
                            .as_ref()
                            .and_then(|scene| scene.path().cloned());
                        self.remove_autosave(scene.as_ref());
                    }
                    self.run_confirmed(*then);
                }
                Action::RestoreAutosave(index) => self.restore_autosave(index),
                Action::DiscardAutosave => self.discard_autosave(),
                Action::KeepAutosave => self.state.recovery_prompt = None,
                Action::RepairProject => {
                    if let Some(dialog) = &mut self.state.project_repair {
                        dialog.phase = crate::project_repair::RepairPhase::Running { done: 0 };
                    }
                }
                Action::OpenProjectUnrepaired => {
                    if let Some(dialog) = self.state.project_repair.take() {
                        if let Err(error) = self.open_project(&dialog.dir, true) {
                            self.state.log.error(error);
                        }
                        for warning in dialog.plan.warnings {
                            self.state.log.push(LogLevel::Warn, warning);
                        }
                    }
                }
                Action::CloseProjectRepair => self.state.project_repair = None,
                Action::SaveTerrain => {
                    if !self.state.is_playing()
                        && let Err(e) = self.begin_terrain_save(AfterSave::Terrain)
                    {
                        self.state.log.error(e);
                    }
                }
                Action::SaveThen(then) => {
                    if self.save(false) {
                        if let Some(job) = &mut self.terrain_writer {
                            job.then = Some(then);
                        } else {
                            self.after_saved(*then);
                        }
                    }
                }
                Action::ApplyToPrefab(id) => {
                    if self.state.is_playing() {
                        self.state.log.error("Сначала остановите Play-режим");
                    } else if let Err(error) = self.apply_to_prefab(&id) {
                        self.state.log.error(error);
                    }
                }
                Action::CreatePrefab(id) => {
                    if self.state.is_playing() {
                        self.state.log.error("Сначала остановите Play-режим");
                    } else {
                        self.run_confirmed(Action::CreatePrefab(id));
                    }
                }
                // Выход и смена проекта во время Play-процесса ждут его завершения. Смена сцены
                // отклоняется, как во встроенном Play: сцена не меняется под запущенной игрой.
                action @ (Action::OpenProject | Action::OpenProjectAt(_) | Action::Exit)
                    if self.state.play_process.is_some() =>
                {
                    self.defer_until_play_process_exits(action);
                }
                action @ (Action::NewScene
                | Action::OpenScene(_)
                | Action::OpenProject
                | Action::OpenProjectAt(_)
                | Action::Exit) => {
                    if action == Action::Exit {
                        self.stop_play();
                    }
                    if self.state.is_playing() {
                        self.state.log.error("Сначала остановите Play-режим");
                    } else {
                        self.run_guarded(action);
                    }
                }
            }
        }
    }

    fn update_title(&mut self, window: &Window) {
        let mut title = "RVE Editor".to_owned();
        if let Some(project) = &self.state.project {
            title.push_str(" — ");
            title.push_str(&project.settings.name);
        }
        if let Some(scene) = self.state.main_scene() {
            title.push_str(" — ");
            title.push_str(scene.path().map_or("untitled", |path| path.as_str()));
            if scene.is_dirty() {
                title.push('*');
            }
        }
        if let Some(viewer) = &self.state.viewer {
            title.push_str(" — ");
            title.push_str(&viewer.path);
            if self.state.viewer_dirty() {
                title.push('*');
            }
        }
        if title != self.window_title {
            window.set_title(&title);
            self.window_title = title;
        }
    }

    /// Передаёт перетаскивание Project системному файловому drag-and-drop.
    fn export_file_drag(&mut self, window: &Window) {
        let Some(payload) = egui::DragAndDrop::payload::<crate::state::AssetDrag>(&self.egui_ctx)
        else {
            return;
        };
        if self.native_drag.is_active() || self.state.project_files.drag_paths().is_empty() {
            return;
        }
        let Some(egui_state) = &mut self.egui_state else {
            return;
        };
        if !crate::file_drag::can_export(&self.egui_ctx, egui_state.egui_input()) {
            return;
        }
        let Some(project) = &self.state.project else {
            return;
        };
        let icon = ui::project_panel::drag_icon(&self.state.asset_tree, &payload.0);
        let export = crate::file_drag::prepare(
            &project.assets_dir,
            self.state.project_files.drag_paths(),
            icon,
        );
        self.state.project_files.cancel_drag();
        crate::file_drag::release_pointer(&self.egui_ctx, egui_state.egui_input_mut());
        let proxy = self.proxy.clone();
        if let Err(error) = export.and_then(|export| {
            self.native_drag.start(window, export, move || {
                if let Some(proxy) = &proxy {
                    proxy.wake();
                }
            })
        }) {
            self.state
                .log
                .error(format!("Не удалось перетащить файлы из редактора: {error}"));
        }
        window.request_redraw();
    }

    /// Рисует кадр; ошибка renderer завершает приложение.
    fn draw_frame(&mut self, window: &Window) -> Result<(), RenderError> {
        self.drain_engine_log();
        let (Some(gpu), Some(egui_state)) = (&mut self.gpu, &mut self.egui_state) else {
            return Ok(());
        };
        if preview_drawable(window)
            && !self
                .state
                .project
                .as_ref()
                .is_some_and(|project| self.preferences.clearing_previews(&project.root))
        {
            let request = self
                .state
                .project_previews
                .poll(&self.egui_ctx, &mut self.state.log);
            gpu.thumbnail.poll(
                &mut gpu.renderer,
                None,
                self.state.project_previews.pending(),
            );
            if let Some(request) = request {
                gpu.thumbnail.begin(&mut gpu.renderer, request);
            }
        }
        self.state
            .previews
            .upload(&mut gpu.renderer, &mut self.bridge, &mut self.state.log)?;
        self.state
            .icons
            .upload(&mut gpu.renderer, &mut self.bridge)?;
        if self.state.viewport_texture.is_none() {
            self.state.viewport_texture = Some(self.bridge.register_viewport(gpu.scene.viewport));
        }
        if self.state.game_viewport_texture.is_none() {
            self.state.game_viewport_texture =
                Some(self.bridge.register_viewport(gpu.scene.game_viewport));
        }
        // Вкладка может быть в доке, но скрытой: viewport нужен только когда панель видна.
        if self.state.project.is_some() && self.state.material_preview.visible {
            let viewport = gpu
                .scene
                .ensure_material_preview_viewport(&mut gpu.renderer)?;
            if self.state.material_preview_texture.is_none() {
                self.state.material_preview_texture = Some(self.bridge.register_viewport(viewport));
            }
        }
        if self.state.project.is_some() && self.state.tree_preview.view.visible {
            let viewport = gpu.scene.tree_preview.ensure_viewport(&mut gpu.renderer)?;
            if self.state.tree_preview.texture.is_none() {
                self.state.tree_preview.texture = Some(self.bridge.register_viewport(viewport));
            }
        }

        self.latency_frame = self.latency_frame.saturating_add(1);
        let frame_id = self.latency_frame;
        if let Some(latency) = self.latency.as_ref() {
            // Свёрнутое или нулевое окно не делает present, и сон дождался бы таймаута каждый кадр.
            let size = window.inner_size();
            let presentable =
                size.width != 0 && size.height != 0 && window.is_minimized() != Some(true);
            if self.continuous_redraw && presentable {
                latency.sleep();
            }
            latency.marker(frame_id, LatencyMarker::SimulationStart);
        }
        let mut raw_input = egui_state.take_egui_input(window);
        #[cfg(windows)]
        if !raw_input.hovered_files.is_empty()
            && let Some(position) =
                crate::file_drag::external_hover_position(window, self.egui_ctx.pixels_per_point())
        {
            raw_input.events.push(egui::Event::PointerMoved(position));
        }
        if cfg!(target_os = "macos") {
            crate::gestures::remap_control_click(&mut raw_input.events, &mut self.control_click);
        }
        let egui_events = raw_input.events.clone();
        let console_lines = if self.state.console_open {
            snapshot_console_lines(&self.state)
        } else {
            Vec::new()
        };
        let command_catalog = self
            .state
            .play
            .as_ref()
            .map_or_else(CommandCatalog::default, |play| play.command_catalog());
        let state = &mut self.state;
        let dock = &mut self.dock;
        let preferences = &mut self.preferences;
        let mcp_settings = &self.user_settings.mcp;
        let mcp_status = self.mcp_host.status().clone();
        let console_overlay = &mut self.console_overlay;
        let console_open = state.console_open;
        let window_focused = self.window_focused;
        let mut console_output = Default::default();
        let mut cursor_request = None;
        let mut output = self.egui_ctx.run_ui(raw_input, |ui| {
            state.pad_test.visible = false;
            ui::show_with_mcp(ui, state, dock, preferences, mcp_settings, &mcp_status);
            if state.pad_test_session && (!state.pad_test.visible || !window_focused) {
                state.stop_pad_preset_test();
            }
            cursor_request = play_cursor::sync(ui.ctx(), state, dock, window_focused);
            if !state.editor_modal_open()
                && console_open
                && let Some(rect) = state.game_view.rect
            {
                console_output = ui::appearance::with_game_selection(ui.ctx(), || {
                    console_overlay.show(ui.ctx(), rect, &console_lines, &command_catalog)
                });
            }
            if console_output.toggled {
                state.console_open = console_overlay.is_open();
            }
            state.text_focused_last_frame = ui.ctx().egui_wants_keyboard_input();
        });
        if let Some(pick) = self.state.pending_pick.take() {
            // GPU ещё хранит глубину последнего отправленного кадра Scene, к которому относится щелчок.
            let mut depth = |uv| {
                gpu.renderer
                    .viewport_depth(gpu.scene.viewport, uv)
                    .map_err(|error| error.to_string())
            };
            pick.apply(&mut self.state, Some(&mut depth));
        }
        // После интерфейса: правка этого кадра сразу уходит в сборку, а скрытое окно не собирает.
        if self.state.tree_preview.view.visible
            && let (Some(document), Some(project)) =
                (&self.state.tree_document, &self.state.project)
            && self
                .state
                .tree_preview
                .update(&document.tree, &project.assets)
        {
            window.request_redraw();
        }
        // Project can complete an internal relocation during egui drawing. Retire old
        // asynchronous jobs before this frame submits another viewport draw with new paths.
        if self
            .state
            .actions
            .iter()
            .any(|action| matches!(action, Action::AssetsRelocated))
            && let Some(project) = &self.state.project
        {
            gpu.scene.restart_asset_readers(project);
            self.state.model_loader.restart(project.assets.clone());
        }
        if let Some(command) = console_output.submitted {
            submit_console_command(&mut self.state, &command);
            window.request_redraw();
        }
        if let (Some(request), Some(proxy)) = (cursor_request, &self.proxy) {
            proxy.set_cursor(request);
        }
        egui_state.handle_platform_output(window, std::mem::take(&mut output.platform_output));
        let repaint_delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);

        self.bridge
            .managed
            .apply_updates(&output.textures_delta, &mut gpu.renderer)?;
        let pixels_per_point = output.pixels_per_point;
        let shapes = std::mem::take(&mut output.shapes);
        let primitives = self.egui_ctx.tessellate(shapes, pixels_per_point);
        let meshes: Vec<ConvertedMesh<'_>> = self.bridge.convert(&primitives, pixels_per_point);
        let ui_primitives: Vec<UiPrimitive<'_>> =
            meshes.iter().map(ConvertedMesh::primitive).collect();

        if let Some(latency) = self.latency.as_ref() {
            latency.marker(frame_id, LatencyMarker::InputSample);
        }
        let game_focused = self
            .dock
            .find_active_focused()
            .is_some_and(|(_, tab)| *tab == Tab::Game);
        let egui_text_focused = self.egui_ctx.egui_wants_keyboard_input();
        let ui_accepting = self.window_focused
            && game_focused
            && !self.state.console_open
            && self
                .state
                .play
                .as_ref()
                .is_some_and(|play| !play.is_paused());
        let text_accepting = ui_accepting && !egui_text_focused;
        let pointer = self
            .egui_ctx
            .input(|input| input.pointer.hover_pos())
            .and_then(|pos| {
                game_view_pointer(&self.state.game_view, pos, self.egui_ctx.pixels_per_point())
            });
        let text = crate::input::ui_text_events(&egui_events, text_accepting);
        let ui_tick = UiTick {
            accepting: ui_accepting,
            pointer,
            screen_px: self.state.game_view.size,
            text,
        };
        let pads_accepted = ui_accepting;
        apply_play_scene_request(&mut self.state);
        apply_play_platform_requests(&mut self.state, run_play_file_dialog);
        let splash_shown = self.state.advance_play_splash(Instant::now());
        let play_error = self
            .state
            .play
            .as_mut()
            .filter(|_| !splash_shown)
            .and_then(|play| {
                if let Some(gamepads) = self.state.gamepads.as_mut() {
                    play.poll_gamepads(gamepads, pads_accepted);
                }
                play.update_ui_input(ui_tick);
                play.tick().err()
            });
        if play_error.is_none() {
            Self::stop_play_if_requested(&mut self.state, Some(gpu));
        }
        let game_ime = self
            .state
            .play
            .as_ref()
            .is_some_and(|play| ui_accepting && play.ui_text_focused());
        window.set_ime_allowed(egui_state.allow_ime() || game_ime);
        if play_error.is_none()
            && let Some(play) = self.state.play.as_ref()
            && !play.is_paused()
        {
            self.state.profile.record_play(play.last_step());
        }
        if let Some(error) = play_error {
            self.state.log.error(error);
            if let Some(session) = self.state.play.take() {
                gpu.game_ui.release_all(&mut gpu.renderer);
                self.state.end_play_gamepads();
                self.state.log.push_script_events(session.stop());
                self.state.log.info("Stop");
            }
        } else if let Some(play) = &mut self.state.play {
            let events = play.drain_events();
            self.state.log.push_script_events(events);
            for warning in play
                .drain_audio_warnings()
                .into_iter()
                .chain(play.drain_animation_warnings())
                .chain(play.drain_physics_warnings())
            {
                self.state.log.push(LogLevel::Warn, warning);
            }
        }
        if let Some(play) = &mut self.state.play {
            for owner in play.drain_ui_detach() {
                gpu.game_ui.detach(&mut gpu.renderer, &owner);
            }
            for (owner, images) in play.drain_ui_images() {
                gpu.game_ui.attach(&mut gpu.renderer, owner, &images)?;
            }
        }

        // Камера могла сместиться к новой модели: гизмо и маркеры нужно перестроить.
        // Пока модель загружается, кадр запросит готовность загрузки, а не этот флаг.
        let framing = self.state.pending_frame.is_some();
        if let Some(latency) = self.latency.as_ref() {
            latency.marker(frame_id, LatencyMarker::SimulationEnd);
        }
        gpu.renderer.set_latency_frame(frame_id);
        let game_paint = self
            .state
            .play
            .as_mut()
            .map(PlaySession::ui_paint)
            .unwrap_or_else(|| engine_gui::paint::UiPaint {
                draw_list: Arc::default(),
                atlas: Arc::default(),
            });
        gpu.game_ui.sync(&mut gpu.renderer, &game_paint)?;
        let game_ui_primitives = gpu.game_ui.primitives(&game_paint);
        let GpuState {
            renderer, scene, ..
        } = gpu;
        let mut terrain_generate = std::mem::take(&mut self.state.terrain_generate);
        let thumbnail = gpu.thumbnail.frame();
        let result = render_scene_frame(
            renderer,
            thumbnail.as_ref().map(|(id, frame)| (*id, frame)),
            scene,
            &mut self.state,
            &mut terrain_generate,
            &ui_primitives,
            &game_ui_primitives,
        );
        self.state.terrain_generate = terrain_generate;
        let (status, shading_animating) = result?;
        if status == FrameStatus::Presented && thumbnail.is_some() {
            gpu.thumbnail.presented();
        }
        if !self.state.material_preview.visible {
            if let Some(texture) = self.state.material_preview_texture.take() {
                self.bridge.unregister(texture);
            }
            gpu.scene
                .free_material_preview_viewport(&mut gpu.renderer)?;
        }
        if !self.state.tree_preview.view.visible {
            if let Some(texture) = self.state.tree_preview.texture.take() {
                self.bridge.unregister(texture);
            }
            gpu.scene.tree_preview.release(&mut gpu.renderer)?;
        }
        let framing = framing && self.state.pending_frame.is_none();

        self.bridge
            .managed
            .apply_frees(&output.textures_delta, &mut gpu.renderer)?;
        output.textures_delta.clear();
        #[cfg(windows)]
        self.sync_native_backdrop();

        // Пропущенный кадр не показал обновление, поэтому он повторяется.
        // Сплешскрины идут при сессии на паузе, но им тоже нужны кадры.
        let playing_now = self
            .state
            .play
            .as_ref()
            .is_some_and(|play| !play.is_paused())
            || self.state.play_splash.is_some();
        let size = window.inner_size();
        let skipped = status == FrameStatus::Skipped && size.width != 0 && size.height != 0;
        // Превью проигрывается без Play: кадры нужны, пока оно идёт.
        let previewing = !self.state.is_playing() && self.state.animation_preview.is_animating();
        self.continuous_redraw = playing_now || previewing;
        if playing_now || previewing || skipped || framing || repaint_delay.is_zero() {
            window.request_redraw();
            self.repaint_at = None;
        } else {
            // Live Lit previews (water ripples, moving fog) wake on demand; other scenes stay idle.
            let delay = if shading_animating && window.is_minimized() != Some(true) {
                repaint_delay.min(PREVIEW_POLL)
            } else {
                repaint_delay
            };
            self.repaint_at = Instant::now().checked_add(delay);
        }
        Ok(())
    }

    #[cfg(windows)]
    fn sync_native_backdrop(&mut self) {
        use crate::window_backdrop::Effect;

        if self.native_backdrop.is_none() {
            return;
        }
        let Some(gpu) = &self.gpu else {
            return;
        };
        let effect = match gpu.renderer.premultiplied_window_alpha() {
            Some(true) => Effect::SystemMaterial,
            Some(false) => Effect::UnsupportedSurface,
            None => Effect::PendingSurface,
        };
        if effect == self.preferences.backdrop.effect {
            return;
        }
        self.preferences.backdrop.effect = effect;
        let device = &gpu.renderer.capabilities().device_name;
        match effect {
            Effect::SystemMaterial => {
                self.state.log.info(format!(
                    "Window backdrop: {} with premultiplied Vulkan alpha ({device}). Windows controls the visible effect.",
                    self.preferences.backdrop.requested.label(),
                ));
            }
            Effect::UnsupportedSurface => {
                // The frame which changes swapchains is skipped; restore DWM before the
                // next frame can paint the ordinary Solid shell.
                if let Some(mut native) = self.native_backdrop.take()
                    && let Err(error) = native.restore_original()
                {
                    self.state.log.push(
                        LogLevel::Warn,
                        format!("Could not restore the original native window backdrop: {error}"),
                    );
                }
                self.state.log.push(
                    LogLevel::Warn,
                    format!(
                        "Window backdrop: using Solid; {device} did not enable a premultiplied 8-bit Vulkan window swapchain."
                    ),
                );
            }
            _ => {}
        }
    }

    fn drain_engine_log(&mut self) {
        let lines = self
            .engine_log
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take_lines();
        for line in lines {
            let level = match line.level {
                ConsoleLevel::Info => LogLevel::Info,
                ConsoleLevel::Warn => LogLevel::Warn,
                ConsoleLevel::Error => LogLevel::Error,
            };
            self.state.log.push(level, line.text);
        }
    }
}

pub(crate) fn console_modal_open(state: &EditorState) -> bool {
    state.editor_modal_open()
        || state.unsaved_prompt.is_some()
        || state.project_dialog.is_some()
        || state.new_project_dialog.is_some()
        || state.recovery_prompt.is_some()
        || state.external_scene_prompt.is_some()
        || state.apply_prompt.is_some()
}

fn toggle_console(state: &mut EditorState, overlay: &mut ConsoleOverlay) -> bool {
    if console_modal_open(state) {
        return false;
    }
    state.console_open = !state.console_open;
    overlay.set_open(state.console_open);
    true
}

fn snapshot_console_lines(state: &EditorState) -> Vec<ConsoleLine> {
    state
        .log
        .entries()
        .map(|entry| ConsoleLine {
            level: match entry.level {
                LogLevel::Info => ConsoleLevel::Info,
                LogLevel::Warn => ConsoleLevel::Warn,
                LogLevel::Error => ConsoleLevel::Error,
            },
            source: "editor".to_owned(),
            text: entry.message.clone(),
        })
        .collect()
}

fn submit_console_command(state: &mut EditorState, text: &str) {
    let command = match parse_command_line(text) {
        Ok(command) => command,
        Err(error) => {
            state.log.info(format!("> {text}"));
            state.log.error(error.to_string());
            return;
        }
    };
    if command.name == "clear" {
        if !command.args.is_empty() {
            state.log.info(format!("> {text}"));
            state.log.error("usage: clear");
            return;
        }
        state.log.clear();
        state.log.info(format!("> {text}"));
        return;
    }

    state.log.info(format!("> {text}"));
    if command.name == "help" {
        if command.args.len() > 1 {
            state.log.error("usage: help [prefix]");
            return;
        }
        let catalog = state
            .play
            .as_ref()
            .map_or_else(CommandCatalog::default, |play| play.command_catalog());
        let entries = catalog.help(command.args.first().map_or("", String::as_str));
        if entries.is_empty() {
            state.log.info("no commands match the prefix");
        } else {
            for entry in entries {
                state.log.info(entry);
            }
        }
        return;
    }

    let Some(play) = &mut state.play else {
        let message = if state.play_process.is_some() {
            "консоль недоступна для Play в отдельном процессе"
        } else {
            "доступно только в Play"
        };
        state.log.error(message);
        return;
    };
    let result = play.execute_command(&command);
    state.log.push_script_events(play.drain_events());
    if let Err(error) = result {
        state.log.error(error.to_string());
    }
}

/// Запуск `rve-player --editor-ipc`. `snapshot` — несохранённый список префабов: он пишется во
/// временный файл `--prefab-catalog`, который удаляется после выхода процесса или при сбое запуска.
/// Библиотека скриптов сюда только передаётся путём; редактор её не загружает.
#[allow(clippy::too_many_arguments)]
fn spawn_play_process(
    root: &Path,
    scripts: Option<&Path>,
    snapshot: Option<&ProjectPrefabs>,
    editor_scene: Option<&EditorScene>,
    splash: bool,
    program: PathBuf,
    network_args: &[String],
    password: Option<String>,
    waker: Waker,
) -> Result<PlayProcess, String> {
    let mut temp_files = Vec::new();
    let prefab_catalog = if snapshot.is_some() {
        let path = write_play_catalog(root, snapshot)?;
        temp_files.push(path.clone());
        Some(path)
    } else {
        None
    };
    let scene = match editor_scene
        .map(|scene| {
            let (path, virtual_path) = write_play_scene_snapshot(root, scene)?;
            temp_files.push(path.clone());
            copy_play_sidecars(root, scene, &path, &mut temp_files)?;
            Ok::<_, String>(virtual_path)
        })
        .transpose()
    {
        Ok(scene) => scene,
        Err(error) => {
            for path in &temp_files {
                let _ = std::fs::remove_file(path);
            }
            return Err(error);
        }
    };
    let launch = PlayerLaunch {
        program,
        args: play_process::player_args(
            root,
            &player_save_path(root),
            scripts,
            prefab_catalog.as_deref(),
            network_args,
        ),
        password,
        scene,
        splash,
        temp_files: temp_files.clone(),
        env: Vec::new(),
    };
    PlayProcess::spawn(launch, Instant::now(), waker).map_err(|error| {
        for path in &temp_files {
            let _ = std::fs::remove_file(path);
        }
        format!("не удалось запустить rve-player: {error}")
    })
}

fn write_play_scene_snapshot(
    root: &Path,
    scene: &EditorScene,
) -> Result<(PathBuf, String), String> {
    let text = scene
        .document()
        .to_toml()
        .map_err(|error| error.to_string())?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let file_name = crate::play_scenes::file_name(std::process::id(), nanos);
    let virtual_path = VirtualPath::parse(&file_name).map_err(|error| error.to_string())?;
    let path = root.join("Assets").join(&file_name);
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok((path, virtual_path.as_str().to_owned()))
}

/// Копирует к снимку сцены её навигационную сетку и запечённую акустику: player ищет их рядом со
/// сценой, которую открыл, и сверяет с ней. Непригодные из-за несохранённых правок или
/// отсутствующие файлы он заменяет предупреждением и акустикой реального времени. Созданные файлы
/// попадают в `copies` сразу, чтобы ошибка следующего не оставила их в проекте.
fn copy_play_sidecars(
    root: &Path,
    scene: &EditorScene,
    snapshot: &Path,
    copies: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let Some(path) = scene.path() else {
        return Ok(());
    };
    let scene_file = root.join("Assets").join(path.as_str());
    let has_probes = scene
        .view()
        .objects
        .iter()
        .any(|object| object.acoustic_probes.is_some());
    type Sidecar = fn(&Path) -> Option<PathBuf>;
    let sidecars: [(bool, Sidecar); 2] = [
        (
            scene.document().navigation.is_some(),
            engine_nav_scene::sidecar_path,
        ),
        (has_probes, engine_audio::acoustic_bake_sidecar_path),
    ];
    for (_, sidecar) in sidecars.iter().filter(|(used, _)| *used) {
        let (Some(source), Some(target)) = (sidecar(&scene_file), sidecar(snapshot)) else {
            continue;
        };
        if source.is_file() {
            copies.push(target.clone());
            std::fs::copy(&source, &target)
                .map_err(|error| format!("{}: {error}", source.display()))?;
        }
    }
    Ok(())
}

/// Снимок несохранённого списка тяжёлых префабов для `--prefab-catalog`. Файл живёт в каталоге
/// `.rve/editor/play` и удаляется, когда процесс Play завершился.
fn write_play_catalog(root: &Path, edited: Option<&ProjectPrefabs>) -> Result<PathBuf, String> {
    let text = play_catalog(root, edited)?.to_toml()?;
    let dir = root.join(".rve/editor/play");
    std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let path = dir.join(format!("prefabs-{}-{nanos}.rveprefabs", std::process::id()));
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

fn editor_log_buffer() -> Arc<Mutex<ConsoleBuffer>> {
    static BUFFER: OnceLock<Arc<Mutex<ConsoleBuffer>>> = OnceLock::new();
    let buffer = Arc::clone(BUFFER.get_or_init(|| Arc::new(Mutex::new(ConsoleBuffer::default()))));
    let _ = install_logger(Some(buffer.clone()));
    buffer
}

/// Скиннинг и превью аниматоров кадра. Во время Play мост ведёт сессия, и кадр только
/// синхронизирует экземпляры скиннинга. В режиме редактирования мост ведёт превью выбранного
/// объекта: оно не меняет документ и не запускает скрипты.
fn sync_animation_frame(
    renderer: &mut Renderer,
    scene: &mut SceneRenderer,
    parts: &mut crate::state::FrameParts<'_>,
    playing: bool,
) -> Result<(), RenderError> {
    if playing {
        scene.sync_skins(renderer, parts.world)?;
        let mut warnings = Vec::new();
        scene.report_palette_mismatches(parts.animation, &mut warnings);
        for warning in warnings {
            parts.log.push(LogLevel::Warn, warning);
        }
        return Ok(());
    }
    parts.animation_preview.retarget(parts.selected.as_deref());
    let object = parts
        .selected
        .as_deref()
        .and_then(|id| parts.world.handle(id))
        .filter(|handle| {
            parts
                .world
                .animator(*handle)
                .is_some_and(|animator| !animator.inherit_pose)
        });
    let mut warnings = Vec::new();
    let preview = object.map(|handle| (handle, &mut *parts.animation_preview));
    scene.sync_animation(
        renderer,
        &parts.project.assets,
        &*parts.models,
        &*parts.world,
        preview,
        &mut warnings,
    )?;
    for warning in warnings {
        parts.log.push(LogLevel::Warn, warning);
    }
    *parts.animation_status = match object {
        Some(handle) => {
            let motion = parts.animation_preview.motion.as_deref();
            let mut status = scene.preview_status(handle, motion);
            status.object = parts.selected.clone();
            status
        }
        None => Default::default(),
    };
    Ok(())
}

/// Кадр с видимыми панелями Scene и Game. Без мира сцены рисуется только интерфейс.
fn render_scene_frame(
    renderer: &mut Renderer,
    thumbnail: Option<(ViewportId, &Frame<'_>)>,
    scene: &mut SceneRenderer,
    state: &mut EditorState,
    terrain_generate: &mut crate::terrain_generate::TerrainGenerateManager,
    ui: &[UiPrimitive<'_>],
    game_ui: &[UiPrimitive<'_>],
) -> Result<(FrameStatus, bool), RenderError> {
    let window_clear = if state.backdrop_dock_gaps {
        [0.0; 4]
    } else {
        WINDOW_CLEAR
    };
    scene
        .projector_videos
        .sync_scene(state.video_scene(), renderer);
    let drawable = |view: crate::state::SceneViewInfo| {
        (view.visible && view.size[0] > 0 && view.size[1] > 0).then_some(view.size)
    };
    let scene_size = drawable(state.scene_view);
    let game_size = drawable(state.game_view);
    let preview_size = (state.material_preview.visible
        && state.material_preview.size[0] > 0
        && state.material_preview.size[1] > 0)
        .then_some(state.material_preview.size);
    let scene_debug_view = state.scene_view.debug_view;
    let game_debug_view = state.game_view.debug_view;
    let offscreen_capture = state
        .mcp_capture
        .as_ref()
        .is_some_and(capture::CaptureJob::wants_offscreen_frame);
    let preview_time = scene.preview_time();
    let tree_preview =
        scene
            .tree_preview
            .prepare(renderer, &mut state.tree_preview, preview_time)?;
    if !capture::needs_scene_frame(scene_size.is_some(), game_size.is_some(), offscreen_capture)
        && preview_size.is_none()
        && tree_preview.is_none()
    {
        scene.finish_motion_frame([false; 3], false);
        return render_ui_only(renderer, ui, thumbnail, window_clear).map(|status| (status, false));
    }
    let scene_material_drag = if state.is_playing() || scene_size.is_none() {
        None
    } else {
        state.scene_material_drag.clone()
    };
    let capture_frame = state
        .mcp_capture
        .as_ref()
        .and_then(capture::CaptureJob::offscreen_frame);
    let preview_asset = state
        .inspected_material()
        .map(str::to_owned)
        .or_else(|| state.material_preview_asset.clone());
    let preview_primitive = state.material_preview_primitive;
    let preview_yaw = state.material_preview_yaw;
    let preview_pitch = state.material_preview_pitch;
    let preview_zoom = state.material_preview_zoom;
    let playing = state.is_playing();
    let placement_preview = state
        .placement_preview
        .as_ref()
        .filter(|_| !playing && scene_size.is_some())
        .cloned();
    let game_camera_id = state.game_camera.clone();
    // Сетка нужна только панели Scene вне Play-режима.
    let grid = scene_size
        .filter(|_| !playing && state.scene_view.show_grid)
        .map(|_| (state.camera.eye_point(), state.camera.distance));
    let pending_frame = state.pending_frame.take();
    // Модель ещё разбирается в фоне: наведение камеры ждёт её готовности.
    let mut still_loading = None;
    let (
        scene_frame,
        game_camera,
        game_settings,
        game_post,
        game_screen_shaders,
        capture_screen_shaders,
        game_camera_handle,
        has_light,
        frame_target,
        placement_bounds,
    ) = {
        let Some(mut parts) = state.frame_parts() else {
            scene.finish_motion_frame([false; 3], false);
            return render_ui_only(renderer, ui, thumbnail, window_clear)
                .map(|status| (status, false));
        };
        scene.sync_assets(
            renderer,
            parts.project,
            parts.world,
            parts.models,
            parts.loader,
            parts.log,
            placement_preview.as_ref(),
        )?;
        let placement_bounds = scene.placement_bounds();
        sync_animation_frame(renderer, scene, &mut parts, playing)?;
        let (scene_frame, warnings) = parts.world.build_frame();
        for warning in warnings {
            parts.log.push(
                LogLevel::Warn,
                format!(
                    "{}: {}: {}",
                    warning.source, warning.object_id, warning.message
                ),
            );
        }
        scene.sync_terrain_preview(
            renderer,
            parts.project,
            parts.scene,
            terrain_generate,
            parts.log,
        )?;
        let game_camera_handle = game_view::camera_handle(parts.world, game_camera_id.as_deref());
        let game_camera = parts
            .world
            .world_camera_of(game_camera_handle)
            .unwrap_or(scene_frame.world_camera);
        let game_settings = parts
            .world
            .camera_settings(game_camera_handle)
            .copied()
            .unwrap_or_default();
        let game_post = parts
            .world
            .post_process(game_camera_handle)
            .cloned()
            .unwrap_or_default();
        let has_light = parts
            .world
            .objects()
            .iter()
            .any(|object| object.directional_light.is_some());
        let frame_target = pending_frame.and_then(|id| {
            let object = parts.world.object_by_id(&id)?;
            let path = object.mesh_renderer.as_ref()?.model.as_str();
            let Some(model) = parts.models.get(path) else {
                if parts.loader.is_pending(path) {
                    still_loading = Some(id.clone());
                }
                return None;
            };
            object_sphere(parts.world, object.handle, model.bounds()?)
        });
        // Экранные шейдеры берёт камера, которую показывает Game-вид, а не активная камера сцены.
        let game_screen_shaders = parts
            .world
            .screen_shaders(game_camera_handle)
            .map(<[_]>::to_vec)
            .unwrap_or_default();
        // Кадр захвата использует шейдеры своей камеры: как Game-вид, камера объекта или ничего для Scene.
        let capture_screen_shaders = capture_frame.as_ref().map_or_else(Vec::new, |frame| {
            capture::screen_shaders_for(&frame.camera, &game_screen_shaders, &*parts.world)
        });
        (
            scene_frame,
            game_camera,
            game_settings,
            game_post,
            game_screen_shaders,
            capture_screen_shaders,
            game_camera_handle,
            has_light,
            frame_target,
            placement_bounds,
        )
    };
    state.placement_preview_bounds = placement_bounds;
    ui::asset_viewer::fit(state);
    state.pending_frame = still_loading;
    if let Some(project) = state.project.as_ref() {
        scene.sync_screen_shaders(
            renderer,
            project,
            &game_screen_shaders,
            &mut state.screen_shader_errors,
        );
        scene.sync_screen_shaders(
            renderer,
            project,
            &capture_screen_shaders,
            &mut state.screen_shader_errors,
        );
        scene.sync_color_lut(renderer, project, &game_post, &mut state.log);
        scene.sync_color_lut(renderer, project, &state.scene_post, &mut state.log);
    }
    if let Some((center, radius)) = frame_target
        && state.camera.needs_framing(center, radius)
    {
        state.camera.focus(center, radius);
    }
    state.terrain_preview_segments.clear();
    if let (Some(preview), Some((slot, desc))) = (
        terrain_generate.preview(),
        terrain_generate.preview_source(),
    ) {
        let path = state
            .scene
            .as_ref()
            .and_then(|s| s.terrains().by_slot(slot))
            .map(|e| e.path());
        for instance in &scene_frame.terrains {
            if Some(instance.path.as_str()) != path {
                continue;
            }
            state.terrain_preview_segments.push((
                instance.position,
                preview.outline(desc).into_iter().collect(),
            ));
        }
    }
    // Scene и в Play смотрит камерой редактора: игровую камеру показывает только Game.
    let scene_camera = state.camera.world_camera();
    let scene_settings = CameraSettings::default();
    let scene_post = state.scene_post.clone();

    let particle_commands = state
        .play
        .as_mut()
        .map(PlaySession::take_particle_commands)
        .unwrap_or_default();
    let particle_dt = state.play.as_mut().map(PlaySession::take_particle_dt);
    let scene_time = state
        .play
        .as_ref()
        .map_or(preview_time, PlaySession::scene_time);
    let paused = state.play.as_ref().is_some_and(PlaySession::is_paused);
    let fog_quality = match (&state.play, &state.project) {
        (Some(play), _) => play.fog_quality(),
        (None, Some(project)) => project.fog_quality,
        (None, None) => engine_scene::FogQuality::default(),
    };
    state.probes.sync_scene(
        playing,
        scene_frame.reflection_probes.first().map(|p| p.scene),
    );
    let dragging =
        state.gizmo_drag.is_some() || placement_preview.is_some() || scene_material_drag.is_some();
    let reflection_probes: Vec<_> = scene_frame
        .reflection_probes
        .iter()
        .map(engine_scene_render::reflection_probe)
        .collect();
    let mut priorities = std::collections::BTreeMap::new();
    if let Some(play) = &state.play
        && let Some(doc) = play.render_scene().or(state.scene.as_ref())
    {
        for e in doc.terrains().iter() {
            let near = play.terrain_priority(e.path());
            if !near.is_empty() {
                priorities.insert(e.slot(), near.to_owned());
            }
        }
    } else if let Some((slot, coord)) = state.terrain_tools.hover {
        priorities.insert(slot, vec![coord]);
    }
    let Some(parts) = state.frame_parts() else {
        // Retain particle commands when this frame has no world to consume them.
        if let Some(play) = state.play.as_mut() {
            play.restore_particle_commands(particle_commands);
            if let Some(particle_dt) = particle_dt {
                play.restore_particle_dt(particle_dt);
            }
        }
        scene.finish_motion_frame([false; 3], false);
        return render_ui_only(renderer, ui, thumbnail, window_clear).map(|status| (status, false));
    };
    let capture_camera = capture_frame
        .as_ref()
        .and_then(|frame| match &frame.camera {
            capture::CameraChoice::Editor => Some(capture::CaptureCamera {
                camera: scene_camera,
                settings: scene_settings,
                post: scene_post.clone(),
                scene_like: true,
            }),
            capture::CameraChoice::Game => Some(capture::CaptureCamera {
                camera: game_camera,
                settings: game_settings,
                post: game_post.clone(),
                scene_like: false,
            }),
            capture::CameraChoice::Object(id) => capture::object_camera(&*parts.world, id),
        });
    let terrain_cameras = [
        scene_camera,
        game_camera,
        capture_camera.as_ref().map_or(game_camera, |c| c.camera),
    ];
    let cameras = &terrain_cameras[..2 + usize::from(capture_camera.is_some())];
    let terrain_frames = scene.sync_terrains(
        renderer,
        parts.project,
        parts.scene,
        crate::viewport::render::TerrainViews {
            instances: &scene_frame.terrains,
            cameras,
            priorities: &priorities,
        },
        parts.log,
    )?;
    let mut scene_terrain_frames = scene.scene_terrain_frames(parts.scene, &scene_frame.terrains);
    scene.sync_compression(
        renderer,
        parts.project,
        parts.scene,
        parts.compression,
        playing || scene_size.is_none(),
        &mut scene_terrain_frames,
    );
    // An offscreen capture must never return the preceding camera's window.
    // Warmup advances only when its own terrain demand has been published.
    let capture_camera = capture_camera.filter(|_| !scene.terrain_views_pending());
    if let Some(camera) = &capture_camera {
        scene.sync_color_lut(renderer, parts.project, &camera.post, parts.log);
    }
    // Каждый вид получает сцену в координатах около собственного глаза.
    let mut scene_world = ViewScene::new(&scene_frame, scene_camera, fog_quality);
    let mut game_world = ViewScene::new(&scene_frame, game_camera, fog_quality);
    let mut capture_world = capture_camera
        .as_ref()
        .map(|camera| ViewScene::new(&scene_frame, camera.camera, fog_quality));
    let bake_probes = [
        (scene_size, scene.viewport),
        (game_size, scene.game_viewport),
    ]
    .into_iter()
    .zip(parts.probes.requested)
    .any(|((size, viewport), requested)| {
        size.is_some()
            && (requested || renderer.probe_bake_pending(Some(viewport), &reflection_probes))
    }) || capture_world.is_some() && !reflection_probes.is_empty();
    scene.begin_motion_frame(game_camera_handle, playing);
    scene.build_draws(
        renderer,
        parts.project,
        parts.materials,
        parts.log,
        preview_asset.as_deref(),
        scene_material_drag.as_ref(),
        parts.world,
        &scene_frame,
        &particle_commands,
        &scene_terrain_frames,
        &terrain_frames,
        scene_time,
        particle_dt,
        &scene_world,
        &game_world,
        capture_world.as_ref(),
        grid,
        parts.animation,
        bake_probes,
    )?;
    let shown_scene = scene_size.map(|size| scene.shown_scene(parts.world, &scene_world, size));
    scene.sync_environment(renderer, scene_frame.environment.as_ref(), parts.log)?;
    let scene_shadow_cascades = scene_size.map_or_else(Vec::new, |[width, height]| {
        SceneRenderer::shadow_cascades(
            scene_world.camera,
            scene_world.origin(),
            width,
            height,
            &scene_frame.light,
            has_light,
        )
    });
    let game_shadow_cascades = game_size.map_or_else(Vec::new, |[width, height]| {
        SceneRenderer::shadow_cascades(
            game_world.camera,
            game_world.origin(),
            width,
            height,
            &scene_frame.light,
            has_light,
        )
    });
    // Viewport захвата создаётся лениво; тикет запрашивается до отрисовки, чтобы копия попала в этот кадр.
    let capture_setup = match (&capture_frame, &capture_camera) {
        (Some(frame), Some(_)) => {
            let viewport = scene.ensure_capture_viewport(renderer)?;
            let [width, height] = frame.size;
            renderer.resize_viewport(viewport, width, height)?;
            let requested = frame
                .request
                .then(|| renderer.request_viewport_capture(viewport));
            Some((viewport, requested))
        }
        _ => None,
    };
    let capture_shadow_cascades = match (&capture_frame, &capture_world) {
        (Some(frame), Some(view)) => SceneRenderer::shadow_cascades(
            view.camera,
            view.origin(),
            frame.size[0],
            frame.size[1],
            &scene_frame.light,
            has_light,
        ),
        _ => Vec::new(),
    };
    if let Some([width, height]) = scene_size {
        renderer.resize_viewport(scene.viewport, width, height)?;
    }
    if let Some([width, height]) = game_size {
        renderer.resize_viewport(scene.game_viewport, width, height)?;
    }
    if let Some([width, height]) = preview_size
        && let Some(viewport) = scene.material_preview_viewport
    {
        renderer.resize_viewport(viewport, width, height)?;
    }
    // Без выбранного ресурса проход не нужен: иначе каждый кадр рисовался бы дефолтный материал.
    let preview_draw = if preview_size.is_some() && preview_asset.is_some() {
        Some(scene.material_preview_frame(
            renderer,
            parts.project,
            parts.materials,
            preview_asset.as_deref(),
            preview_primitive,
            preview_yaw,
            preview_pitch,
            preview_zoom,
            parts.log,
        )?)
    } else {
        None
    };
    for warning in scene.projector_videos.update(
        parts.project.resource_handle(),
        &scene_frame.local_lights,
        parts.world,
        playing.then_some(scene_time),
        renderer,
    ) {
        parts.log.push(LogLevel::Warn, warning);
    }
    let (projector_images, projector_source_sizes) = scene.projector_images(renderer, parts.world);
    for view in [&mut scene_world, &mut game_world]
        .into_iter()
        .chain(capture_world.as_mut())
    {
        view.light(&projector_images);
    }
    let joint_palettes = scene.joint_palette_refs(parts.world, parts.animation);
    let mut scene_view = scene_size.map(|[width, height]| {
        scene.frame(
            Panel::Scene,
            &scene_world,
            width,
            height,
            scene_settings,
            &scene_post,
            &[],
            has_light,
            &scene_shadow_cascades,
            &joint_palettes,
            true,
            scene_debug_view,
            &scene_terrain_frames,
            &reflection_probes,
            scene_time,
            parts.world.wind(),
        )
    });
    // В Play частицы симулирует Game; пока его вкладка скрыта, их ведёт Scene, иначе они замрут.
    if playing
        && game_size.is_none()
        && let Some(frame) = &mut scene_view
    {
        frame.particle_step = scene.particle_step();
    }
    let mut game_view = game_size.map(|[width, height]| {
        scene.frame(
            Panel::Game,
            &game_world,
            width,
            height,
            game_settings,
            &game_post,
            &game_screen_shaders,
            has_light,
            &game_shadow_cascades,
            &joint_palettes,
            false,
            game_debug_view,
            &terrain_frames,
            &reflection_probes,
            scene_time,
            parts.world.wind(),
        )
    });
    if let Some(frame) = &mut game_view {
        frame.ui = game_ui;
    }
    // Кадр захвата: отдельный список без сетки, частицы не симулируются повторно.
    let capture_view = match (
        &capture_frame,
        &capture_camera,
        &capture_world,
        capture_setup,
    ) {
        (Some(frame), Some(camera), Some(world), Some((viewport, requested))) => {
            let [width, height] = frame.size;
            let debug_view = if camera.scene_like {
                scene_debug_view
            } else {
                game_debug_view
            };
            let mut view = scene.frame(
                Panel::Capture,
                world,
                width,
                height,
                camera.settings,
                &camera.post,
                &capture_screen_shaders,
                has_light,
                &capture_shadow_cascades,
                &joint_palettes,
                camera.scene_like,
                debug_view,
                &terrain_frames,
                &reflection_probes,
                scene_time,
                parts.world.wind(),
            );
            view.particle_step = 0.0;
            view.reset_history |= frame.reset_history;
            Some((viewport, requested, view))
        }
        _ => None,
    };
    let preview_view = preview_draw.as_ref().map(|preview| Frame {
        origin: engine_scene::ViewOrigin::Absolute,
        scene_time: preview_time,
        wind: Default::default(),
        clear_color: [0.035, 0.04, 0.05, 1.0],
        camera: FrameCamera {
            view: preview.camera.view().to_cols_array_2d(),
            projection: preview
                .camera
                .projection(preview_size.unwrap()[0], preview_size.unwrap()[1])
                .to_cols_array_2d(),
            position: preview.camera.position.to_array(),
        },
        environment: Some(preview.environment),
        shadow_cascades: &[],
        light: DirectionalLight::default(),
        lights: &[],
        light_positions: &[],
        local_light_shadows: &[],
        draws: std::slice::from_ref(&preview.draw),
        joint_palettes: &[],
        overlay: &[],
        ui: &[],
        debug_view: DebugView::Lit,
        view: ViewSettings::default(),
        reset_history: true,
        particles: &[],
        terrains: &[],
        fog_volumes: &[],
        decals: &[],
        reflection_probes: &[],
        probe_draws: None,
        particle_step: 0.0,
        ribbons: Default::default(),
    });
    let tree_view = tree_preview.as_ref().map(|tree| tree.frame(preview_time));
    let probe_views = [scene.viewport, scene.game_viewport];
    if !reflection_probes.is_empty() {
        let [models, textures] = scene.probe_asset_revisions();
        let inputs = [
            parts.scene.revision(),
            parts.materials.next_revision,
            models,
            textures,
        ];
        let mut changed = parts
            .probes
            .inputs
            .replace(inputs)
            .is_some_and(|old| old != inputs);
        changed |= parts
            .probes
            .sync_decals(scene.decals(), &scene_frame, parts.world);
        let waiting = dragging
            || parts.loader.has_pending()
            || scene.images_pending()
            || (!playing && scene.projector_videos.is_loading());
        for (i, frame) in [scene_view.as_mut(), game_view.as_mut()]
            .into_iter()
            .enumerate()
        {
            let view = Some(probe_views[i]);
            if changed || waiting {
                renderer.mark_probes_stale(view);
            }
            if let Some(frame) = frame {
                if waiting && parts.probes.status[i].generation == 0 {
                    frame.reflection_probes = &[];
                } else if !waiting && std::mem::take(&mut parts.probes.requested[i]) {
                    renderer.request_probe_bake(view);
                }
            }
        }
    }
    let mut scenes = Vec::with_capacity(5);
    if let Some(frame) = &scene_view {
        scenes.push((scene.viewport, frame));
    }
    if let Some(frame) = &game_view {
        scenes.push((scene.game_viewport, frame));
    }
    if let Some((viewport, _, view)) = &capture_view {
        scenes.push((*viewport, view));
    }
    let requested = capture_view
        .as_ref()
        .and_then(|(_, requested, _)| *requested);
    let capture_drawn = capture_view.is_some();
    if let (Some(frame), Some(viewport)) = (&preview_view, scene.material_preview_viewport) {
        scenes.push((viewport, frame));
    }
    if let (Some(frame), Some(viewport)) = (&tree_view, scene.tree_preview.viewport) {
        scenes.push((viewport, frame));
    }
    if let Some(view) = thumbnail {
        scenes.push(view);
    }
    let drawn = scenes
        .iter()
        .map(|(viewport, _)| *viewport)
        .collect::<Vec<_>>();
    let primitives = visible_primitives(ui, &drawn);
    let shading_animating = (!paused && scene.leaves[..2].iter().any(|view| view.active()))
        || tree_view.as_ref().is_some_and(|frame| {
            frame
                .draws
                .iter()
                .any(|draw| renderer.leaf_source(draw.mesh).is_some())
        })
        || preview_view
            .iter()
            .chain(&tree_view)
            .chain(
                scene_view
                    .iter()
                    .chain(game_view.iter())
                    .filter(|_| !paused),
            )
            .any(|frame| {
                frame.debug_view == DebugView::Lit
                    && (renderer.draws_have_water_ripples(frame.draws)
                        || (frame.wind.strength > 0.0 && renderer.draws_have_trees(frame.draws))
                        || frame.fog_volumes.iter().any(FogVolume::is_animated))
            });
    let result = renderer.render_frame_with_ui_outcome(&scenes, &primitives, window_clear);
    if let Err(error) = &result
        && error.is_terrain_patch_budget()
    {
        // No image was acquired. A third camera can be refused without
        // dropping either panel or advancing its capture warmup.
        if let Some(job) = state.mcp_capture.as_mut() {
            job.reject_frame(requested, error.to_string());
        }
        state.log.warn(error.to_string());
        if capture_drawn {
            scene.finish_motion_frame([scene_size.is_some(), game_size.is_some(), false], false);
            return Ok((FrameStatus::Skipped, false));
        }
        scene.finish_motion_frame([false; 3], false);
        // Keep controls available and let frame fences retire previews
        // even if the two panels themselves cannot fit the current budget.
        state.shown_scene = None;
        return render_ui_only(renderer, ui, thumbnail, window_clear).map(|status| (status, false));
    }
    let submitted = matches!(result, Ok(outcome) if outcome.submitted);
    let result = result.map(|outcome| outcome.status);
    if !reflection_probes.is_empty() {
        for (i, view) in probe_views.into_iter().enumerate() {
            if drawn.contains(&view) || state.probes.status[i].generation > 0 {
                state.probes.status[i] = renderer.probe_status(Some(view));
            }
        }
    }
    // Каркас рисует UI до кадра: новые пропорции луча он покажет только в следующем.
    let projector_pending = scene.projector_videos.is_loading()
        || state.projector_source_sizes != projector_source_sizes;
    state.projector_source_sizes = projector_source_sizes;
    // Щелчок относится к последней отправленной картинке Scene, пока её не сменит следующая.
    if submitted && let Some(shown) = shown_scene {
        state.shown_scene = Some(shown);
    }
    scene.finish_motion_frame(
        [scene_size.is_some(), game_size.is_some(), capture_drawn],
        submitted,
    );
    let presented = matches!(result, Ok(FrameStatus::Presented));
    capture::offscreen_rendered(
        state.mcp_capture.as_mut(),
        requested,
        capture_drawn && presented,
    );
    if let Some(profile) = renderer.take_frame_profile() {
        state
            .profile
            .record_frame(&profile, scene.viewport, scene.game_viewport);
    }
    if let Some(project) = state.project.as_ref() {
        state
            .profile
            .record_resources(std::time::Instant::now(), project.resource_stats());
    }
    result.map(|status| (status, shading_animating || projector_pending))
}

/// Примитивы без изображений viewport, которые не рисуются в этом кадре.
fn visible_primitives<'a>(
    primitives: &[UiPrimitive<'a>],
    drawn: &[ViewportId],
) -> Vec<UiPrimitive<'a>> {
    primitives
        .iter()
        .filter(|primitive| match primitive.image {
            UiImage::Texture(_) => true,
            UiImage::Viewport(viewport) => drawn.contains(&viewport),
        })
        .copied()
        .collect()
}

fn game_view_pointer(
    view: &crate::state::SceneViewInfo,
    pointer: egui::Pos2,
    pixels_per_point: f32,
) -> Option<[f32; 2]> {
    let rect = view.rect?;
    if !rect.contains(pointer) {
        return None;
    }
    Some([
        ((pointer.x - rect.min.x) * pixels_per_point).clamp(0.0, view.size[0] as f32),
        ((pointer.y - rect.min.y) * pixels_per_point).clamp(0.0, view.size[1] as f32),
    ])
}

/// Кадр без сцены.
fn render_ui_only(
    renderer: &mut Renderer,
    primitives: &[UiPrimitive<'_>],
    thumbnail: Option<(ViewportId, &Frame<'_>)>,
    window_clear: [f32; 4],
) -> Result<FrameStatus, RenderError> {
    let filtered = visible_primitives(primitives, &[]);
    renderer.render_frame_with_ui(thumbnail.as_slice(), &filtered, window_clear)
}

impl WindowHandler for EditorApp {
    fn attach_proxy(&mut self, proxy: WindowProxy) {
        let waker = proxy.clone();
        self.state.recent_checks.set_waker(move || waker.wake());
        self.proxy = Some(proxy);
    }

    fn init(&mut self, window: Arc<Window>) -> bool {
        crate::editor_session::place_window(&window, self.user_settings.window_size);
        #[cfg(windows)]
        {
            use crate::window_backdrop::{AppliedBackdrop, Effect, NativeError};

            let mode = self.user_settings.appearance.window_backdrop;
            self.preferences.backdrop.requested = mode;
            match AppliedBackdrop::apply(&window, mode) {
                Ok(applied) => self.native_backdrop = applied,
                Err(error) => {
                    self.preferences.backdrop.effect =
                        if matches!(error, NativeError::Unsupported(_)) {
                            Effect::UnsupportedWindows
                        } else {
                            Effect::NativeFailure
                        };
                    self.state.log.push(
                        LogLevel::Warn,
                        format!("Window backdrop: using Solid; {error}"),
                    );
                }
            }
        }
        let size = window.inner_size();
        let renderer = Renderer::new(
            Arc::clone(&window),
            size.width,
            size.height,
            RendererConfig {
                present_mode: engine_render::PresentMode::Fifo,
                low_latency: match self.reflex {
                    Some(BootstrapReflexMode::On) => LowLatencyMode::On,
                    Some(BootstrapReflexMode::Boost) => LowLatencyMode::Boost,
                    Some(BootstrapReflexMode::Off) | None => LowLatencyMode::Off,
                },
                pipeline_cache: self.pipeline_cache.clone(),
                #[cfg(windows)]
                premultiplied_window_alpha: self.native_backdrop.is_some(),
                ..RendererConfig::default()
            },
        );
        let mut renderer = match renderer {
            Ok(renderer) => renderer,
            Err(error) => {
                self.fail(&error);
                return false;
            }
        };
        self.state.wireframe_supported = renderer.capabilities().wireframe;
        let scene = match SceneRenderer::new(&mut renderer) {
            Ok(scene) => scene,
            Err(error) => {
                self.fail(&error);
                return false;
            }
        };
        self.egui_state = Some(egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            None,
            Some(renderer.max_texture_size() as usize),
        ));
        self.latency = renderer.latency_handle();
        self.gpu = Some(GpuState {
            thumbnail: Default::default(),
            captures: Vec::new(),
            renderer,
            scene,
            game_ui: engine_ui::game::GameUi::default(),
        });
        self.window = Some(Arc::clone(&window));
        #[cfg(windows)]
        self.sync_native_backdrop();
        self.state
            .log
            .info(format!("RVE Editor {}", crate::VERSION));
        if let Some(project) = self.initial_project.take()
            && let Err(error) = self.request_open_project(&project)
        {
            self.state.log.error(error);
        }
        if self.user_settings.mcp.enabled && self.user_settings.mcp.token_hash.is_empty() {
            if let Err(error) = self.user_settings.mcp.regenerate_token() {
                self.state
                    .log
                    .error(format!("[MCP] token generation failed: {error}"));
            }
            self.preferences.applied(&self.user_settings.mcp);
            self.save_settings();
        }
        if let Some(proxy) = self.proxy.clone() {
            self.mcp_host.initialize(
                &self.user_settings.mcp,
                self.state.mcp_generation,
                Arc::new(move || proxy.wake()),
                &mut self.state.log,
            );
        }
        window.request_redraw();
        true
    }

    fn window_event(&mut self, window: &Window, event: &WindowEvent) {
        if let WindowEvent::Resized(size) = event
            && !window.is_maximized()
            && window.is_minimized() != Some(true)
            && window.fullscreen().is_none()
            && let Some(size) =
                crate::editor_session::logical_window_size(*size, window.scale_factor())
        {
            self.user_settings.window_size = Some(size);
        }
        let building = self.state.editor_modal_open();
        if building
            && matches!(
                event,
                WindowEvent::DroppedFile(_)
                    | WindowEvent::HoveredFile(_)
                    | WindowEvent::HoveredFileCancelled
            )
        {
            return;
        }
        if !building && matches!(event, WindowEvent::DoubleTapGesture { .. }) {
            self.state.smart_zoom = true;
            window.request_redraw();
        }
        if let WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } = event
            && event.physical_key == PhysicalKey::Code(KeyCode::Backquote)
        {
            if event.state == ElementState::Pressed
                && !event.repeat
                && !*is_synthetic
                && self.toggle_console()
            {
                window.request_redraw();
            }
            return;
        }
        if let WindowEvent::ModifiersChanged(modifiers) = event {
            self.modifiers = modifiers.state();
        }
        // Numpad приходит в egui как обычные цифры и точка, поэтому событие не прерывается:
        // текстовое поле получает его как раньше, а команда камеры отбрасывается в обработке горячих клавиш.
        if let WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } = event
            && let PhysicalKey::Code(code) = event.physical_key
            && !building
            && let Some(command) = numpad_command(code, self.modifiers.control_key())
            && event.state == ElementState::Pressed
            && (!event.repeat || command.repeats())
            && !*is_synthetic
        {
            self.state.view_commands.push(command);
            window.request_redraw();
        }
        // Системный drag, вернувшийся в исходное окно, не должен импортировать собственные файлы.
        if self.native_drag.is_active()
            && matches!(
                event,
                WindowEvent::DroppedFile(_)
                    | WindowEvent::HoveredFile(_)
                    | WindowEvent::HoveredFileCancelled
            )
        {
            return;
        }
        if !building
            && !self.state.project_files.drag_paths().is_empty()
            && matches!(
                event,
                WindowEvent::CursorLeft { .. } | WindowEvent::CursorMoved { .. }
            )
        {
            let size = window.inner_size();
            if crate::file_drag::leaves_window(event, [size.width, size.height]) {
                self.export_file_drag(window);
            }
        }
        if let WindowEvent::DroppedFile(path) = event
            && self.state.project.is_some()
        {
            self.state.action(Action::ImportFiles(vec![path.clone()]));
        }
        if let Some(egui_state) = &mut self.egui_state {
            let response = egui_state.on_window_event(window, event);
            if response.repaint {
                window.request_redraw();
            }
        }
    }

    fn frame(&mut self, window: &Window) -> bool {
        self.run_actions();
        self.update_title(window);
        if self.exit {
            return false;
        }
        if let Err(error) = self.draw_frame(window) {
            self.fail(&error);
            return false;
        }
        if !self.state.actions.is_empty() {
            window.request_redraw();
        }
        !self.exit
    }

    fn resized(&mut self, width: u32, height: u32) {
        if let Some(gpu) = &mut self.gpu {
            gpu.renderer.resize(width, height);
        }
    }

    fn update(&mut self, window: &Window) -> bool {
        if self.poll_terrain_save() || self.poll_terrain_watch() {
            window.request_redraw();
        }
        if self.native_drag.poll_finished() {
            window.request_redraw();
        }
        // Здесь, а не в кадре: при простое окно просыпается к сроку без перерисовки.
        let now = Instant::now();
        self.apply_mcp_preferences();
        self.apply_ide_preference();
        let appearance = self.preferences.appearance();
        if self.user_settings.appearance != appearance {
            ui::appearance::set_accent(&self.egui_ctx, appearance.accent_color);
            self.user_settings.appearance = appearance;
            self.save_settings();
            window.request_redraw();
        }
        // Both clients consume the same readback queue, including when MCP is disabled.
        if let Some(gpu) = &mut self.gpu {
            gpu.captures.extend(gpu.renderer.take_captures());
            let result = route_captures(
                &mut gpu.captures,
                gpu.thumbnail.ticket(),
                self.state.mcp_capture.as_ref().and_then(|job| job.ticket()),
            );
            if gpu.thumbnail.ticket().is_some() && result.is_none() && !preview_drawable(window) {
                self.state.project_previews.suspend_capture();
            }
            gpu.thumbnail.poll(
                &mut gpu.renderer,
                result,
                self.state.project_previews.pending(),
            );
        }
        let previous_mcp_status = self.mcp_host.status().clone();
        self.mcp_host.apply_settings(
            &self.user_settings.mcp,
            self.state.mcp_generation,
            &mut self.state.log,
        );
        let mut mcp_host = std::mem::take(&mut self.mcp_host);
        let handled_mcp_calls = mcp_host.drain(self);
        self.mcp_host = mcp_host;
        // Фаза Encoding кадра не требует: её опрашивает `next_wakeup` каждые 16 мс.
        let capture_rendering = self
            .state
            .mcp_capture
            .as_ref()
            .is_some_and(|job| job.rendering());
        if handled_mcp_calls || capture_rendering || *self.mcp_host.status() != previous_mcp_status
        {
            window.request_redraw();
        }
        self.drain_asset_events(now);
        for error in self.state.external_editor.drain_errors() {
            self.state.log.error(error);
        }
        if self.state.recent_checks.poll() {
            window.request_redraw();
        }
        if self.state.build.is_none()
            && self.terrain_writer.is_none()
            && let Some(changes) = self.asset_changes.take_ready(now)
        {
            self.apply_asset_changes(changes);
            window.request_redraw();
        }
        if self.state.scene_file_check_pending
            && self.terrain_writer.is_none()
            && !self.state.is_playing()
            && self.state.build.is_none()
        {
            self.state.check_scene_file();
            window.request_redraw();
        }
        // Вне Play очередь геймпадов дренируется без доставки в скрипты; в Play опрос идёт в кадре.
        // Тест пресета вне Play опрашивает пады сам, пока пресет играет.
        if self.state.play.is_none()
            && !self.state.tick_pad_preset_test()
            && let Some(gamepads) = self.state.gamepads.as_mut()
        {
            gamepads.discard_events();
        }
        if self.exit {
            return false;
        }
        self.autosave_tick();
        self.state.warn_scene_precision();
        let previews_pending = self.state.previews.has_pending();
        let build_output = self.poll_build();
        let scripts_output = self.poll_scripts_build();
        let repair_pending = self.project_repair_tick();
        let play_output = self.poll_play_process(now);
        let view = self.state.scene_view;
        let drawable = self.gpu.is_some()
            && self.state.scene.is_some()
            && self.state.project.is_some()
            && !self.state.is_playing()
            && view.visible
            && !view.size.contains(&0);
        let compression_pending = self.state.compression.poll(drawable, |id| {
            if let Some(gpu) = &mut self.gpu {
                let _ = gpu.renderer.clear_terrain_preview(id);
            }
        });
        let terrain_preview_pending =
            self.state.terrain_generate.needs_poll() || compression_pending;
        let selected = self.state.scene.as_ref().and_then(|s| {
            let object = s.selected_object()?;
            let entry = s.terrain_for_object(&object.id)?;
            self.state
                .terrain_generate
                .is_open(entry.slot())
                .then(|| (object.id.clone(), entry.desc().cell_size))
        });
        let (origin, camera) = self.state.camera.view();
        if let Some((id, cell)) = selected
            && let Some(world) = self.state.world_mut()
            && let Some(object) = world.object_by_id(&id)
            && let Some(matrix) = world.view_matrix(object.handle, origin)
        {
            self.state
                .terrain_generate
                .default_tile(camera.position, matrix, cell);
        }
        let assets_root = self.assets_root().unwrap_or_default();
        let playing = self.state.is_playing();
        self.state.terrain_generate.sync_session(
            self.state.scene.as_ref(),
            assets_root,
            playing,
            self.terrain_clock.elapsed(),
        );
        let messages =
            if self.terrain_sources_pending() && self.state.terrain_generate.is_applying() {
                Vec::new()
            } else {
                self.state
                    .terrain_generate
                    .poll(self.state.scene.as_mut(), self.terrain_clock.elapsed())
            };
        for message in messages {
            let level = if matches!(
                self.state.terrain_generate.status(),
                crate::terrain_generate::Status::Failed(_)
            ) {
                LogLevel::Error
            } else {
                LogLevel::Warn
            };
            self.state.log.push(level, message);
        }
        if let Some(slot) = self.state.terrain_generate.modal_slot {
            let manager = &mut self.state.terrain_generate;
            match manager.status() {
                crate::terrain_generate::Status::Done(_) => {
                    let drawable = [self.state.scene_view, self.state.game_view]
                        .iter()
                        .any(|view| view.visible && view.size[0] > 0 && view.size[1] > 0);
                    if !crate::terrain_generate::wait_for_upload(
                        self.state.scene.as_ref(),
                        slot,
                        drawable,
                    ) {
                        manager.modal_slot = None;
                    } else if let Some(entry) = self
                        .state
                        .scene
                        .as_ref()
                        .and_then(|s| s.terrains().by_slot(slot))
                    {
                        if entry.render_error().is_some() {
                            manager.modal_slot = None;
                        } else if let Some(gpu) = &self.gpu {
                            manager.upload_progress = gpu.scene.terrain_upload_progress(
                                self.state.scene.as_ref().unwrap().terrains(),
                                slot,
                            );
                            if manager.upload_progress.is_none() && !entry.manifest_render_dirty() {
                                manager.modal_slot = None;
                            }
                        }
                    }
                }
                crate::terrain_generate::Status::Idle
                | crate::terrain_generate::Status::Failed(_) => manager.modal_slot = None,
                _ => {}
            }
        }
        self.state.terrain_generate.finish_tracking();
        let geo_import_pending = self.state.terrain_geo_import.needs_poll();
        if let Some((level, message)) = self.state.poll_terrain_import(playing) {
            self.state.log.push(level, message);
            self.refresh_tree_only();
        }
        // A verification can still invalidate the source snapshot, even if
        // the navigation worker has already finished its temporary file.
        let nav_bake_result = if self.terrain_sources_pending() {
            None
        } else {
            self.state.nav_bake.poll(self.state.scene.as_ref())
        };
        let nav_bake_changed = nav_bake_result.is_some();
        if let Some((level, message)) = nav_bake_result {
            self.state.log.push(level, message);
            self.refresh_tree_only();
        }
        let acoustic_bake_changed = self.acoustic_bake.poll();
        self.sync_acoustic_bake_state();
        let background_pending = self.background_pending();
        if let Some(deadline) = self.repaint_at
            && Instant::now() >= deadline
        {
            self.repaint_at = None;
            window.request_redraw();
        } else if previews_pending
            || build_output
            || scripts_output
            || repair_pending
            || play_output
            || acoustic_bake_changed
            || nav_bake_changed
            || terrain_preview_pending
            || self.state.terrain_generate.needs_poll()
            || geo_import_pending
            || background_pending
        {
            window.request_redraw();
        }
        !self.exit
    }

    fn next_wakeup(&mut self) -> Option<Instant> {
        let preview = (self.background_pending()
            || self.state.terrain_generate.needs_poll()
            || self.state.terrain_geo_import.needs_poll())
        .then(|| Instant::now() + PREVIEW_POLL);
        let build = self
            .state
            .build
            .is_some()
            .then(|| Instant::now() + BUILD_POLL);
        let scripts = self
            .state
            .scripts_job
            .is_some()
            .then(|| Instant::now() + BUILD_POLL);
        let idle_pads = (self.state.play.is_none() && self.state.gamepads.is_some()).then(|| {
            let step = if self.state.pad_test_session {
                PAD_TEST_POLL
            } else {
                IDLE_GAMEPAD_POLL
            };
            Instant::now() + step
        });
        let capture = self
            .state
            .mcp_capture
            .is_some()
            .then(|| Instant::now() + CAPTURE_POLL);
        let acoustic_bake = self
            .acoustic_bake
            .is_running()
            .then(|| Instant::now() + PREVIEW_POLL);
        // Процесс Play не даёт кадров: опрос идёт по таймеру, пока он жив, и к его срокам.
        let play_process = self
            .state
            .play_process
            .is_some()
            .then(|| Instant::now() + play_process::POLL_INTERVAL);
        let play_deadline = self
            .state
            .play_process
            .as_ref()
            .and_then(PlayProcess::next_deadline);
        [
            self.repaint_at,
            preview,
            build,
            scripts,
            idle_pads,
            capture,
            acoustic_bake,
            play_process,
            play_deadline,
            self.mcp_host.next_wakeup(),
            self.autosave_deadline(),
            self.state
                .build
                .is_none()
                .then(|| self.asset_changes.deadline())
                .flatten(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn close_requested(&mut self) -> bool {
        if self.terrain_writer.is_some() {
            return false;
        }
        self.state.project_previews.background();
        if self.state.terrain_generate.modal_open() {
            self.state.terrain_generate.close();
        }
        self.state.action(Action::Exit);
        self.run_actions();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
        self.exit
    }

    fn exiting(&mut self) {
        self.state.project_previews.clear();
        if let Some(gpu) = &mut self.gpu {
            gpu.thumbnail.poll(&mut gpu.renderer, None, false);
        }
        self.state.stop_pad_preset_test();
        if let Some(mut process) = self.state.play_process.take() {
            process.shutdown(play_process::SHUTDOWN_GRACE);
        }
        self.stop_play();
        capture::cancel_active(self, "editor is shutting down");
        self.mcp_host.shutdown();
        self.asset_watcher = None;
        self.proxy = None;
        if let Some(job) = self.state.build.take() {
            job.kill();
        }
        if let Some(job) = self.state.scripts_job.take() {
            job.kill();
        }
        self.state.save_scene_preferences();
        self.save_settings();
        // Экземпляры скиннинга освобождаются явно до уничтожения renderer.
        if let Some(gpu) = &mut self.gpu
            && let Err(error) = gpu.scene.release_skins(&mut gpu.renderer)
        {
            self.state.log.push(
                LogLevel::Warn,
                format!("освобождение скиннинга при закрытии: {error}"),
            );
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.game_ui.release_all(&mut gpu.renderer);
        }
        // Renderer удерживает окно и освобождается до него.
        self.gpu = None;
        self.egui_state = None;
        #[cfg(windows)]
        {
            self.native_backdrop = None;
        }
        self.window = None;
    }

    fn key(&mut self, key: Key, pressed: bool) {
        if self.state.console_open {
            return;
        }
        if pressed && key == Key::Escape && self.state.play_cursor.captured() {
            self.state.play_cursor.escape();
        }
        if (!pressed || self.state.pointer_over_game())
            && let Some(play) = &mut self.state.play
        {
            play.input_mut()
                .set_key(crate::input::map_key(key), pressed);
        }
    }

    fn mouse_button(&mut self, button: MouseButton, pressed: bool) {
        if self.state.console_open {
            return;
        }
        let events = self
            .egui_state
            .as_ref()
            .map(|state| state.egui_input().events.as_slice())
            .unwrap_or(&[]);
        let pointer = crate::input::latest_pointer(
            events,
            self.egui_ctx.input(|input| input.pointer.latest_pos()),
        );
        let view = &self.state.game_view;
        let over_game = !self.state.scene_camera_flying
            && view.visible
            && pointer.is_some_and(|point| view.rect.is_some_and(|rect| rect.contains(point)));
        if pressed && button == MouseButton::Left && over_game {
            self.state.play_cursor.game_clicked();
        }
        if (!pressed || over_game)
            && let Some(play) = &mut self.state.play
        {
            play.input_mut()
                .set_mouse_button(crate::input::map_mouse_button(button), pressed);
        }
    }

    fn mouse_motion(&mut self, dx: f64, dy: f64) {
        let over_game = self.state.pointer_over_game();
        if self.state.play_cursor.motion_source(over_game) != play_cursor::MotionSource::Raw {
            return;
        }
        if let Some(play) = &mut self.state.play {
            play.input_mut().add_mouse_delta(dx as f32, dy as f32);
        }
    }

    fn focused(&mut self, focused: bool) {
        self.window_focused = focused;
        if !focused {
            self.state.stop_pad_preset_test();
        }
        if !focused && let Some(play) = &mut self.state.play {
            play.clear_input();
        }
        // Захват пересчитывается в кадре: без перерисовки освобождение дошло бы с задержкой.
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

/// Шаг вращения numpad: 15°.
const NUMPAD_ROTATE_STEP: f32 = std::f32::consts::PI / 12.0;

/// Раскладка numpad камеры Scene как в Blender. Ctrl переворачивает виды 1, 3 и 7,
/// остальным клавишам с Ctrl команды не назначены.
fn numpad_command(code: KeyCode, ctrl: bool) -> Option<ViewCommand> {
    let look =
        |plain: View, with_ctrl: View| ViewCommand::Look(if ctrl { with_ctrl } else { plain });
    let rotate = |yaw: f32, pitch: f32| ViewCommand::Rotate { yaw, pitch };
    match code {
        KeyCode::Numpad1 => Some(look(View::Front, View::Back)),
        KeyCode::Numpad3 => Some(look(View::Right, View::Left)),
        KeyCode::Numpad7 => Some(look(View::Top, View::Bottom)),
        _ if ctrl => None,
        KeyCode::NumpadDecimal => Some(ViewCommand::Frame),
        KeyCode::Numpad0 => Some(ViewCommand::AlignToGame),
        KeyCode::Numpad9 => Some(ViewCommand::Opposite),
        // Глаз уходит в сторону клавиши: 8 — вверх, 4 — влево от зрителя.
        KeyCode::Numpad8 => Some(rotate(0.0, NUMPAD_ROTATE_STEP)),
        KeyCode::Numpad2 => Some(rotate(0.0, -NUMPAD_ROTATE_STEP)),
        KeyCode::Numpad4 => Some(rotate(-NUMPAD_ROTATE_STEP, 0.0)),
        KeyCode::Numpad6 => Some(rotate(NUMPAD_ROTATE_STEP, 0.0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, RawInput, Rect, pos2, vec2};

    #[test]
    fn dispatches_simultaneous_capture_results_to_their_owners() {
        let mut results = vec![(17, Ok("MCP")), (42, Err("thumbnail"))];
        assert_eq!(take_ticket(&mut results, None), None);
        assert_eq!(take_ticket(&mut results, Some(8)), None);
        assert_eq!(take_ticket(&mut results, Some(42)), Some(Err("thumbnail")));
        assert_eq!(take_ticket(&mut results, Some(17)), Some(Ok("MCP")));
        assert!(results.is_empty());
    }

    #[test]
    fn late_captures_after_cancellation_are_discarded_without_losing_active_results() {
        let mut results = vec![(1, Err("viewport was freed")), (2, Ok("old MCP"))];
        assert_eq!(route_captures(&mut results, None, None), None);
        assert!(results.is_empty());
        results.extend([(3, Ok("MCP")), (4, Ok("thumbnail")), (2, Err("cancelled"))]);
        assert_eq!(
            route_captures(&mut results, Some(4), Some(3)),
            Some(Ok("thumbnail"))
        );
        results.push((1, Err("late")));
        assert_eq!(route_captures(&mut results, None, Some(3)), None);
        assert_eq!(results, [(3, Ok("MCP"))]);
    }

    #[test]
    fn failed_asset_listing_blocks_pruning_until_successful_empty_scan() {
        let root = temp_project("missing-assets");
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        app.state.project = Some(OpenProject::open(&root).unwrap());
        let assets = root.join("Assets");
        std::fs::write(assets.join("a.rvemat"), "").unwrap();
        app.refresh_tree_only();
        assert!(app.state.project_previews.modal_open());
        std::fs::rename(&assets, root.join("unavailable")).unwrap();
        app.refresh_tree_only();
        app.state.project_previews.changed(&AssetChanges {
            rescan: true,
            ..Default::default()
        });
        assert!(!app.state.project_previews.pending());
        assert!(!app.state.project_previews.modal_open());
        std::fs::create_dir(&assets).unwrap();
        app.refresh_tree_only();
        assert!(app.state.project_previews.pending());
        assert!(!app.state.project_previews.modal_open());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Проект без `bootstrap.rves`: окно восстановления, затем Repair или открытие без изменений.
    fn project_without_bootstrap(name: &str) -> PathBuf {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rve-editor-repair-{name}-{id}"));
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Assets/scenes/start.rvescene"),
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn scene_preferences_survive_reopen_without_leaking_to_another_project() {
        let a = project_without_bootstrap("view-a");
        let b = project_without_bootstrap("view-b");
        let mut one = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        one.open_project(&a, false).unwrap();
        one.state.camera.speed = 18.0;
        one.state.camera.fov_degrees = 90.0;
        std::fs::write(a.join("Assets/look.postprocess"), "[exposure]\nev = 2.0").unwrap();
        one.state.scene_post_path = Some("look.postprocess".into());
        one.state.scene_view.show_grid = false;
        one.state.scene_view.show_colliders = true;
        one.state.scene_view.hide_component_wires = true;
        one.state.scene_view.show_audio_zones = true;
        one.state.scene_view.show_acoustics = true;
        one.state.scene_view.hide_splines = true;
        one.state.scene_view.debug_view = engine_render::DebugView::Normals;
        one.open_project(&b, false).unwrap();
        assert!(one.state.scene_view.show_grid);
        assert!(one.state.scene_post_path.is_none());
        assert_eq!(one.state.camera.speed, 6.0);
        let mut two = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        two.open_project(&a, false).unwrap();
        assert_eq!(two.state.camera.speed, 18.0);
        assert_eq!(
            two.state.camera.camera().fov_narrow,
            std::f32::consts::FRAC_PI_2
        );
        assert_eq!(two.state.scene_post.exposure.ev, 2.0);
        let view = two.state.scene_view;
        assert!(!view.show_grid && view.show_colliders && view.hide_component_wires);
        assert!(view.show_audio_zones && view.show_acoustics && view.hide_splines);
        assert_eq!(view.debug_view, engine_render::DebugView::Normals);
        assert_eq!(
            two.state.game_view.debug_view,
            engine_render::DebugView::Lit
        );
        drop((one, two));
        std::fs::remove_dir_all(a).unwrap();
        std::fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn editor_reopen_uses_the_last_successful_scene_of_each_project() {
        let a = project_without_bootstrap("last-a");
        let b = project_without_bootstrap("last-b");
        for root in [&a, &b] {
            std::fs::copy(
                root.join("Assets/scenes/start.rvescene"),
                root.join("Assets/scenes/other.rvescene"),
            )
            .unwrap();
        }
        let mut one = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        one.open_project(&a, false).unwrap();
        one.mcp_open_scene("scenes/other.rvescene", true).unwrap();
        assert!(one.mcp_open_scene("scenes/missing.rvescene", true).is_err());
        let mut two = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        two.open_project(&b, false).unwrap();
        assert_eq!(
            two.state.scene.as_ref().unwrap().path().unwrap().as_str(),
            "scenes/start.rvescene"
        );
        two.open_project(&a, false).unwrap();
        assert_eq!(
            two.state.scene.as_ref().unwrap().path().unwrap().as_str(),
            "scenes/other.rvescene"
        );
        assert!(
            two.state
                .project
                .as_ref()
                .unwrap()
                .settings
                .starting_scene()
                .is_some_and(|path| path.trim_start_matches('/') == "scenes/start.rvescene")
        );
        std::fs::remove_file(a.join("Assets/scenes/other.rvescene")).unwrap();
        two.open_project(&a, false).unwrap();
        assert_eq!(
            two.state.scene.as_ref().unwrap().path().unwrap().as_str(),
            "scenes/start.rvescene"
        );
        drop(two);
        drop(one);
        std::fs::remove_dir_all(a).unwrap();
        std::fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn opening_a_broken_project_repairs_it_from_the_dialog() {
        let root = project_without_bootstrap("repair");
        let mut app = EditorApp::new(None, None, None, false);
        app.request_open_project(&root).unwrap();
        assert!(app.state.project.is_none());
        let dialog = app.state.project_repair.as_ref().unwrap();
        assert_eq!(dialog.phase, crate::project_repair::RepairPhase::Confirm);
        assert_eq!(dialog.plan.steps.len(), 1);
        assert!(!root.join("bootstrap.rves").exists());

        app.state.action(Action::RepairProject);
        app.run_actions();
        let mut ticks = 0;
        while app.project_repair_tick() {
            ticks += 1;
            assert!(ticks < 10, "восстановление не завершилось");
        }

        assert!(app.state.project_repair.is_none());
        assert!(app.state.project.is_some());
        assert!(root.join("bootstrap.rves").is_file());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_without_repair_keeps_the_project_files() {
        let root = project_without_bootstrap("skip");
        let mut app = EditorApp::new(None, None, None, false);
        app.request_open_project(&root).unwrap();

        app.state.action(Action::OpenProjectUnrepaired);
        app.run_actions();

        assert!(app.state.project_repair.is_none());
        assert!(app.state.project.is_some());
        assert!(!root.join("bootstrap.rves").exists());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_save_schema_reads_the_lua_migration_from_project_resources() {
        let settings = engine_project::SaveSettings {
            version: 2,
            migration: Some("/scripts/save_migration.lua".to_owned()),
        };
        let schema = play_save_schema(&settings, |path| {
            assert_eq!(path, "/scripts/save_migration.lua");
            Ok("return {}".to_owned())
        })
        .unwrap();
        assert_eq!(schema.version, 2);
        let migration = schema.lua_migration.unwrap();
        assert_eq!(migration.path, "scripts/save_migration.lua");
        assert_eq!(migration.source, "return {}");

        let error = play_save_schema(&settings, |_| Err("missing".to_owned())).unwrap_err();
        assert_eq!(error, "missing");
        let plain = play_save_schema(&engine_project::SaveSettings::default(), |_| {
            unreachable!("no migration is declared")
        })
        .unwrap();
        assert_eq!(plain, engine_script::SaveSchema::default());
    }

    #[test]
    fn editor_player_save_path_is_scoped_inside_the_project() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let project = std::env::temp_dir().join(format!("rve-editor-save-{id}"));
        std::fs::create_dir_all(&project).unwrap();
        assert_eq!(
            player_save_path(&project),
            project.join(".rve").join("playersave").join("save.toml")
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn numpad_keys_map_to_scene_commands_and_ctrl_flips_the_front_views() {
        assert_eq!(
            numpad_command(KeyCode::Numpad1, false),
            Some(ViewCommand::Look(View::Front))
        );
        assert_eq!(
            numpad_command(KeyCode::Numpad1, true),
            Some(ViewCommand::Look(View::Back))
        );
        assert_eq!(
            numpad_command(KeyCode::Numpad3, true),
            Some(ViewCommand::Look(View::Left))
        );
        assert_eq!(
            numpad_command(KeyCode::Numpad7, true),
            Some(ViewCommand::Look(View::Bottom))
        );
        assert_eq!(
            numpad_command(KeyCode::NumpadDecimal, false),
            Some(ViewCommand::Frame)
        );
        assert_eq!(
            numpad_command(KeyCode::Numpad0, false),
            Some(ViewCommand::AlignToGame)
        );
        assert_eq!(
            numpad_command(KeyCode::Numpad4, false),
            Some(ViewCommand::Rotate {
                yaw: -NUMPAD_ROTATE_STEP,
                pitch: 0.0
            })
        );
        assert_eq!(numpad_command(KeyCode::Numpad4, true), None);
        assert_eq!(numpad_command(KeyCode::Digit4, false), None);
        assert!(numpad_command(KeyCode::Numpad8, false).is_some_and(ViewCommand::repeats));
        assert!(!ViewCommand::Frame.repeats());
    }
    use engine_scene::SceneDocument;

    fn console_frame(
        ctx: &egui::Context,
        overlay: &mut ConsoleOverlay,
        events: Vec<Event>,
    ) -> engine_ui::console::ConsoleOutput {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0));
        let input = RawInput {
            screen_rect: Some(rect),
            events,
            ..RawInput::default()
        };
        let mut console_output = Default::default();
        let mut full_output = ctx.run_ui(input, |_ui| {
            console_output = overlay.show(ctx, rect, &[], &CommandCatalog::default());
        });
        full_output.textures_delta.clear();
        console_output
    }

    #[test]
    fn play_uses_open_scene_document_and_falls_back_only_when_none_is_open() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rve-editor-play-scene-{id}"));
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Assets/scenes/start.rvescene"),
            "[[objects]]\nid = \"project-camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let project = OpenProject::open(&root).unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.scene = Some(
            EditorScene::parse(
                VirtualPath::parse("scenes/open.rvescene").unwrap(),
                "[[objects]]\nid = \"edit-root\"\n[[objects]]\nid = \"edit-camera\"\n[objects.camera]\n",
                crate::scene_edit::no_prefabs(),
            )
            .unwrap(),
        );
        app.state.project = Some(project);

        let selected = select_play_scene(
            app.state.project.as_ref().unwrap(),
            app.state.scene.as_ref(),
        )
        .unwrap();

        assert_eq!(
            selected.scene().path().unwrap().as_str(),
            "scenes/open.rvescene"
        );
        assert_eq!(selected.scene().view().objects[0].id, "edit-root");
        let fallback = select_play_scene(app.state.project.as_ref().unwrap(), None).unwrap();
        assert_eq!(fallback.scene().view().objects[0].id, "project-camera");
        assert!(matches!(&fallback, PlaySceneSource::ProjectStart(_)));

        let prefab = EditorScene::parse(
            VirtualPath::parse("prefabs/test.rveprefab").unwrap(),
            "[[objects]]\nid = \"prefab-root\"\n",
            crate::scene_edit::no_prefabs(),
        )
        .unwrap();
        let fallback =
            select_play_scene(app.state.project.as_ref().unwrap(), Some(&prefab)).unwrap();
        assert_eq!(fallback.scene().view().objects[0].id, "project-camera");
        assert!(matches!(&fallback, PlaySceneSource::ProjectStart(_)));
        assert_eq!(
            app.state.scene.as_ref().unwrap().view().objects[0].id,
            "edit-root"
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_shows_splash_only_for_the_open_start_scene() {
        let settings = engine_project::ProjectSettings::parse(
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\nstart_scene = \"/scenes/start.rvescene\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n\n[[scenes]]\npath = \"/scenes/other.rvescene\"\n\n[splash]\nenabled = true\nshow_in_start_scene = true\n\n[[splash.items]]\npath = \"/splash/logo.png\"\n",
        )
        .unwrap();
        let scene = |path: &str| {
            EditorScene::parse(
                VirtualPath::parse(path).unwrap(),
                "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
                crate::scene_edit::no_prefabs(),
            )
            .unwrap()
        };
        let start = scene("scenes/start.rvescene");

        assert!(play_shows_splash(&settings, Some(&start)));
        assert!(!play_shows_splash(
            &settings,
            Some(&scene("scenes/other.rvescene"))
        ));
        assert!(!play_shows_splash(&settings, None));
        let mut hidden = settings.clone();
        hidden.splash.show_in_start_scene = false;
        assert!(!play_shows_splash(&hidden, Some(&start)));
        let mut disabled = settings;
        disabled.splash.enabled = false;
        assert!(!play_shows_splash(&disabled, Some(&start)));
    }

    #[test]
    fn offline_play_pins_unvisited_sources_at_project_start_and_scene_load() {
        use crate::terrain_edit::streaming_tests::{Files, SCENE, grid};
        use engine_terrain::{ChunkCoord, TerrainChunk};
        let files = Files::new(grid(9, 17));
        let root = files.assets.parent().unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id='game'\nname='Game'\nversion='1'\n[[scenes]]\npath='/main.rvescene'\n[[scenes]]\npath='/next.rvescene'\n",
        ).unwrap();
        for scene in ["main.rvescene", "next.rvescene"] {
            std::fs::write(files.assets.join(scene), SCENE).unwrap();
        }
        let project = OpenProject::open(root).unwrap();
        let PlaySceneSource::ProjectStart(document) = select_play_scene(&project, None).unwrap()
        else {
            panic!("starting scene missing")
        };
        let doc = document.view().clone();
        let world = World::from_document(&doc).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs
            .prepare_terrain_physics(&world, document.terrains())
            .unwrap();
        prefabs.render_scene = Some(document);
        let mut play = PlaySession::start_with_world_and_physics(
            &doc,
            world,
            None,
            &Default::default(),
            |_| Ok(String::new()),
            prefabs,
            Vec::new(),
            &Default::default(),
            engine_audio::AudioConfig {
                output: false,
                mono_output: false,
                ..Default::default()
            },
            Default::default(),
        )
        .unwrap();
        let far = ChunkCoord::new(17, 0);
        for (initial, replacement) in [(0, 32), (32, 96)] {
            if initial != 0 {
                let (next, _) = prepare_play_scene(&project, None, "/next.rvescene").unwrap();
                play.replace_scene(next).unwrap();
            }
            let pages = play
                .render_scene()
                .unwrap()
                .terrain_for_object("earth")
                .unwrap()
                .pages()
                .unwrap()
                .clone();
            // No network digest and no full decode for an unvisited Offline chunk.
            assert!(pages.pinned_source(far).is_none());
            let mut changed = TerrainChunk::new(far, 0).unwrap();
            changed.set_height_q(16, 16, replacement).unwrap();
            files.write(&changed);
            let world = play.world_mut();
            let camera = world.active_camera();
            let mut transform = world.object(camera).unwrap().transform;
            transform.position = glam::Vec3::new(17. * 256. + 16., 4., 16.);
            world.set_local_transform(camera, transform).unwrap();
            play.tick().unwrap();
            assert_eq!(pages.resident(far).unwrap().height_q(16, 16), Some(initial));
            assert!(pages.metrics().0 < 10, "Offline must not decode the world");
        }
        play.stop();
    }

    #[test]
    fn play_takes_keys_and_buttons_only_over_game() {
        let scene_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0));
        let game_rect = scene_rect.translate(vec2(100.0, 0.0));
        let mut app = EditorApp::new(None, None, None, false);
        let scene = EditorScene::new_untitled().unwrap();
        let session = PlaySession::start(scene.document(), None, |_| Ok(String::new())).unwrap();
        app.state.scene = Some(scene);
        app.state.enter_play(session);
        for (view, rect) in [
            (&mut app.state.scene_view, scene_rect),
            (&mut app.state.game_view, game_rect),
        ] {
            view.visible = true;
            view.rect = Some(rect);
        }
        // Наведение и полёт задаёт кадр UI; положение курсора приходит из egui.
        let point_at = |app: &mut EditorApp, rect: Rect, flying: bool| {
            app.state.scene_view.hovered = rect == scene_rect;
            app.state.game_view.hovered = rect == game_rect;
            app.state.scene_camera_flying = flying;
            let input = RawInput {
                events: vec![Event::PointerMoved(rect.center())],
                ..RawInput::default()
            };
            app.egui_ctx.run_ui(input, |_| {}).textures_delta.clear();
        };
        let held = |app: &mut EditorApp| {
            let input = app.state.play.as_mut().unwrap().input_mut();
            (
                input.key_down(engine_script::Key::W),
                input.mouse_down(engine_script::MouseButton::Left),
            )
        };
        let set = |app: &mut EditorApp, pressed: bool| {
            app.key(engine_window::Key::W, pressed);
            app.mouse_button(MouseButton::Left, pressed);
        };

        point_at(&mut app, scene_rect, false);
        set(&mut app, true);
        assert_eq!(held(&mut app), (false, false), "Scene");
        point_at(&mut app, game_rect, true);
        set(&mut app, true);
        assert_eq!(
            held(&mut app),
            (false, false),
            "полёт камеры Scene над Game"
        );
        point_at(&mut app, game_rect, false);
        set(&mut app, true);
        assert_eq!(held(&mut app), (true, true), "Game");
        // Отпускание доходит до игры отовсюду, иначе клавиша залипла бы.
        point_at(&mut app, scene_rect, false);
        set(&mut app, false);
        assert_eq!(held(&mut app), (false, false), "отпускание над Scene");
        app.stop_play();
    }

    #[test]
    fn play_start_writes_the_autosave_before_scripts_run() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rve-editor-play-autosave-{id}"));
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n",
        )
        .unwrap();
        // Play использует открытый документ и не требует, чтобы его файл уже был сохранён.
        let scene_path = VirtualPath::parse("scenes/start.rvescene").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(
            EditorScene::parse(
                scene_path.clone(),
                "[[objects]]\nid = \"project-camera\"\n[objects.camera]\n",
                crate::scene_edit::no_prefabs(),
            )
            .unwrap(),
        );
        app.state
            .create_object(&crate::scene_edit::NewObject::Empty, None);
        // Интервал автосохранения ещё не истёк: обычный тик копию не пишет.
        app.autosave_tick();
        let store = AutosaveStore::for_project(&root);
        assert!(store.read(Some(&scene_path)).copies.is_empty());

        app.start_play_now();

        assert!(app.state.is_playing());
        let copy = store
            .read(Some(&scene_path))
            .copies
            .into_iter()
            .next()
            .expect("autosave written")
            .contents;
        let objects = app.state.scene.as_ref().unwrap().view().objects.len();
        assert_eq!(copy.matches("[[objects]]").count(), objects);
        assert_eq!(objects, 2);
        app.stop_play();
        assert!(!app.state.is_playing());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn autosave_waits_for_active_terrain_strokes() {
        for dirty_document in [false, true] {
            let mut app = EditorApp::new(None, None, None, false);
            let mut scene = EditorScene::new_untitled().unwrap();
            if dirty_document {
                scene
                    .create_object(&crate::scene_edit::NewObject::Empty, None)
                    .unwrap();
            }
            let slot = scene
                .terrains_mut()
                .add_loaded(
                    "Test.rveterrain".into(),
                    crate::terrain_brush::tests::fixture(&[engine_terrain::ChunkCoord::new(0, 0)]),
                )
                .unwrap();
            scene.begin_terrain_stroke(slot).unwrap();
            app.state.scene = Some(scene);
            app.last_autosave = Instant::now() - AUTOSAVE_INTERVAL - Duration::from_secs(1);
            for frame in 0..3 {
                app.state
                    .scene
                    .as_mut()
                    .unwrap()
                    .update_terrain_stroke(
                        crate::terrain_brush::tests::brush(crate::terrain_brush::Tool::Raise),
                        [10.0 + f64::from(frame), 10.0],
                    )
                    .unwrap();
                app.autosave_tick();
                assert!(app.state.scene.as_ref().unwrap().terrain_stroke_active());
            }
        }
    }

    #[test]
    fn process_play_autosaves_and_saves_dirty_terrain_before_launch() {
        let root = project_without_bootstrap("process-play-terrain");
        let scene_path = VirtualPath::parse("scenes/start.rvescene").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(
            EditorScene::parse(
                scene_path.clone(),
                &std::fs::read_to_string(root.join("Assets/scenes/start.rvescene")).unwrap(),
                crate::scene_edit::no_prefabs(),
            )
            .unwrap(),
        );
        app.state.play_in_process = true;
        let terrain_path = VirtualPath::parse("Terrains/PlayTest.rveterrain").unwrap();
        let albedo_path = VirtualPath::parse("Terrains/PlayTest.png").unwrap();
        app.state.edit_scene(|scene| {
            scene.create_terrain(
                terrain_path.clone(),
                albedo_path.clone(),
                crate::terrain_edit::grey_albedo_png()?,
                [0.0; 3],
            )?;
            let id = scene.create_object(&crate::scene_edit::NewObject::Empty, None)?;
            let mut transform = scene.object(&id).unwrap().transform;
            transform.position = transform.position.with_axis_meters(0, 600.1).unwrap();
            scene.set_transform(&id, transform, None)
        });

        app.start_play_now();
        assert!(app.terrain_writer.is_some());
        assert!(!app.state.is_playing());
        app.finish_terrain_save();
        assert!(
            !app.state.is_playing(),
            "the test does not launch a player binary"
        );
        let autosave = AutosaveStore::for_project(&root)
            .read(Some(&scene_path))
            .copies
            .into_iter()
            .next()
            .expect("scene autosave written before process launch");
        assert!(autosave.contents.contains("PlayTest.rveterrain"));
        assert!(autosave.contents.contains("position_parts"));
        assert!(root.join("Assets/Terrains/PlayTest.rveterrain").is_file());
        assert!(root.join("Assets/Terrains/PlayTest.png").is_file());
        let chunk_path = engine_terrain::TerrainDesc::chunk_path(
            &terrain_path,
            engine_terrain::ChunkCoord::new(0, 0),
        )
        .unwrap();
        assert!(
            root.join("Assets")
                .join(chunk_path.as_str().trim_start_matches('/'))
                .is_file()
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_does_not_start_while_an_acoustic_bake_is_running() {
        let root = project_without_bootstrap("play-during-acoustic-bake");
        let scene_path = VirtualPath::parse("scenes/start.rvescene").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(
            EditorScene::parse(
                scene_path.clone(),
                "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
                crate::scene_edit::no_prefabs(),
            )
            .unwrap(),
        );
        app.state
            .create_object(&crate::scene_edit::NewObject::Empty, None);
        app.state.play_in_process = false;
        std::fs::remove_file(root.join("Assets/scenes/start.rvescene")).unwrap();
        let generation = app.acoustic_bake.mark_running_for_test();
        app.acoustic_bake.cancel();

        app.start_play_now();

        assert!(!app.state.is_playing());
        assert!(
            AutosaveStore::for_project(&root)
                .read(Some(&scene_path))
                .copies
                .is_empty(),
            "Play must be rejected before writing its autosave"
        );
        assert!(app.state.log.entries().any(|entry| {
            entry.level == LogLevel::Error
                && entry.message
                    == "Wait for the acoustic bake to finish before starting embedded Play"
        }));

        app.acoustic_bake.finish_worker_for_test(generation);
        assert!(app.acoustic_bake.poll());
        assert!(!app.acoustic_bake.is_running());
        app.start_play_now();
        assert!(
            !AutosaveStore::for_project(&root)
                .read(Some(&scene_path))
                .copies
                .is_empty(),
            "embedded Play may proceed after worker completion"
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn process_play_is_allowed_during_an_acoustic_bake() {
        let mut app = EditorApp::new(None, None, None, false);
        app.state.play_in_process = true;
        app.acoustic_bake.mark_running_for_test();

        assert_eq!(app.acoustic_bake_play_block_reason(), None);

        app.state.play_in_process = false;
        assert_eq!(
            app.acoustic_bake_play_block_reason(),
            Some("Wait for the acoustic bake to finish before starting embedded Play")
        );
    }

    #[test]
    fn mcp_acoustic_bake_is_rejected_while_play_is_pending() {
        let mut app = EditorApp::new(None, None, None, false);
        app.state.pending_play = true;

        assert_eq!(
            app.mcp_start_acoustic_bake().unwrap_err(),
            "stop Play before baking acoustic data"
        );
        assert!(!app.acoustic_bake.is_running());
    }

    /// Временный проект без сцен; копии в нём пишутся через `AutosaveStore`.
    pub(super) fn temp_project(name: &str) -> std::path::PathBuf {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("rve-editor-{name}-{id}"));
        std::fs::create_dir_all(root.join("Assets")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/start.rvescene\"\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn unreadable_autosave_opens_the_recovery_window_and_logs_the_error() {
        let root = temp_project("unreadable-autosave");
        // Каталог на месте файла копии: прочитать его нельзя.
        std::fs::create_dir_all(root.join(".rve/editor/autosave/~untitled.autosave")).unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(EditorScene::new_untitled().unwrap());

        app.offer_recovery();

        let prompt = app.state.recovery_prompt.as_ref().expect("window opens");
        assert!(prompt.copies.is_empty());
        assert_eq!(prompt.errors.len(), 1);
        assert!(prompt.errors[0].contains("~untitled.autosave"));
        assert_eq!(
            app.state.log.entries().next_back().map(|entry| entry.level),
            Some(LogLevel::Error)
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_restore_keeps_the_recovery_window_open() {
        let mut app = EditorApp::new(None, None, None, false);
        app.state.recovery_prompt = Some(RecoveryPrompt {
            scene: None,
            copies: vec![RecoveryCopy {
                contents: "[[objects]\n".to_owned(),
                saved_at: std::time::SystemTime::UNIX_EPOCH,
                restore_error: None,
            }],
            errors: Vec::new(),
        });

        app.state.action(Action::RestoreAutosave(0));
        app.run_actions();

        let prompt = app
            .state
            .recovery_prompt
            .as_ref()
            .expect("window stays open");
        assert!(prompt.copies[0].restore_error.is_some());
    }

    #[test]
    fn broken_newest_copy_is_skipped_by_restoring_the_previous_one_from_the_same_window() {
        let previous = EditorScene::new_untitled()
            .unwrap()
            .document()
            .to_toml()
            .unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.recovery_prompt = Some(RecoveryPrompt {
            scene: None,
            copies: vec![
                RecoveryCopy {
                    contents: "[[objects]\n".to_owned(),
                    saved_at: std::time::SystemTime::UNIX_EPOCH,
                    restore_error: None,
                },
                RecoveryCopy {
                    contents: previous,
                    saved_at: std::time::SystemTime::UNIX_EPOCH,
                    restore_error: None,
                },
            ],
            errors: Vec::new(),
        });

        app.state.action(Action::RestoreAutosave(0));
        app.run_actions();
        let prompt = app
            .state
            .recovery_prompt
            .as_ref()
            .expect("window stays open");
        assert!(prompt.copies[0].restore_error.is_some());
        assert!(prompt.copies[1].restore_error.is_none());

        app.state.action(Action::RestoreAutosave(1));
        app.run_actions();
        assert!(app.state.recovery_prompt.is_none());
        assert_eq!(
            app.state.scene.as_ref().unwrap().document().objects.len(),
            2
        );
    }

    #[test]
    fn failed_discard_keeps_the_recovery_window_open_with_the_path() {
        let root = temp_project("failed-discard");
        // Непустой каталог на месте прежнего файла: `remove_file` его не удалит. Путь собирается
        // по компонентам, как в `AutosaveStore::for_project`, чтобы `display()` совпал на Windows.
        let legacy = root
            .join(".rve")
            .join("editor")
            .join("autosave")
            .join("~untitled.autosave");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("inner"), "x").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.recovery_prompt = Some(RecoveryPrompt {
            scene: None,
            copies: Vec::new(),
            errors: Vec::new(),
        });

        app.state.action(Action::DiscardAutosave);
        app.run_actions();
        // Повторный Discard не дублирует ошибку в окне.
        app.state.action(Action::DiscardAutosave);
        app.run_actions();

        let prompt = app
            .state
            .recovery_prompt
            .as_ref()
            .expect("window stays open");
        assert_eq!(prompt.errors.len(), 1);
        assert!(prompt.errors[0].starts_with(&legacy.display().to_string()));
        assert_eq!(
            app.state.log.entries().next_back().map(|entry| entry.level),
            Some(LogLevel::Error)
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn discard_removes_the_copies_and_closes_the_window() {
        let root = temp_project("discard");
        let store = AutosaveStore::for_project(&root);
        store.write(None, "untitled copy").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.recovery_prompt = Some(RecoveryPrompt {
            scene: None,
            copies: Vec::new(),
            errors: Vec::new(),
        });

        app.state.action(Action::DiscardAutosave);
        app.run_actions();

        assert!(app.state.recovery_prompt.is_none());
        assert!(store.read(None).copies.is_empty());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn autosave_warning_is_logged_once_while_it_stays_the_same() {
        let root = temp_project("autosave-warning");
        // Прежний файл `~untitled` — каталог: вторая запись не может его удалить.
        std::fs::create_dir_all(root.join(".rve/editor/autosave/~untitled.autosave")).unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(EditorScene::new_untitled().unwrap());
        let warnings = |app: &EditorApp| {
            app.state
                .log
                .entries()
                .filter(|entry| {
                    entry.level == LogLevel::Warn && entry.message.contains("~untitled.autosave")
                })
                .count()
        };

        for _ in 0..3 {
            app.state
                .create_object(&crate::scene_edit::NewObject::Empty, None);
            app.write_autosave();
        }

        // Первая запись заполняет один слот, вторая и третья пытаются удалить прежний файл.
        assert_eq!(warnings(&app), 1);
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn terrain_modal_discards_queued_actions_and_blocks_console() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        app.state.scene = Some(EditorScene::new_untitled().unwrap());
        app.state.terrain_generate.confirmation = Some(crate::terrain_generate::Kind::Generate);
        for action in [
            Action::NewScene,
            Action::OpenScene(None),
            Action::OpenProject,
            Action::Save,
            Action::SaveAs,
            Action::Play,
            Action::Exit,
        ] {
            app.state.action(action);
        }
        app.run_actions();
        assert!(app.state.scene.is_some());
        assert!(app.state.unsaved_prompt.is_none());
        assert!(!app.exit);
        assert!(console_modal_open(&app.state));
    }

    #[test]
    fn player_settings_precede_the_save_prompt_and_preserve_the_confirmed_request() {
        let root = temp_project("player-settings");
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        app.state.project = Some(OpenProject::open(&root).unwrap());
        let mut scene = EditorScene::new_untitled().unwrap();
        scene
            .create_object(&crate::scene_edit::NewObject::Empty, None)
            .unwrap();
        app.state.scene = Some(scene);
        app.state.action(Action::BuildPlayer { with_server: true });
        app.run_actions();
        let dialog = app.state.build_settings.as_ref().unwrap();
        assert!(dialog.with_server);
        assert_eq!(dialog.profile, crate::build::BuildProfile::Release);
        assert!(app.state.unsaved_prompt.is_none());
        assert!(app.state.build.is_none());
        app.state.action(Action::NewScene); // Queued input behind the settings modal is ignored.
        app.run_actions();
        assert!(app.state.unsaved_prompt.is_none());
        app.state.build_settings.take();
        let action = Action::BuildPlayerAt {
            output: root.join("export"),
            with_server: true,
            profile: crate::build::BuildProfile::Debug,
        };
        app.state.action(action.clone());
        app.run_actions();
        assert_eq!(app.state.unsaved_prompt.as_ref().unwrap().then, action);
        assert!(app.state.build.is_none());
        assert!(!root.join("export").exists());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn build_from_disk_keeps_unsaved_scene_and_its_recovery_copy() {
        let root = temp_project("build-autosave");
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(EditorScene::new_untitled().unwrap());
        app.state
            .create_object(&crate::scene_edit::NewObject::Empty, None);
        app.write_autosave();
        let store = AutosaveStore::for_project(&root);
        let copy = store.read(None).copies.remove(0).contents;
        // If the destination appeared after preview, starting the build must fail cleanly.
        app.state
            .action(Action::Discard(Box::new(Action::BuildPlayerAt {
                output: root.clone(),
                with_server: false,
                profile: crate::build::BuildProfile::Release,
            })));
        app.run_actions();
        assert_eq!(app.state.build_succeeded, Some(false));
        assert!(app.state.scene.as_ref().unwrap().is_dirty());
        assert!(app.state.build_output_tail[0].contains("already exists"));
        assert_eq!(store.read(None).copies[0].contents, copy);
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    // A fake exporter stays alive after its last stage until the test permits real exit.
    #[test]
    fn waiting_export_helper() {
        let Ok(gate) = std::env::var("RVE_TEST_EXPORT_GATE") else {
            return;
        };
        eprintln!("RVE_BUILD_STAGE:package");
        println!("Build completed: this text is not an exit status");
        while !Path::new(&gate).is_file() {
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("rve-build: simulated export failure");
        std::process::exit(2);
    }

    #[test]
    fn player_progress_only_unlocks_after_process_exit_and_drained_logs() {
        let root = temp_project("export-gate");
        let gate = root.join("exit");
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "app::tests::waiting_export_helper",
                "--nocapture",
                "-q",
            ])
            .env("RVE_TEST_EXPORT_GATE", &gate);
        app.state.build =
            Some(crate::build::BuildJob::spawn(command, root.join("export")).unwrap());
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.state.build.as_ref().and_then(|job| job.stage)
            != Some(crate::build::BuildStage::Package)
        {
            assert!(Instant::now() < deadline);
            app.poll_build();
            std::thread::yield_now();
        }
        assert!(app.state.editor_modal_open());
        assert_eq!(app.state.build_succeeded, None);
        app.state.action(Action::Exit);
        app.state.action(Action::BuildPlayer { with_server: false });
        app.run_actions();
        assert!(!app.exit && app.state.build_settings.is_none());
        assert!(console_modal_open(&app.state)); // also blocks the Backquote overlay
        std::fs::write(&gate, []).unwrap();
        while app.state.editor_modal_open() {
            assert!(Instant::now() < deadline);
            app.poll_build();
            std::thread::yield_now();
        }
        assert_eq!(app.state.build_succeeded, Some(false));
        assert!(
            app.state
                .build_output_tail
                .iter()
                .any(|line| line == "rve-build: simulated export failure")
        );
        assert!(
            app.state
                .build_output_tail
                .last()
                .unwrap()
                .starts_with("Build failed:")
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keep_closes_the_recovery_window_and_leaves_the_copy_on_disk() {
        let root = temp_project("keep-autosave");
        let store = AutosaveStore::for_project(&root);
        store.write(None, "untitled copy").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.state.scene = Some(EditorScene::new_untitled().unwrap());
        app.offer_recovery();
        assert!(app.state.recovery_prompt.is_some());

        app.state.action(Action::KeepAutosave);
        app.run_actions();

        assert!(app.state.recovery_prompt.is_none());
        assert_eq!(
            store
                .read(None)
                .copies
                .first()
                .map(|copy| copy.contents.as_str()),
            Some("untitled copy")
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opening_a_project_forgets_screen_shader_errors_of_the_previous_one() {
        let mut app = EditorApp::new(None, None, None, false);
        app.state.screen_shader_errors.insert(
            "/fx/old.glsl".to_owned(),
            "ошибка прежнего проекта".to_owned(),
        );
        app.reset_project_assets();
        assert!(app.state.screen_shader_errors.is_empty());
    }

    #[test]
    fn backquote_toggle_respects_editor_modals() {
        let mut state = EditorState::new(None);
        let mut overlay = ConsoleOverlay::default();
        assert!(toggle_console(&mut state, &mut overlay));
        assert!(state.console_open);
        assert!(overlay.is_open());
        assert!(toggle_console(&mut state, &mut overlay));
        assert!(!state.console_open);

        state.apply_prompt = Some("camera".to_owned());
        assert!(!toggle_console(&mut state, &mut overlay));
        assert!(!state.console_open);
        assert!(!overlay.is_open());
    }

    #[test]
    fn enter_submits_help_to_the_editor_console_log() {
        let mut state = EditorState::new(None);
        let ctx = egui::Context::default();
        let mut overlay = ConsoleOverlay::default();
        state.console_open = true;
        overlay.set_open(true);
        console_frame(&ctx, &mut overlay, Vec::new());
        console_frame(&ctx, &mut overlay, vec![Event::Text("help".to_owned())]);
        let output = console_frame(
            &ctx,
            &mut overlay,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: Some(Key::Enter),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(output.submitted.as_deref(), Some("help"));
        submit_console_command(&mut state, output.submitted.as_deref().unwrap());
        assert!(
            state
                .log
                .entries()
                .any(|entry| entry.message.starts_with("help —"))
        );
    }

    #[test]
    fn clear_builtin_keeps_only_its_command_echo() {
        let mut state = EditorState::new(None);
        state.log.push(LogLevel::Warn, "old output");
        submit_console_command(&mut state, "clear");
        assert_eq!(state.log.entries().count(), 1);
        assert_eq!(state.log.entries().next().unwrap().message, "> clear");
    }

    #[test]
    fn script_commands_work_in_play_and_other_commands_are_rejected_outside_play() {
        let mut state = EditorState::new(None);
        submit_console_command(&mut state, "scene.reload");
        assert!(state.log.entries().any(|entry| {
            entry.level == LogLevel::Error && entry.message == "доступно только в Play"
        }));

        let document = SceneDocument::parse(
            "scene.rvescene",
            r#"
[[assets]]
path = "/console.lua"
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects.lite_scripts]]
path = "/console.lua"
"#,
        )
        .unwrap();
        let script = r#"
local S = {}
function S:on_start()
  rve.console.register("editor.echo", function(args)
    rve.console.write(args[1], "warning")
  end, "write an editor message")
end
return S
"#;
        state.play = Some(PlaySession::start(&document, None, |_| Ok(script.to_owned())).unwrap());
        state.play.as_mut().unwrap().tick().unwrap();
        submit_console_command(&mut state, "editor.echo hello");
        assert!(
            state
                .log
                .entries()
                .any(|entry| { entry.level == LogLevel::Warn && entry.message.ends_with("hello") })
        );
    }

    #[test]
    fn play_file_dialogs_reach_scripts_and_window_requests_are_reported() {
        let mut state = EditorState::new(None);
        let document = SceneDocument::parse(
            "scene.rvescene",
            r#"
[[assets]]
path = "/picker.lua"
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects.lite_scripts]]
path = "/picker.lua"
"#,
        )
        .unwrap();
        let script = r#"
local S = {}
function S:on_update()
  if not self.dialog then
    self.dialog = rve.dialog.open_file({ title = "Pick" })
    rve.window.set_fullscreen(true)
  else
    local paths = rve.dialog.poll(self.dialog)
    if paths then rve.log("picked " .. paths[1]) end
  end
end
return S
"#;
        state.play = Some(PlaySession::start(&document, None, |_| Ok(script.to_owned())).unwrap());
        state.play.as_mut().unwrap().tick().unwrap();
        let mut titles = Vec::new();
        apply_play_platform_requests(&mut state, |request| {
            titles.push(request.title.clone());
            vec![std::path::PathBuf::from("map.json")]
        });
        assert_eq!(titles, [Some("Pick".to_owned())]);
        assert!(
            state
                .log
                .entries()
                .any(|entry| entry.level == LogLevel::Warn
                    && entry.message.contains("полноэкранный"))
        );
        state.play.as_mut().unwrap().tick().unwrap();
        let events = state.play.as_mut().unwrap().drain_events();
        assert!(
            events
                .iter()
                .any(|event| event.message == "picked map.json"),
            "{events:?}"
        );
    }

    #[test]
    fn script_quit_stops_play_and_returns_to_the_editor() {
        let document = SceneDocument::parse(
            "scene.rvescene",
            r#"
[[assets]]
path = "/quit.lua"
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects.lite_scripts]]
path = "/quit.lua"
"#,
        )
        .unwrap();
        let script = r#"
local S = {}
function S:on_start() end
function S:on_update()
  rve.app.quit()
end
function S:on_destroy()
  rve.log_info("quit destroy")
end
return S
"#;
        let mut app = EditorApp::new(None, None, None, false);
        app.state.play =
            Some(PlaySession::start(&document, None, |_| Ok(script.to_owned())).unwrap());
        app.state.play.as_mut().unwrap().tick().unwrap();

        assert!(EditorApp::stop_play_if_requested(&mut app.state, None));

        assert!(app.state.play.is_none());
        assert!(!app.exit);
        assert!(app.state.log.entries().any(|entry| {
            entry.level == LogLevel::Info && entry.message == "Play stopped by script request"
        }));
        assert!(
            app.state
                .log
                .entries()
                .any(|entry| entry.message.contains("quit destroy")),
            "{:?}",
            app.state
                .log
                .entries()
                .map(|entry| &entry.message)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn particle_commands_returned_by_an_unrendered_frame_stay_ahead_of_newer_ones() {
        let document = SceneDocument::parse(
            "scene.rvescene",
            r#"
[[assets]]
path = "/fx.lua"
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects]]
id = "fire"
[objects.particle_emitter]
[[objects.lite_scripts]]
path = "/fx.lua"
"#,
        )
        .unwrap();
        let script = r#"
local S = {}
function S:on_update()
  self.ticks = (self.ticks or 0) + 1
  if self.ticks == 1 then
    rve.find("fire"):particles_restart()
  else
    rve.find("fire"):particles_emit(4)
  end
end
return S
"#;
        let mut session = PlaySession::start(&document, None, |_| Ok(script.to_owned())).unwrap();
        session.tick().unwrap();
        let first = session.take_particle_commands();
        let commands = |queue: &engine_scene_render::ParticleCommandQueue| {
            queue
                .iter()
                .map(|placed| placed.command)
                .collect::<Vec<_>>()
        };
        assert!(
            matches!(
                commands(&first).as_slice(),
                [engine_scene::world::ParticleCommand::Restart { .. }]
            ),
            "{first:?}"
        );
        session.tick().unwrap();
        session.restore_particle_commands(first.clone());
        let delivered = commands(&session.take_particle_commands());
        assert_eq!(delivered.len(), 2, "{delivered:?}");
        assert_eq!(
            delivered[0],
            commands(&first)[0],
            "возвращённая команда идёт первой"
        );
        assert!(matches!(
            delivered[1],
            engine_scene::world::ParticleCommand::Burst { count: 4, .. }
        ));
    }

    /// Ждёт завершения Play-процесса через события читателей, а не опросом по таймеру.
    fn wait_for_play_process_exit(app: &mut EditorApp) {
        let started = Instant::now();
        while app.state.play_process.is_some() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "Play process did not finish"
            );
            app.poll_play_process(Instant::now());
            if let Some(process) = app.state.play_process.as_mut() {
                process.wait_event(Duration::from_millis(100));
            }
        }
    }

    fn separate_play(app: &mut EditorApp, mode: &str) {
        let launch = crate::play_process::test_stub_launch(mode, Vec::new());
        let process = PlayProcess::spawn(launch, Instant::now(), Arc::new(|| {})).unwrap();
        app.state.play_process = Some(process);
    }

    #[test]
    fn separate_play_process_blocks_edits_logs_its_output_and_returns_to_edit_mode() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        separate_play(&mut app, "hang");
        assert!(app.state.is_playing());

        // Журнал процесса попадает в Console до остановки: hang-стаб сообщает pid потомка.
        let started = Instant::now();
        while !app
            .state
            .log
            .entries()
            .any(|entry| entry.level == LogLevel::Info && entry.message.contains("descendant"))
        {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no log line from the process"
            );
            app.poll_play_process(Instant::now());
            if let Some(process) = app.state.play_process.as_mut() {
                process.wait_event(Duration::from_millis(100));
            }
        }

        // Hang-стаб не выходит по `stop`: срок остановки проверяется синтетическим временем.
        assert_eq!(app.mcp_stop_play(), "stopping");
        let deadline = app
            .state
            .play_process
            .as_ref()
            .and_then(PlayProcess::next_deadline)
            .expect("stop deadline");
        app.poll_play_process(deadline);
        wait_for_play_process_exit(&mut app);

        assert!(
            !app.state.is_playing(),
            "after exit the editor is back in edit mode"
        );
        assert!(app.state.log.entries().any(|entry| {
            entry.level == LogLevel::Warn && entry.message.contains("завершён редактором")
        }));
    }

    #[test]
    fn exit_waits_for_the_separate_play_process_before_closing_the_editor() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        separate_play(&mut app, "exit");
        app.state.action(Action::Exit);
        app.run_actions();
        assert!(!app.exit, "the window stays open while rve-player runs");
        assert!(app.state.play_process.is_some());
        assert_eq!(app.state.play_deferred, Some(Action::Exit));

        wait_for_play_process_exit(&mut app);
        assert!(
            app.exit,
            "the deferred exit runs after the process has finished"
        );
        assert!(app.state.play_deferred.is_none());
        assert!(
            app.state
                .log
                .entries()
                .any(|entry| { entry.level == LogLevel::Info && entry.message == "Play stopped" })
        );
    }

    #[test]
    fn separate_play_process_rejects_scene_switches_and_defers_only_exit_and_project_changes() {
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));
        separate_play(&mut app, "exit");
        app.state.action(Action::NewScene);
        app.state
            .action(Action::OpenScene(Some("scenes/main.rvescene".to_owned())));
        app.run_actions();
        assert!(app.state.play_deferred.is_none());
        // Консоль не дублирует подряд идущее сообщение, поэтому проверяется наличие, а не число.
        assert!(app.state.log.entries().any(|entry| {
            entry.level == LogLevel::Error && entry.message == "Сначала остановите Play-режим"
        }));

        app.state.action(Action::OpenProject);
        app.run_actions();
        assert_eq!(app.state.play_deferred, Some(Action::OpenProject));

        // Отложенный выход не перезаписывается последующей сменой проекта.
        app.state.action(Action::Exit);
        app.state
            .action(Action::OpenProjectAt(PathBuf::from("/nonexistent/project")));
        app.run_actions();
        assert_eq!(app.state.play_deferred, Some(Action::Exit));

        wait_for_play_process_exit(&mut app);
        assert!(app.exit, "the kept exit closes the editor after Play stops");
    }

    fn play_snapshots(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn opening_a_project_removes_play_scenes_of_a_finished_editor() {
        let parent =
            std::env::temp_dir().join(format!("rve-stale-play-scenes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let root = crate::new_project::create_project("Stale", &parent).unwrap();
        // `child` не освобождается до конца теста: его номер не достанется другому процессу.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let scene = |pid| {
            root.join("Assets")
                .join(crate::play_scenes::file_name(pid, 5))
        };
        let (stale, live) = (scene(child.id()), scene(std::process::id()));
        std::fs::write(&stale, "").unwrap();
        std::fs::write(&live, "").unwrap();
        let mut app = EditorApp::new_for_mcp_tests_with_state(EditorState::new(None));

        // Занятый файл удалить нельзя, но проект открывается.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&stale)
                .unwrap();
            app.open_project(&root, false).unwrap();
            assert!(app.state.project.is_some());
            assert!(stale.exists());
            drop(held);
        }

        app.open_project(&root, false).unwrap();
        assert!(!stale.exists());
        assert!(live.exists());
        drop(app);
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn process_play_scene_snapshot_contains_the_open_document() {
        let root =
            std::env::temp_dir().join(format!("rve-play-scene-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Assets")).unwrap();
        let mut scene = EditorScene::parse(
            VirtualPath::parse("scenes/open.rvescene").unwrap(),
            "[[objects]]\nid = \"unsaved-object\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n",
            crate::scene_edit::no_prefabs(),
        )
        .unwrap();

        scene
            .set_wind(
                Some(engine_scene::SceneWind {
                    strength: 7.0,
                    ..Default::default()
                }),
                None,
            )
            .unwrap();
        let (path, virtual_path) = write_play_scene_snapshot(&root, &scene).unwrap();

        assert!(virtual_path.starts_with("rve-play-"));
        assert!(virtual_path.ends_with(".rvescene"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("id = \"unsaved-object\"")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let document = engine_scene::SceneDocument::parse("play.rvescene", &text).unwrap();
        assert_eq!(document.wind.unwrap().strength, 7.0);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn process_play_copies_the_baked_files_next_to_the_scene_snapshot() {
        let root = std::env::temp_dir().join(format!("rve-play-nav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        let mut scene = EditorScene::parse(
            VirtualPath::parse("scenes/open.rvescene").unwrap(),
            "[navigation]\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"room\"\n[objects.acoustic_probes]\nhalf_extents = [1.0, 1.0, 1.0]\nspacing = 1.0\nheight = 1.0\n",
            crate::scene_edit::no_prefabs(),
        )
        .unwrap();
        let snapshot = root.join("Assets/rve-play-1-2.rvescene");
        let copy = |scene: &EditorScene| {
            let mut copies = Vec::new();
            copy_play_sidecars(&root, scene, &snapshot, &mut copies).unwrap();
            copies
        };
        assert!(copy(&scene).is_empty());

        std::fs::write(root.join("Assets/scenes/open.rvenav"), b"mesh").unwrap();
        std::fs::write(root.join("Assets/scenes/open.rveacoustics"), b"reverb").unwrap();
        let mesh = root.join("Assets/rve-play-1-2.rvenav");
        let reverb = root.join("Assets/rve-play-1-2.rveacoustics");
        assert_eq!(copy(&scene), [mesh.clone(), reverb.clone()]);
        assert_eq!(std::fs::read(&mesh).unwrap(), b"mesh");
        assert_eq!(std::fs::read(&reverb).unwrap(), b"reverb");

        // Копии удаляются вместе со снимком, даже если процесс не запустился.
        std::fs::remove_file(&mesh).unwrap();
        std::fs::remove_file(&reverb).unwrap();
        let failed = spawn_play_process(
            &root,
            None,
            None,
            Some(&scene),
            false,
            root.join("no-such-player"),
            &[],
            None,
            Arc::new(|| {}),
        );
        assert!(failed.is_err());
        let left = std::fs::read_dir(root.join("Assets"))
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().path().is_file())
            .count();
        assert_eq!(left, 0);

        scene.set_navigation(None, None).unwrap();
        assert_eq!(copy(&scene), [reverb]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsaved_prefab_snapshot_lives_until_the_player_exits_and_is_removed_on_a_failed_start() {
        let root = std::env::temp_dir().join(format!("rve-play-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(root.join("Assets")).unwrap();
        std::fs::write(root.join("prefabs.rveprefabs"), "").unwrap();
        let list = ProjectPrefabs::open(&root);
        let play_dir = root.join(".rve/editor/play");

        // Бинарь не существует: снимок записан, но после сбоя запуска удалён.
        let failed = spawn_play_process(
            &root,
            None,
            Some(&list),
            None,
            false,
            root.join("no-such-player"),
            &[],
            None,
            Arc::new(|| {}),
        );
        assert!(failed.is_err());
        assert!(play_snapshots(&play_dir).is_empty());

        // Тестовый бинарь запускается как player: он выходит сразу, не разбирая аргументы. Путь
        // библиотеки передаётся строкой и не открывается, поэтому её загрузка не запускается.
        let mut process = spawn_play_process(
            &root,
            Some(Path::new("/nonexistent/lib.dylib")),
            Some(&list),
            None,
            false,
            std::env::current_exe().unwrap(),
            &[],
            None,
            Arc::new(|| {}),
        )
        .expect("spawn test binary as a player");
        assert_eq!(
            play_snapshots(&play_dir).len(),
            1,
            "the snapshot exists while the process is alive"
        );
        let started = Instant::now();
        while !process.is_finished() {
            assert!(started.elapsed() < Duration::from_secs(20), "no finish");
            process.poll(Instant::now());
            process.wait_event(Duration::from_millis(100));
        }
        assert!(play_snapshots(&play_dir).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
