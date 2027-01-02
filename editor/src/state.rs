//! Состояние редактора, общее для панелей и обработчиков действий; не зависит от GPU.

use crate::asset_watch::AssetChanges;
use crate::assets_fs::{AssetEntry, AssetKind};
use crate::build::{BuildJob, BuildProfile, BuildSettings, ScriptGeneration, ScriptsJob};
use crate::console::ConsoleLog;
use crate::external_editor::ExternalEditor;
use crate::icons::IconCache;
use crate::materials::MaterialLibrary;
use crate::play::PlaySession;
use crate::play_cursor::PlayCursor;
use crate::play_network::PlayNetworkForm;
use crate::play_process::PlayProcess;
use crate::previews::PreviewCache;
use crate::profile::EditorProfile;
use crate::project::OpenProject;
use crate::project_prefabs::ProjectPrefabs;
use crate::scene_edit::{Component, EditorScene, NewObject};
use crate::viewport::animation::{AnimationPreview, PreviewStatus};
use crate::viewport::camera::{EditorCamera, View};
use crate::viewport::colliders::ColliderCache;
use crate::viewport::gizmo::{GizmoDrag, GizmoSpace, GizmoTool, SnapSettings};
use crate::viewport::model_loader::ModelLoader;
use crate::viewport::picking::PickCache;
use engine_animation::AnimationBridge;
use engine_assets::Model;
use engine_files::VirtualPath;
use engine_input::GamepadBackend;
use engine_render::DebugView;
use engine_scene::{AntiAliasing, CameraSettings, ScenePosition, World};
use engine_script::{ParamSchema, ScriptInterruptHandle, ScriptLibrary};
use engine_terrain::{ChunkCoord, TerrainDesc};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// Сколько может выполняться chunk Lua при чтении схемы, прежде чем его прервут.
const SCHEMA_TIMEOUT: Duration = Duration::from_secs(5);

/// Действие, которое выполняется после построения UI: диалоги ОС блокируют кадр,
/// а смена проекта или сцены затрагивает данные, заимствованные панелями.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    NewScene,
    /// `None` — выбрать файл в диалоге.
    OpenScene(Option<String>),
    OpenAsset(String),
    CloseAsset,
    /// Сначала закрыть ресурс, затем отдельно проверить несохранённую сцену.
    LeaveAsset(Box<Action>),
    OpenProject,
    /// Открыть проект из списка недавних.
    OpenProjectAt(PathBuf),
    NewProject,
    CreateProject {
        name: String,
        parent: PathBuf,
    },
    Save,
    SaveAs,
    BakeAcoustics,
    CancelAcousticBake,
    /// Файл ресурса записан редактором: сцена обновляется, не дожидаясь watcher.
    AssetSaved(String),
    /// Acoustic material was saved and may invalidate a scene bake.
    AcousticMaterialSaved(String),
    /// Сохранить в явно заданный путь без системного диалога.
    SaveAsAt(String),
    SaveTerrain,
    Exit,
    Play,
    Stop,
    ImportDialog,
    ImportFiles(Vec<PathBuf>),
    /// Отразить собственную файловую операцию в дереве Project.
    RefreshTree,
    AssetsRelocated,
    /// Открыть настройки экспорта, не сохраняя сцену до подтверждения.
    BuildPlayer {
        with_server: bool,
    },
    /// После подтверждения собрать игру в итоговый каталог без системного диалога.
    BuildPlayerAt {
        profile: BuildProfile,
        output: PathBuf,
        with_server: bool,
    },
    /// Сохранить поддерево объекта в новый префаб и заменить его экземпляром.
    CreatePrefab(String),
    /// Перенести overrides объекта экземпляра в файл префаба.
    ApplyToPrefab(String),
    /// Сохранить сцену и при успехе выполнить действие.
    SaveThen(Box<Action>),
    /// Выполнить действие, отбросив несохранённые изменения.
    Discard(Box<Action>),
    /// Открыть сцену из найденной копии автосохранения с данным индексом.
    RestoreAutosave(usize),
    /// Удалить найденные автосохранения.
    DiscardAutosave,
    /// Закрыть окно восстановления, оставив копии на диске.
    KeepAutosave,
    /// Восстановить проект из окна восстановления и открыть его.
    RepairProject,
    /// Открыть проект из окна восстановления, ничего не меняя.
    OpenProjectUnrepaired,
    /// Закрыть окно восстановления проекта.
    CloseProjectRepair,
    /// Команда буфера обмена из меню Edit или горячей клавиши.
    Clipboard(crate::clipboard::ClipboardCommand),
}

/// Найденное при открытии сцены автосохранение.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryPrompt {
    /// Сцена копий; `None` — несохранённая новая сцена.
    pub scene: Option<VirtualPath>,
    /// Исправные копии, на которые можно нажать Restore.
    pub copies: Vec<RecoveryCopy>,
    /// Ошибки чтения файлов копий.
    pub errors: Vec<String>,
}

/// Копия в окне восстановления.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryCopy {
    pub contents: String,
    pub saved_at: std::time::SystemTime,
    /// Причина неудачного Restore; окно остаётся открытым.
    pub restore_error: Option<String>,
}

/// Подтверждение действия при несохранённых изменениях сцены.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnsavedPrompt {
    pub then: Action,
}

/// Перетаскиваемый ресурс из панели Project.
#[derive(Clone, Debug)]
pub struct AssetDrag(pub String);

/// Перетаскиваемый объект из Hierarchy.
#[derive(Clone, Debug)]
pub struct ObjectDrag(pub String);

/// Команда numpad для камеры Scene. Копится между кадрами и применяется в начале кадра.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewCommand {
    /// Навести камеру на выделенный объект.
    Frame,
    Look(View),
    /// Шаг вращения глаза вокруг цели, в радианах.
    Rotate {
        yaw: f32,
        pitch: f32,
    },
    Opposite,
    /// Камера редактора принимает положение и направление камеры вкладки Game.
    AlignToGame,
}

impl ViewCommand {
    /// Повтор клавиши (удержание) допустим только для шагов вращения.
    pub fn repeats(self) -> bool {
        matches!(self, Self::Rotate { .. })
    }
}

/// Сведения о панели Scene за текущий кадр.
#[derive(Clone, Copy, Debug, Default)]
pub struct SceneViewInfo {
    /// Панель показана и её изображение нужно нарисовать в этом кадре.
    pub visible: bool,
    /// Курсор над панелью: ввод Play-режима относится к сцене.
    pub hovered: bool,
    /// Размер изображения в физических пикселях.
    pub size: [u32; 2],
    /// Прямоугольник изображения Game в координатах egui за текущий кадр.
    pub rect: Option<egui::Rect>,
    /// Render diagnostic selected for this panel.
    pub debug_view: DebugView,
    pub show_grid: bool,
    /// Скрывает каркасы камер и света в Scene.
    pub hide_component_wires: bool,
    /// Рисовать рёбра всех коллайдеров; выделенный объект рисуется всегда.
    pub show_colliders: bool,
    /// Рисовать аудиозоны всех объектов; выделенная зона рисуется всегда.
    pub show_audio_zones: bool,
    /// Рисовать акустические формы и объёмы зондов всех объектов; выделенные — всегда.
    pub show_acoustics: bool,
    /// Скрывает линии сплайнов; сплайн выделенного объекта рисуется всегда.
    pub hide_splines: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MaterialPreviewPrimitive {
    Plane,
    #[default]
    Cube,
    Sphere,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MaterialPreviewViewInfo {
    pub visible: bool,
    pub size: [u32; 2],
}

/// Раздельные заимствования состояния для подготовки кадра сцены.
pub struct FrameParts<'a> {
    pub compression: &'a mut crate::terrain_compression::Preview,
    pub world: &'a mut World,
    pub scene: &'a mut EditorScene,
    pub project: &'a OpenProject,
    pub materials: &'a MaterialLibrary,
    pub models: &'a mut HashMap<String, Arc<Model>>,
    pub probes: &'a mut ProbeBakes,
    pub loader: &'a mut ModelLoader,
    pub log: &'a mut ConsoleLog,
    /// Мост аниматоров Play; `None` в режиме редактирования.
    pub animation: Option<&'a AnimationBridge>,
    pub animation_preview: &'a mut AnimationPreview,
    /// Сведения превью для инспектора, которые пересчитывает кадр.
    pub animation_status: &'a mut PreviewStatus,
    /// Id выбранного объекта: превью работает только с ним.
    pub selected: Option<String>,
}

#[derive(Clone, Copy)]
pub enum RenameFocus {
    Edit,
    SelectAll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SceneMaterialDrag {
    pub path: VirtualPath,
    pub object: String,
    pub part: usize,
}

/// Настройки кнопки Test окна Pad Presets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PadTestSettings {
    /// Слот 1–4 или 0 для всех падов.
    pub pad: u8,
    /// Задержка перед началом, в секундах.
    pub delay: f32,
    /// Сколько раз подряд проиграть пресет.
    pub repeats: u32,
    pub cursor: f32,
    pub live_lights: bool,
    pub live_triggers: bool,
    pub visible: bool,
}

impl Default for PadTestSettings {
    fn default() -> Self {
        Self {
            pad: 0,
            delay: 0.0,
            repeats: 1,
            cursor: 0.0,
            live_lights: false,
            live_triggers: false,
            visible: false,
        }
    }
}

#[derive(Default)]
pub struct ProbeBakes {
    scene: Option<(bool, u64)>,
    pub inputs: Option<[u64; 4]>,
    static_decals: Vec<engine_render::Decal>,
    receivers: Vec<(engine_scene::ObjectHandle, u8)>,
    pub requested: [bool; 2],
    pub status: [engine_render::ProbeStatus; 2],
}

impl ProbeBakes {
    // Play can change static projectors and receiver layers without editing the document.
    pub fn sync_decals(
        &mut self,
        decals: &[engine_render::Decal],
        frame: &engine_scene::SceneFrame,
        world: &engine_scene::World,
    ) -> bool {
        // Перенос матрицы зависит от сектора камеры, место проектора задаёт точная позиция.
        let projectors = decals.iter().filter(|d| d.is_static).map(|decal| {
            let mut decal = *decal;
            decal.model[3] = [0.0, 0.0, 0.0, 1.0];
            decal
        });
        let mut changed = self.static_decals.iter().copied().ne(projectors.clone());
        if changed {
            self.static_decals.clear();
            self.static_decals.extend(projectors);
        }
        if self.static_decals.is_empty() {
            self.receivers.clear();
            return changed;
        }
        let receivers = frame
            .meshes
            .iter()
            .filter(|m| world.is_static(m.object) == Some(true))
            .map(|m| (m.object, m.layer))
            .chain(frame.terrains.iter().map(|t| (t.object, t.layer)));
        if self.receivers.iter().copied().ne(receivers.clone()) {
            self.receivers.clear();
            self.receivers.extend(receivers);
            changed = true;
        }
        changed
    }

    // The world owns the generation. Only the UI state is local to the editor.
    pub fn sync_scene(&mut self, playing: bool, source: Option<u64>) {
        let scene = source.map(|id| (playing, id));
        if scene.is_none() || (self.scene.is_some() && self.scene != scene) {
            *self = Self::default();
        }
        self.scene = scene;
    }
}

pub struct EditorState {
    pub probes: ProbeBakes,
    pub dock_pins: crate::layout::DockPins,
    /// Native alpha is effective and this frame has an open, split main dock.
    pub(crate) backdrop_dock_gaps: bool,
    pub ui_document: Option<crate::ui_editor::CanvasEditor>,
    pub ui_pending_path: Option<String>,
    pub ui_editor_requested: bool,
    pub ui_editor_active: bool,
    pub ui_authoring: bool,
    pub ui_editor_rect: Option<egui::Rect>,
    /// Invalidates queued MCP calls whenever a project or scene is replaced.
    pub mcp_generation: u64,
    /// Незавершённый `capture_view`: ответ отправляется, когда кадр отдал PNG или задача снята.
    pub(crate) mcp_capture: Option<crate::mcp::capture::CaptureJob>,
    /// Кодировщик PNG для `capture_view`; поток `rve-mcp-png` создаётся при первом задании.
    pub(crate) png_encoder: crate::mcp::capture::PngEncoder,
    pub project: Option<OpenProject>,
    /// Открытый в подокне «Project Prefabs» список тяжёлых префабов; хранится с несохранёнными правками.
    pub project_prefabs: Option<ProjectPrefabs>,
    /// Вкладка Project Settings, выбранная в текущем открытом проекте.
    pub project_settings_subtab: ProjectSettingsSubtab,
    pub steam_draft: Option<String>,
    /// Несохранённые общие параметры проекта и bootstrap.
    pub project_general: Option<crate::project_general::ProjectGeneralDraft>,
    /// Несохранённые теги и слои проекта (вкладка Project Settings).
    pub tags_layers: Option<crate::project_tags::TagsLayersDraft>,
    /// Несохранённые сплешскрины проекта (вкладка Project Settings).
    pub project_splash: Option<crate::project_splash::ProjectSplashDraft>,
    pub scene: Option<EditorScene>,
    pub viewer: Option<Box<crate::asset_viewer::Viewer>>,
    pub log: ConsoleLog,
    pub profile: EditorProfile,
    pub tool: GizmoTool,
    pub space: GizmoSpace,
    pub snap: SnapSettings,
    pub camera: EditorCamera,
    pub scene_post_path: Option<String>,
    pub scene_post: engine_scene::PostProcessSettings,
    pub scene_post_search: String,
    pub speed_scroll: bool,
    pub speed_until: f64,
    /// Команды numpad для камеры Scene, ожидающие применения в начале кадра.
    pub view_commands: Vec<ViewCommand>,
    pub scroll_navigation: crate::gestures::ScrollNavigation,
    pub last_wheel_trackpad: bool,
    pub smart_zoom: bool,
    pub gizmo_drag: Option<GizmoDrag>,
    /// Режим Edit Points сплайна выделенного объекта.
    pub(crate) spline_edit: Option<crate::ui::scene_view::spline_tools::SplineEdit>,
    pub play: Option<PlaySession>,
    /// Сплешскрины перед сценой in-process Play; пока показ идёт, сессия не тикает.
    pub play_splash: Option<crate::play_splash::PlaySplash>,
    /// Play в отдельном процессе `rve-player`: процесс и журнал его сессии.
    pub play_process: Option<PlayProcess>,
    /// Следующий Play запускается отдельным процессом; копия настройки `play_in_process`.
    pub play_in_process: bool,
    /// Действие, отложенное до выхода Play-процесса: выход или смена проекта.
    pub play_deferred: Option<Action>,
    /// The editor's gamepad backend, created by the first Play or preset test and kept across
    /// sessions.
    pub gamepads: Option<GamepadBackend>,
    /// Пресет геймпада, открытый в окне Pad Presets.
    pub pad_preset: Option<crate::pad_preset_edit::PadPresetDocument>,
    /// Показать окно Pad Presets на следующем кадре.
    pub pad_preset_requested: bool,
    /// Дерево, открытое в окне Tree Generator.
    pub tree_document: Option<crate::tree_edit::TreeDocument>,
    /// Дерево, которое откроется после вопроса о несохранённых правках текущего.
    pub tree_pending_path: Option<String>,
    /// Показать окно Tree Generator на следующем кадре.
    pub tree_editor_requested: bool,
    /// Фокус в окне Tree Generator: его горячие клавиши важнее команд сцены.
    pub tree_editor_active: bool,
    pub tree_preview: crate::tree_edit::TreePreview,
    pub pad_test: PadTestSettings,
    pub pad_wizard: Option<crate::pad_preset_edit::Wizard>,
    /// Тест пресета вне in-process Play держит сессию бэкенда: пады зарегистрированы, опрос идёт
    /// каждый кадр, пока пресет играет.
    pub pad_test_session: bool,
    pub scripts_path: Option<PathBuf>,
    /// Недавние проекты из настроек пользователя, последний открытый — первым.
    pub recent_projects: Vec<PathBuf>,
    /// Фоновая проверка существования недавних проектов.
    pub recent_checks: crate::recent_projects::RecentProjectChecks,
    pub library: Option<ScriptLibrary>,
    /// Библиотека, созданная автоматической сборкой; её копия загружается отдельно от Cargo target.
    pub script_generation: Option<ScriptGeneration>,
    /// Фоновая сборка heavy_scripts при открытии проекта или перед Play.
    pub scripts_job: Option<ScriptsJob>,
    /// Play, ожидающий успешного завершения автоматической сборки скриптов.
    pub pending_play: bool,
    /// Сетевой режим следующего Play и его параметры; пароль живёт только здесь, в памяти.
    pub play_network: PlayNetworkForm,
    pub actions: Vec<Action>,
    pub unsaved_prompt: Option<UnsavedPrompt>,
    pub recovery_prompt: Option<RecoveryPrompt>,
    /// Окно восстановления открываемого проекта.
    pub project_repair: Option<crate::project_repair::ProjectRepairDialog>,
    /// Файл открытой сцены изменён вне редактора при несохранённых правках: текст файла,
    /// ожидающий решения пользователя.
    pub external_scene_prompt: Option<String>,
    /// Проверка файла сцены отложена до конца Play: во время Play документ не меняется.
    pub scene_file_check_pending: bool,
    pub asset_tree: Vec<AssetEntry>,
    pub current_folder: String,
    pub folder_history: crate::ui::project_panel::FolderHistory,
    /// Ресурс, на который перешёл Inspector.
    pub project_selection: Option<String>,
    pub project_files: crate::ui::project_panel::FileSelection,
    pub project_dialog: Option<crate::ui::project_panel::ProjectDialog>,
    /// Значения `.rvephysmat`, `.rveacoustic`, `.camerasettings` или `.postprocess` в Inspector.
    pub asset_edit: Option<crate::ui::asset_inspector::AssetEdit>,
    /// Progress/status for the editor's background Steam Audio scene bake.
    pub acoustic_bake_status: crate::acoustic_bake::AcousticBakeStatus,
    /// Why the Bake Acoustics command is disabled, if the current project cannot bake.
    pub acoustic_bake_unavailable: Option<String>,
    /// Файл или папка из Project, свойства которых показывает Inspector.
    pub inspected_asset: Option<String>,
    pub materials: MaterialLibrary,
    pub external_editor: ExternalEditor,
    pub material_preview: MaterialPreviewViewInfo,
    pub material_preview_primitive: MaterialPreviewPrimitive,
    pub material_preview_yaw: f32,
    pub material_preview_pitch: f32,
    pub material_preview_zoom: f32,
    pub material_preview_asset: Option<String>,
    pub preview_requested: bool,
    pub material_preview_texture: Option<egui::TextureId>,
    pub new_project_dialog: Option<crate::new_project::NewProjectDialog>,
    pub hierarchy_rename: Option<(String, String)>,
    /// Текстовому полю переименования ещё нужно передать фокус; снимается после первого запроса.
    pub hierarchy_rename_focus: Option<RenameFocus>,
    /// В прошлом кадре фокус был в текстовом поле: Esc этого кадра закрывает поле,
    /// а не снимает выделение.
    pub text_focused_last_frame: bool,
    /// Developer console overlays Game and captures editor shortcuts while open.
    pub console_open: bool,
    /// Строки поиска панелей Hierarchy и Project.
    pub hierarchy_filter: String,
    pub hierarchy_selection: crate::ui::hierarchy::HierarchySelection,
    pub project_filter: String,
    /// Компонент, скопированный в Inspector для вставки в объекты.
    pub component_clipboard: Option<Component>,
    /// При последнем открытии меню Edit в буфере обмена ОС были объекты сцены.
    pub clipboard_has_objects: bool,
    pub edit_menu_open: bool,
    pub previews: PreviewCache,
    pub project_previews: crate::previews::ProjectPreviews,
    /// Иконки папок для плиток панели Project.
    pub icons: IconCache,
    pub viewport_texture: Option<egui::TextureId>,
    pub scene_view: SceneViewInfo,
    pub(crate) pending_pick: Option<crate::ui::scene_view::ScenePick>,
    /// Последний отправленный кадр Scene; `None`, пока её картинки нет.
    pub(crate) shown_scene: Option<crate::viewport::render::ShownScene>,
    /// Размеры загруженных картинок и видео проекторов последнего кадра по пути без ведущего `/`.
    pub(crate) projector_source_sizes: HashMap<String, [u32; 2]>,
    /// Растёт при замене сцены и запуске Play: кадры видео прежнего мира больше не нужны.
    video_generation: u64,
    pub(crate) scene_material_drag: Option<SceneMaterialDrag>,
    pub(crate) placement_preview: Option<crate::viewport::placement::PlacementPreview>,
    pub(crate) placement_preview_bounds: Option<(String, [glam::Vec3; 2])>,
    pub compression: crate::terrain_compression::Preview,
    pub terrain_saving: Option<std::sync::Arc<crate::terrain_edit::SaveControl>>,
    pub terrain_generate: crate::terrain_generate::TerrainGenerateManager,
    pub terrain_geo_import: crate::terrain_geo_import::GeoImport,
    /// Background bake of the open scene's navigation mesh.
    pub nav_bake: crate::nav_bake::NavBake,
    pub terrain_chunk_editing: bool,
    pub terrain_tools: crate::ui::scene_view::terrain_tools::Settings,
    /// Рамка превью генерации: место экземпляра тирейна и отрезки относительно него.
    pub terrain_preview_segments: Vec<(engine_scene::WorldPoint, Vec<[glam::Vec3; 2]>)>,
    pub terrain_chunk_coord: [i32; 2],
    pub selected_terrain_chunk: Option<(String, ChunkCoord)>,
    pub game_viewport_texture: Option<egui::TextureId>,
    pub game_view: SceneViewInfo,
    pub scene_camera_flying: bool,
    /// Захват курсора панелью Game во время Play.
    pub play_cursor: PlayCursor,
    /// Optional renderer features used to filter the debug-view controls.
    pub wireframe_supported: bool,
    /// Id камеры вкладки Game; панель заменяет отсутствующую камеру первой в документе.
    pub game_camera: Option<String>,
    /// Объект с новой моделью: после её загрузки камера покажет его, если он почти не виден.
    pub pending_frame: Option<String>,
    /// CPU-модели, загруженные для отрисовки: по ним работают picking и фокус камеры.
    pub models: HashMap<String, Arc<Model>>,
    /// BVH для picking по ключам `models`; сбрасывается вместе с ними.
    pub pick_cache: PickCache,
    /// Объект, чьи overrides ждут подтверждения переноса в префаб.
    pub apply_prompt: Option<String>,
    pub build_settings: Option<BuildSettings>,
    pub build_profile: BuildProfile,
    /// Идущая сборка игры; одновременно — не больше одной.
    pub build: Option<BuildJob>,
    /// Хвост вывода последней/текущей сборки для MCP build_status.
    pub build_output_tail: Vec<String>,
    /// Итог последней сборки: None до завершения, Some(true) при успехе.
    pub build_succeeded: Option<bool>,
    /// Схемы `properties` lite-скриптов по пути; ошибка пишется в Console один раз.
    /// Кэшированные схемы читаются повторно после изменения исходного файла.
    pub lite_schemas: HashMap<String, Result<Option<ParamSchema>, String>>,
    /// Фоновый разбор моделей для `models`.
    pub model_loader: ModelLoader,
    /// Последняя ошибка компиляции экранного шейдера по пути `.glsl`; показывается в инспекторе.
    pub screen_shader_errors: HashMap<String, String>,
    /// Выпуклые оболочки и trimesh для рёбер коллайдеров и ошибок инспектора.
    pub collider_cache: ColliderCache,
    /// Настройки превью аниматора выбранного объекта; меняет инспектор.
    pub animation_preview: AnimationPreview,
    /// Сведения превью, которые кадр передаёт инспектору: движения и время.
    pub animation_status: PreviewStatus,
    edit_world: Option<(u64, World)>,
    dirty_lite_schemas: HashSet<String>,
    camera_settings_error_revision: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProjectSettingsSubtab {
    #[default]
    General,
    TagsLayers,
    Physics,
    Steam,
    Splash,
}

impl EditorState {
    #[cfg(test)]
    pub fn finish_terrain_job_for_tests(&mut self) {
        self.terrain_generate
            .finish_for_tests(self.scene.as_mut().unwrap());
        self.terrain_generate.modal_slot = None;
        self.terrain_generate.finish_tracking();
    }

    pub fn new(scripts_path: Option<PathBuf>) -> Self {
        Self {
            dock_pins: Default::default(),
            backdrop_dock_gaps: false,
            ui_document: None,
            ui_pending_path: None,
            ui_editor_requested: false,
            ui_editor_active: false,
            ui_authoring: false,
            ui_editor_rect: None,
            probes: ProbeBakes::default(),
            mcp_generation: 0,
            mcp_capture: None,
            png_encoder: crate::mcp::capture::PngEncoder::new(),
            project: None,
            project_prefabs: None,
            project_settings_subtab: ProjectSettingsSubtab::General,
            steam_draft: None,
            project_general: None,
            project_splash: None,
            tags_layers: None,
            scene: None,
            viewer: None,
            log: ConsoleLog::default(),
            profile: EditorProfile::default(),
            tool: GizmoTool::Move,
            space: GizmoSpace::Global,
            snap: SnapSettings::default(),
            camera: EditorCamera::default(),
            scene_post_path: None,
            scene_post: Default::default(),
            scene_post_search: String::new(),
            speed_scroll: false,
            speed_until: 0.0,
            view_commands: Vec::new(),
            scroll_navigation: Default::default(),
            last_wheel_trackpad: false,
            smart_zoom: false,
            gizmo_drag: None,
            spline_edit: None,
            play: None,
            play_splash: None,
            play_process: None,
            play_in_process: false,
            play_deferred: None,
            gamepads: None,
            pad_preset: None,
            pad_preset_requested: false,
            tree_document: None,
            tree_pending_path: None,
            tree_editor_requested: false,
            tree_editor_active: false,
            tree_preview: Default::default(),
            pad_test: PadTestSettings::default(),
            pad_wizard: None,
            pad_test_session: false,
            scripts_path,
            recent_projects: Vec::new(),
            recent_checks: Default::default(),
            library: None,
            script_generation: None,
            scripts_job: None,
            pending_play: false,
            play_network: PlayNetworkForm::default(),
            actions: Vec::new(),
            unsaved_prompt: None,
            recovery_prompt: None,
            project_repair: None,
            external_scene_prompt: None,
            scene_file_check_pending: false,
            asset_tree: Vec::new(),
            current_folder: String::new(),
            folder_history: Default::default(),
            project_selection: None,
            project_files: Default::default(),
            project_dialog: None,
            asset_edit: None,
            acoustic_bake_status: Default::default(),
            acoustic_bake_unavailable: Some("Open a saved scene to bake acoustic data".to_owned()),
            inspected_asset: None,
            materials: MaterialLibrary::default(),
            external_editor: ExternalEditor::default(),
            material_preview: MaterialPreviewViewInfo::default(),
            material_preview_primitive: MaterialPreviewPrimitive::default(),
            material_preview_yaw: 0.5,
            material_preview_pitch: 0.25,
            material_preview_zoom: 4.0,
            material_preview_asset: None,
            preview_requested: false,
            material_preview_texture: None,
            new_project_dialog: None,
            hierarchy_rename: None,
            hierarchy_rename_focus: None,
            text_focused_last_frame: false,
            console_open: false,
            hierarchy_filter: String::new(),
            hierarchy_selection: Default::default(),
            project_filter: String::new(),
            component_clipboard: None,
            clipboard_has_objects: false,
            edit_menu_open: false,
            previews: PreviewCache::default(),
            project_previews: Default::default(),
            icons: IconCache::default(),
            viewport_texture: None,
            placement_preview_bounds: None,
            pending_pick: None,
            shown_scene: None,
            projector_source_sizes: HashMap::new(),
            video_generation: 0,
            scene_material_drag: None,
            placement_preview: None,
            scene_view: SceneViewInfo {
                show_grid: true,
                ..Default::default()
            },
            compression: Default::default(),
            terrain_generate: Default::default(),
            terrain_saving: None,
            terrain_geo_import: Default::default(),
            nav_bake: Default::default(),
            terrain_chunk_editing: false,
            terrain_tools: Default::default(),
            terrain_preview_segments: Vec::new(),
            terrain_chunk_coord: [0, 0],
            selected_terrain_chunk: None,
            game_viewport_texture: None,
            scene_camera_flying: false,
            game_view: SceneViewInfo::default(),
            play_cursor: PlayCursor::default(),
            wireframe_supported: false,
            game_camera: None,
            pending_frame: None,
            models: HashMap::new(),
            pick_cache: PickCache::default(),
            build_settings: None,
            build_profile: BuildProfile::Release,
            build: None,
            build_output_tail: Vec::new(),
            build_succeeded: None,
            apply_prompt: None,
            lite_schemas: HashMap::new(),
            model_loader: ModelLoader::default(),
            screen_shader_errors: HashMap::new(),
            collider_cache: ColliderCache::default(),
            animation_preview: AnimationPreview::default(),
            animation_status: PreviewStatus::default(),
            edit_world: None,
            dirty_lite_schemas: HashSet::new(),
            camera_settings_error_revision: None,
        }
    }

    /// Идёт ли Play: встроенный или в отдельном процессе. Пока он идёт, правки запрещены.
    pub fn is_playing(&self) -> bool {
        self.play.is_some() || self.play_process.is_some()
    }

    pub fn advance_mcp_generation(&mut self) {
        self.mcp_generation = self.mcp_generation.wrapping_add(1);
    }

    /// Начинает переименование в Hierarchy; поле получит фокус один раз при отрисовке.
    pub fn begin_hierarchy_rename(&mut self, id: String, text: String) {
        self.hierarchy_rename = Some((id, text));
        self.hierarchy_rename_focus = Some(RenameFocus::Edit);
    }

    pub fn name_new_object(&mut self, id: String) {
        if let Some(object) = self.scene.as_ref().and_then(|scene| scene.object(&id)) {
            self.hierarchy_rename = Some((id, object.display_name().to_owned()));
            self.hierarchy_rename_focus = Some(RenameFocus::SelectAll);
        }
    }

    /// Переход в Play-режим: активное переименование в Hierarchy отменяется.
    pub fn enter_play(&mut self, session: PlaySession) {
        self.play = Some(session);
        self.video_generation += 1;
        self.gizmo_drag = None;
        self.spline_edit = None;
        self.hierarchy_selection = Default::default();
        self.hierarchy_rename = None;
        self.hierarchy_rename_focus = None;
    }

    /// Начинает показ сплешскринов перед сценой Play. Сессия стоит на паузе до конца показа,
    /// поэтому звук `play_on_start` и шаги скриптов не идут под сплешскринами.
    pub fn begin_play_splash(&mut self, splash: crate::play_splash::PlaySplash) {
        if let Some(play) = self.play.as_mut() {
            play.set_paused(true);
            self.play_splash = Some(splash);
        }
    }

    /// Продвигает показ сплешскринов к `now`; по его окончании снимает паузу сессии.
    /// Возвращает `true`, пока показ идёт.
    pub fn advance_play_splash(&mut self, now: std::time::Instant) -> bool {
        if self.play.is_none() {
            self.play_splash = None;
            return false;
        }
        let Some(splash) = self.play_splash.as_mut() else {
            return false;
        };
        splash.update(now);
        if !splash.is_finished() {
            return true;
        }
        self.play_splash = None;
        if let Some(play) = self.play.as_mut() {
            play.set_paused(false);
        }
        false
    }

    /// Конец Play-сессии для геймпадов: вибрация останавливается, пады читаются как отпущенные.
    /// Сам backend остаётся открытым для следующей сессии.
    pub fn end_play_gamepads(&mut self) {
        if let Some(gamepads) = self.gamepads.as_mut() {
            gamepads.end_session();
        }
    }

    /// Открывает пресет геймпада в окне Pad Presets. Несохранённые правки другого пресета не
    /// теряются: окно остаётся на нём, а в журнал пишется ошибка.
    pub fn open_pad_preset(&mut self, path: &str) {
        self.pad_preset_requested = true;
        if self
            .pad_preset
            .as_ref()
            .is_some_and(|document| document.path == path)
        {
            return;
        }
        if let Some(document) = self.pad_preset.as_ref()
            && document.is_dirty()
        {
            self.log.error(format!(
                "{} не сохранён: сохраните или перечитайте его перед открытием {path}",
                document.path
            ));
            return;
        }
        let Some(project) = self.project.as_ref() else {
            return;
        };
        match crate::pad_preset_edit::PadPresetDocument::open(&project.assets_dir, path) {
            Ok(document) => {
                self.stop_pad_preset_test();
                self.pad_test.cursor = 0.0;
                self.pad_preset = Some(document);
            }
            Err(error) => self.log.error(error),
        }
    }

    pub fn monitor_pad(&mut self) {
        if self.is_playing() || self.pad_test_session {
            return;
        }
        let tuning = self
            .project
            .as_ref()
            .map(|project| crate::play::gamepad_tuning(&project.settings.input.gamepad))
            .unwrap_or_default();
        let gamepads = crate::play::editor_gamepads(&mut self.gamepads, tuning);
        gamepads.begin_session(tuning);
        gamepads.start_steam(
            self.project
                .as_ref()
                .and_then(|p| p.settings.steam)
                .map(|s| s.app_id),
        );
        self.pad_test_session = true;
    }

    pub fn test_pad_preset(&mut self, preset: std::sync::Arc<engine_input::PadPreset>) {
        if self.is_playing() {
            return;
        }
        self.monitor_pad();
        self.pad_test.live_lights = false;
        self.pad_test.live_triggers = false;
        let settings = self.pad_test;
        if let Some(pads) = &mut self.gamepads {
            pads.preview_outputs(0, engine_input::PresetFrame::default());
            pads.stop_preset(0);
            pads.play_preset(settings.pad, preset, settings.delay, settings.repeats);
        }
    }

    /// Останавливает тест пресета; сессия теста закрывается и возвращает пады к умолчанию.
    pub fn stop_pad_preset_test(&mut self) {
        self.pad_wizard = None;
        self.pad_test.live_lights = false;
        self.pad_test.live_triggers = false;
        let Some(gamepads) = self.gamepads.as_mut() else {
            return;
        };
        if self.pad_test_session {
            gamepads.end_session();
            self.pad_test_session = false;
        }
    }

    /// Опрос вне Play продолжается, пока видна панель или идёт тест.
    /// Возвращает `true`, пока тест идёт.
    pub fn tick_pad_preset_test(&mut self) -> bool {
        if !self.pad_test_session {
            return false;
        }
        let Some(gamepads) = self.gamepads.as_mut() else {
            self.pad_test_session = false;
            return false;
        };
        gamepads.poll();
        if self.pad_test.visible || (1..=4).any(|pad| gamepads.preset_playing(pad)) {
            return true;
        }
        gamepads.end_session();
        self.pad_test_session = false;
        false
    }

    /// Курсор над Game: ввод Play-режима относится к игре. Полёт камеры Scene держит ввод у себя,
    /// даже если курсор ушёл на Game.
    pub fn pointer_over_game(&self) -> bool {
        self.game_view.hovered && !self.scene_camera_flying
    }

    pub fn action(&mut self, action: Action) {
        self.actions.push(action);
    }

    /// Returns false and queues Play while project scripts must be compiled first.
    pub fn request_play(&mut self) -> bool {
        if self.scripts_path.is_none()
            && self
                .project
                .as_ref()
                .is_some_and(|project| project.settings.heavy_scripts.is_some())
        {
            self.pending_play = true;
            false
        } else {
            true
        }
    }

    pub fn finish_pending_play(&mut self, build_succeeded: bool) -> bool {
        std::mem::take(&mut self.pending_play) && build_succeeded
    }

    /// Мир текущего кадра: копия Play-режима либо мир, собранный из документа.
    pub fn world_mut(&mut self) -> Option<&mut World> {
        if let Some(play) = &mut self.play {
            return Some(play.world_mut());
        }
        let scene = self.scene.as_ref()?;
        let revision = scene.revision();
        let stale = self
            .edit_world
            .as_ref()
            .is_none_or(|(built, _)| *built != revision);
        if stale {
            match world_for_view(scene.view()) {
                Ok(mut world) => {
                    if let Some(project) = &self.project
                        && let Some(error) = project
                            .apply_camera_settings_preview(&mut world)
                            .into_iter()
                            .next()
                        && self.camera_settings_error_revision != Some(revision)
                    {
                        self.log.error(error);
                        self.camera_settings_error_revision = Some(revision);
                    }
                    if let Some((_, previous)) = &self.edit_world {
                        world.retain_probe_scene(previous);
                    }
                    self.edit_world = Some((revision, world));
                }
                Err(error) => {
                    self.log.error(error.to_string());
                    return None;
                }
            }
        }
        self.edit_world.as_mut().map(|(_, world)| world)
    }

    /// Мир, которому принадлежат видео проекторов: Play и номер его запуска или сцены.
    pub fn video_scene(&self) -> Option<(bool, u64)> {
        let shown = self.project.is_some() && (self.is_playing() || self.scene.is_some());
        shown.then(|| (self.is_playing(), self.video_generation))
    }

    /// Заимствует всё, что нужно для подготовки кадра сцены.
    pub fn frame_parts(&mut self) -> Option<FrameParts<'_>> {
        self.world_mut()?;
        let (world, animation, playing) = match &mut self.play {
            Some(play) => {
                let (world, animation, document) = play.render_parts();
                (world, Some(animation), document)
            }
            None => (&mut self.edit_world.as_mut()?.1, None, None),
        };
        let scene = playing.or(self.scene.as_mut())?;
        let selected = scene.selected_object().map(|object| object.id.clone());
        Some(FrameParts {
            compression: &mut self.compression,
            world,
            scene,
            project: self.project.as_ref()?,
            materials: &self.materials,
            models: &mut self.models,
            probes: &mut self.probes,
            loader: &mut self.model_loader,
            log: &mut self.log,
            animation,
            animation_preview: &mut self.animation_preview,
            animation_status: &mut self.animation_status,
            selected,
        })
    }

    /// Сохраняет правку `.postprocess` и обновляет все камеры, которые используют этот файл.
    pub fn save_post_process(
        &mut self,
        path: &engine_files::VirtualPath,
        settings: engine_scene::PostProcessSettings,
    ) -> bool {
        if self.is_playing() {
            return false;
        }
        let Some(project) = self.project.as_ref() else {
            self.log.error("проект не открыт");
            return false;
        };
        if let Err(error) = project.save_post_process(path, &settings) {
            self.log.error(error);
            return false;
        }
        let handles = self
            .world_mut()
            .map(|world| {
                world
                    .objects()
                    .iter()
                    .filter(|object| {
                        object
                            .camera
                            .as_ref()
                            .and_then(|camera| camera.post_process.as_ref())
                            == Some(path)
                    })
                    .map(|object| object.handle)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(world) = self.world_mut() {
            for handle in handles {
                let _ = world.set_post_process(handle, settings.clone());
            }
        }
        self.log.info(format!("Сохранена постобработка {path}"));
        true
    }

    pub fn camera_settings_for(&mut self, id: &str) -> Option<CameraSettings> {
        let world = self.world_mut()?;
        let handle = world.handle(id)?;
        world.camera_settings(handle).copied()
    }

    /// Persists an AA change to the camera's assigned settings asset and refreshes all
    /// cameras that share that asset in the current editor world.
    pub fn set_camera_anti_aliasing(&mut self, id: &str, anti_aliasing: AntiAliasing) {
        if self.is_playing() {
            return;
        }
        let path = self
            .scene
            .as_ref()
            .and_then(|scene| scene.object(id))
            .and_then(|object| object.camera.as_ref())
            .and_then(|camera| camera.settings.clone());
        let Some(path) = path else {
            self.log.error("Назначьте камере ресурс .camerasettings");
            return;
        };
        // The world projection can include a per-camera far plane. Never write it to a shared asset.
        let Some(project) = &self.project else { return };
        let mut settings = match project.read_text(path.as_str()).and_then(|source| {
            CameraSettings::parse(path.as_str(), &source).map_err(|error| error.to_string())
        }) {
            Ok(settings) => settings,
            Err(error) => {
                self.log.error(error);
                return;
            }
        };
        settings.render.anti_aliasing = anti_aliasing;
        self.save_camera_settings(&path, settings);
    }

    /// Сохраняет `.camerasettings` и обновляет все камеры мира редактора, которые его используют.
    pub fn save_camera_settings(&mut self, path: &VirtualPath, settings: CameraSettings) -> bool {
        if self.is_playing() {
            return false;
        }
        let Some(project) = self.project.as_ref() else {
            self.log.error("проект не открыт");
            return false;
        };
        if let Err(error) = project.save_camera_settings(path, &settings) {
            self.log.error(error);
            return false;
        }
        let handles = self
            .world_mut()
            .map(|world| {
                world
                    .objects()
                    .iter()
                    .filter(|object| {
                        object
                            .camera
                            .as_ref()
                            .and_then(|camera| camera.settings.as_ref())
                            == Some(path)
                    })
                    .map(|object| object.handle)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(world) = self.world_mut() {
            for handle in handles {
                let _ = world.set_camera_asset_settings(handle, settings);
            }
        }
        self.log.info(format!("Сохранены настройки камеры {path}"));
        true
    }

    /// Сбрасывает данные, связанные с прежней сценой.
    pub fn scene_replaced(&mut self) {
        self.probes = ProbeBakes::default();
        self.edit_world = None;
        self.video_generation += 1;
        self.camera_settings_error_revision = None;
        self.gizmo_drag = None;
        self.spline_edit = None;
        self.hierarchy_selection = Default::default();
        self.hierarchy_rename = None;
        self.game_camera = None;
        self.pending_pick = None;
        self.shown_scene = None;
        crate::ui::scene_view::terrain_tools::hide(self);
        self.selected_terrain_chunk = None;
        self.pending_frame = None;
        self.inspected_asset = None;
        self.external_scene_prompt = None;
        self.scene_file_check_pending = false;
    }

    /// Сверяет открытую сцену с её файлом после события watcher. Сцену без несохранённых правок
    /// перечитывает сразу, при правках спрашивает пользователя. Своё сохранение и повтор того же
    /// содержимого не считаются внешним изменением; отсутствующий файл не трогает сцену.
    pub fn check_scene_file(&mut self) {
        if self.is_playing() {
            self.scene_file_check_pending = true;
            return;
        }
        self.scene_file_check_pending = false;
        let (Some(project), Some(scene)) = (self.project.as_ref(), self.scene.as_mut()) else {
            return;
        };
        let assets_root = project.assets_dir.root().to_owned();
        let Some(path) = scene.path().cloned() else {
            return;
        };
        let Ok(text) = project
            .assets_dir
            .resolve(path.as_str())
            .and_then(std::fs::read_to_string)
        else {
            return;
        };
        if !scene.differs_from_disk(&text) {
            return;
        }
        if scene.is_dirty() {
            self.external_scene_prompt = Some(text);
            return;
        }
        match scene.reload_from_disk(&text, &assets_root) {
            Ok(warnings) => {
                self.probes = ProbeBakes::default();
                self.edit_world = None;
                self.log.info(format!(
                    "/{}: перечитана после изменения на диске",
                    path.as_str()
                ));
                for warning in warnings {
                    self.log.push(crate::console::LogLevel::Warn, warning);
                }
            }
            Err(error) => {
                // Повреждённый файл не заменяет сцену; повтор того же текста не сообщается снова.
                scene.acknowledge_disk_text(&text);
                self.log.error(format!(
                    "/{}: изменение на диске не применено: {error}",
                    path.as_str()
                ));
            }
        }
        self.advance_mcp_generation();
    }

    /// Решение по [`Self::external_scene_prompt`]: перечитать файл, отбросив правки, или оставить
    /// правки, и тогда следующее сохранение перезапишет файл.
    pub fn resolve_external_scene(&mut self, reload: bool) {
        let Some(text) = self.external_scene_prompt.take() else {
            return;
        };
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let Some(assets_root) = self
            .project
            .as_ref()
            .map(|project| project.assets_dir.root().to_owned())
        else {
            return;
        };
        if !reload {
            scene.acknowledge_disk_text(&text);
            return;
        }
        match scene.reload_from_disk(&text, &assets_root) {
            Ok(warnings) => {
                self.probes = ProbeBakes::default();
                self.edit_world = None;
                for warning in warnings {
                    self.log.push(crate::console::LogLevel::Warn, warning);
                }
            }
            Err(error) => {
                scene.acknowledge_disk_text(&text);
                self.log
                    .error(format!("Сцена не перечитана, правки сохранены: {error}"));
            }
        }
        self.advance_mcp_generation();
    }

    /// Список тяжёлых префабов относится к проекту, который открыт сейчас: при открытии другого
    /// проекта несохранённые правки прошлого списка не переносятся.
    pub fn project_replaced(&mut self) {
        self.viewer = None;
        self.current_folder.clear();
        self.folder_history = Default::default();
        self.project_filter.clear();
        self.project_prefabs = None;
        self.tags_layers = None;
        self.project_splash = None;
        self.ui_document = None;
        self.ui_pending_path = None;
        self.stop_pad_preset_test();
        self.steam_draft = None;
        self.pad_preset = None;
        self.tree_document = None;
        self.tree_pending_path = None;
        self.tree_preview.clear();
        self.materials = MaterialLibrary::default();
        self.inspected_asset = None;
        self.material_preview_asset = None;
        self.preview_requested = false;
    }

    /// Настройки и запущенный экспорт блокируют остальные команды редактора.
    pub fn player_build_modal_open(&self) -> bool {
        self.build.is_some() || self.build_settings.is_some()
    }

    pub fn preview_modal_open(&self) -> bool {
        self.project_previews.modal_open()
            && self.recovery_prompt.is_none()
            && !self.build_or_terrain_modal_open()
    }

    pub fn build_or_terrain_modal_open(&self) -> bool {
        self.player_build_modal_open()
            || self.terrain_generate.modal_open()
            || self.terrain_saving.is_some()
    }

    pub fn editor_modal_open(&self) -> bool {
        self.build_or_terrain_modal_open() || self.preview_modal_open()
    }

    /// Есть ли несохранённые правки сцены, UI-документа, дерева или списка тяжёлых префабов.
    pub fn has_unsaved_changes(&self) -> bool {
        self.ui_document
            .as_ref()
            .is_some_and(crate::ui_editor::CanvasEditor::is_dirty)
            || self
                .tree_document
                .as_ref()
                .is_some_and(crate::tree_edit::TreeDocument::is_dirty)
            || self.scene.as_ref().is_some_and(EditorScene::is_dirty)
            || self
                .viewer
                .as_ref()
                .and_then(|v| v.scene.as_ref())
                .is_some_and(EditorScene::is_dirty)
            || self
                .project_prefabs
                .as_ref()
                .is_some_and(ProjectPrefabs::is_dirty)
    }

    /// Сохраняет список тяжёлых префабов, если в нём есть правки; без правок файл не трогается.
    pub fn save_project_prefabs(&mut self) -> Result<(), String> {
        if let (Some(editor), Some(project)) = (&mut self.ui_document, &self.project)
            && editor.is_dirty()
        {
            editor.save(project)?;
        }
        if self
            .tree_document
            .as_ref()
            .is_some_and(crate::tree_edit::TreeDocument::is_dirty)
        {
            crate::tree_edit::save(self)?;
        }
        match self.project_prefabs.as_mut() {
            Some(prefabs) if prefabs.is_dirty() => prefabs.save(),
            _ => Ok(()),
        }
    }

    /// Выполняет правку сцены и пишет ошибку в консоль; в Play-режиме документ не меняется.
    pub fn edit_scene<T>(
        &mut self,
        change: impl FnOnce(&mut EditorScene) -> Result<T, String>,
    ) -> Option<T> {
        if self.is_playing() || self.editor_modal_open() || self.asset_preview() {
            return None;
        }
        let scene = self.scene.as_mut()?;
        if let Some(project) = &self.project {
            scene.terrains_mut().bind_root(project.assets_dir.root());
        }
        match change(scene) {
            Ok(value) => Some(value),
            Err(error) => {
                self.log.error(error);
                None
            }
        }
    }

    /// Выводит предупреждение о точности позиций открытой сцены, не больше одного раза.
    pub fn warn_scene_precision(&mut self) {
        if let Some(warning) = self
            .scene
            .as_mut()
            .and_then(EditorScene::take_precision_warning)
        {
            self.log.warn(warning.to_string());
        }
    }

    pub fn create_object(&mut self, kind: &NewObject, parent: Option<&str>) {
        if let NewObject::Character(role) = kind {
            if self.is_playing() || self.editor_modal_open() || self.asset_preview() {
                return;
            }
            let (Some(project), Some(scene)) = (&mut self.project, &mut self.scene) else {
                self.log
                    .error("Откройте проект и сцену для добавления персонажа");
                return;
            };
            match scene.create_character(project, *role) {
                Ok(id) => {
                    self.name_new_object(id);
                    self.action(Action::RefreshTree);
                }
                Err(error) => self.log.error(error),
            }
            return;
        }
        if let NewObject::Primitive(primitive) = kind {
            if self.is_playing() || self.scene.is_none() {
                return;
            }
            let Some(project) = self.project.as_ref() else {
                self.log.error("Откройте проект, чтобы создать примитив");
                return;
            };
            match crate::primitive_assets::ensure_asset(&project.assets_dir, *primitive) {
                Ok(path) => {
                    self.create_object(&NewObject::Mesh(path, [0.0; 3].into()), parent);
                    self.action(Action::RefreshTree);
                }
                Err(error) => self.log.error(error),
            }
            return;
        }
        if matches!(kind, NewObject::Terrain) {
            if self.project.is_some() && self.scene.is_some() && !self.is_playing() {
                self.project_dialog = Some(crate::ui::project_panel::ProjectDialog::NewTerrain {
                    folder: String::new(),
                    name: "Terrain".to_owned(),
                    with_object: true,
                });
            } else {
                self.log
                    .error("Тирейн можно создать только в проекте с открытой сценой");
            }
            return;
        }
        let root = self.viewer_root(parent);
        if let Some(id) =
            self.edit_scene(|scene| scene.create_object(kind, parent.or(root.as_deref())))
        {
            self.name_new_object(id);
        }
    }

    /// Создаёт объект из перетащенного ресурса: модель, префаб или тирейн;
    /// `position` — локальная позиция.
    pub fn create_from_asset(
        &mut self,
        path: &str,
        parent: Option<&str>,
        position: impl Into<ScenePosition>,
    ) {
        let position = position.into();
        let asset_kind = AssetKind::of(path);
        if asset_kind == AssetKind::Terrain {
            let Ok(virtual_path) = VirtualPath::parse(path) else {
                self.log.error(format!("{path}: некорректный путь ресурса"));
                return;
            };
            let Some(assets_root) = self
                .project
                .as_ref()
                .map(|p| p.assets_dir.root().to_owned())
            else {
                self.log.error("Откройте проект для добавления тирейна");
                return;
            };
            let object_name = TerrainDesc::manifest_stem(&virtual_path)
                .ok()
                .and_then(|stem| stem.rsplit('/').next())
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path))
                .to_owned();
            self.pending_frame = self.edit_scene(|scene| {
                let slot = scene.load_terrain_path(&assets_root, virtual_path.as_str())?;
                let terrain = scene.terrains().by_slot(slot).unwrap().data().clone();
                scene.create_terrain_from_asset(virtual_path, terrain, position, &object_name)
            });
            return;
        }
        if !matches!(asset_kind, AssetKind::Model | AssetKind::Prefab) {
            self.log.error(format!(
                "{path}: на сцену можно перетащить только .fbx, .gltf, .glb, .rvetree, .rveprefab или .rveterrain"
            ));
            return;
        }
        match VirtualPath::parse(path) {
            Ok(path) => {
                let kind = if asset_kind == AssetKind::Prefab {
                    NewObject::Prefab(path, position)
                } else {
                    NewObject::Mesh(path, position)
                };
                let root = self.viewer_root(parent);
                self.pending_frame =
                    self.edit_scene(|scene| scene.create_object(&kind, parent.or(root.as_deref())));
            }
            Err(_) => self.log.error(format!("{path}: некорректный путь ресурса")),
        }
    }

    /// Схема `properties` lite-скрипта; изменённый исходник читается при следующем обращении.
    pub fn lite_schema(&mut self, path: &str) -> Result<Option<ParamSchema>, String> {
        let dirty = self.dirty_lite_schemas.remove(path);
        if !dirty && let Some(schema) = self.lite_schemas.get(path) {
            return schema.clone();
        }
        let Some(project) = &self.project else {
            return Ok(None);
        };
        let previous = self
            .lite_schemas
            .get(path)
            .and_then(|schema| schema.as_ref().ok())
            .cloned();
        let result = project
            .read_text(path)
            .and_then(|source| read_lite_schema(path, &source, SCHEMA_TIMEOUT));
        if let Err(error) = &result {
            self.log.error(error.clone());
            if let Some(previous) = previous {
                return Ok(previous);
            }
        }
        self.lite_schemas.insert(path.to_owned(), result.clone());
        result
    }

    /// Помечает закэшированные Lua-схемы, затронутые изменёнными файлами.
    pub fn refresh_lite_schemas(&mut self, changes: &AssetChanges) {
        if changes.rescan {
            self.dirty_lite_schemas
                .extend(self.lite_schemas.keys().cloned());
            return;
        }
        let changed = changes
            .lua_paths()
            .chain(changes.directory_paths.iter())
            .cloned()
            .collect::<Vec<_>>();
        self.dirty_lite_schemas.extend(
            self.lite_schemas
                .keys()
                .filter(|key| {
                    let Ok(key) = VirtualPath::parse(key) else {
                        return false;
                    };
                    changed.iter().any(|path| {
                        key == *path
                            || key
                                .as_str()
                                .strip_prefix(path.as_str())
                                .is_some_and(|suffix| suffix.starts_with('/'))
                    })
                })
                .cloned(),
        );
    }

    /// Сбрасывает кэш Lua-схем при смене проекта.
    pub fn clear_lite_schemas(&mut self) {
        self.lite_schemas.clear();
        self.dirty_lite_schemas.clear();
    }

    /// Сбрасывает edit-world после изменения `.camerasettings`, вне Play.
    pub fn camera_settings_changed(&mut self) {
        if !self.is_playing() {
            self.edit_world = None;
        }
    }

    /// Схема Rust-скрипта из загруженной библиотеки.
    pub fn heavy_schema(&self, name: &str) -> Option<ParamSchema> {
        self.library.as_ref()?.schema(name).cloned()
    }

    /// Материал или шейдер, открытый в Inspector; остальные ресурсы в Material Preview не идут.
    pub fn inspected_material(&self) -> Option<&str> {
        if let Some(viewer) = &self.viewer
            && viewer.kind == AssetKind::Material
        {
            return Some(&viewer.path);
        }
        self.inspected_asset
            .as_deref()
            .filter(|path| matches!(AssetKind::of(path), AssetKind::Material | AssetKind::Shader))
    }

    /// Пути ресурсов заданного вида для выпадающих списков Inspector.
    pub fn assets_of_kind(&self, kind: AssetKind) -> Vec<String> {
        fn collect(entries: &[AssetEntry], kind: AssetKind, paths: &mut Vec<String>) {
            for entry in entries {
                if entry.is_dir {
                    collect(&entry.children, kind, paths);
                } else if AssetKind::of(&entry.path) == kind {
                    paths.push(entry.path.clone());
                }
            }
        }
        let mut paths = Vec::new();
        collect(&self.asset_tree, kind, &mut paths);
        paths
    }
}

/// Мир для показа раскрытого документа. Префабу без камеры добавляется скрытая камера
/// под корнем: `World` требует камеру, а вид Scene всё равно использует камеру редактора.
fn world_for_view(view: &engine_scene::SceneDocument) -> Result<World, engine_scene::SceneError> {
    if !view.is_prefab() || view.objects.iter().any(|object| object.camera.is_some()) {
        return World::from_document(view);
    }
    let mut view = view.clone();
    let root = view
        .objects
        .iter()
        .find(|object| object.parent.is_none())
        .map(|object| object.id.clone());
    view.objects.push(engine_scene::SceneObject {
        id: EDITOR_CAMERA_ID.to_owned(),
        name: None,
        parent: root,
        transform: engine_scene::SceneTransform::default(),
        camera: Some(engine_scene::CameraComponent::default()),
        ..engine_scene::SceneObject::default()
    });
    World::from_document(&view)
}

/// Id скрытой камеры префаба в мире вида; документ его не содержит.
pub(crate) const EDITOR_CAMERA_ID: &str = "__editor_camera";

/// Читает схему в отдельном Lua; chunk дольше `timeout` прерывается.
fn read_lite_schema(
    path: &str,
    source: &str,
    timeout: Duration,
) -> Result<Option<ParamSchema>, String> {
    let interrupt = ScriptInterruptHandle::new();
    let (done, finished) = mpsc::channel::<()>();
    let watchdog = {
        let interrupt = interrupt.clone();
        std::thread::spawn(move || {
            if finished.recv_timeout(timeout) == Err(RecvTimeoutError::Timeout) {
                interrupt.interrupt();
            }
        })
    };
    let result =
        engine_script::lite_properties(path, source, &interrupt).map_err(|error| error.to_string());
    drop(done);
    let _ = watchdog.join();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::OpenProject;
    use crate::scene_edit::{EditorScene, no_prefabs};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempProject(PathBuf);

    impl TempProject {
        fn new(problem_settings: Option<&str>) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rve-editor-state-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(path.join("Assets/cameras")).unwrap();
            fs::write(
                path.join("project.rveproject"),
                "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n",
            )
            .unwrap();
            fs::write(
                path.join("Assets/cameras/valid.camerasettings"),
                "[projection]\nfov_deg = 42.0\nnear = 0.25\nfar = 250.0\n",
            )
            .unwrap();
            if let Some(settings) = problem_settings {
                fs::write(path.join("Assets/cameras/problem.camerasettings"), settings).unwrap();
            }
            Self(path)
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn state_with_camera_assets(project_dir: &std::path::Path) -> EditorState {
        const SCENE: &str = r#"
[[assets]]
path = "/cameras/valid.camerasettings"
[[assets]]
path = "/cameras/problem.camerasettings"

[[objects]]
id = "camera-a"
[objects.camera]
settings = "/cameras/valid.camerasettings"
active = true

[[objects]]
id = "camera-b"
[objects.camera]
settings = "/cameras/problem.camerasettings"
"#;
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(project_dir).unwrap());
        state.scene = Some(
            EditorScene::parse(
                VirtualPath::parse("main.rvescene").unwrap(),
                SCENE,
                no_prefabs(),
            )
            .unwrap(),
        );
        state
    }

    #[test]
    fn probe_inputs_track_static_decals_and_receiver_layers_in_play() {
        let doc = engine_scene::SceneDocument::parse("scene",
            "[[assets]]\npath='/box.fbx'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='box'\nstatic=true\n[objects.mesh_renderer]\nmodel='/box.fbx'").unwrap();
        let mut world = World::from_document(&doc).unwrap();
        let frame = world.build_frame().0;
        let mut probes = ProbeBakes::default();
        let mut decal = engine_render::Decal {
            model: glam::Mat4::IDENTITY.to_cols_array_2d(),
            position: Default::default(),
            size: [1.; 3],
            base_color: [1.; 3],
            texture: None,
            texture_scale: 1.,
            layer_mask: u32::MAX,
            is_static: false,
        };
        assert!(!probes.sync_decals(&[decal], &frame, &world));
        decal.is_static = true;
        assert!(probes.sync_decals(&[decal], &frame, &world));
        assert!(!probes.sync_decals(&[decal], &frame, &world));
        // Другой сектор камеры меняет только перенос матрицы, а сдвиг декали — её позицию.
        decal.model[3][0] = -1024.0;
        assert!(!probes.sync_decals(&[decal], &frame, &world));
        decal.position = decal.position.translated([0.01, 0.0, 0.0]);
        assert!(probes.sync_decals(&[decal], &frame, &world));
        world.set_layer(frame.meshes[0].object, 31).unwrap();
        let frame = world.build_frame().0;
        assert!(probes.sync_decals(&[decal], &frame, &world));
        assert!(probes.sync_decals(&[], &frame, &world));
    }

    #[test]
    fn probe_bake_requests_do_not_cross_play_or_scene_changes() {
        let mut state = state_with_scene();
        state.probes.sync_scene(false, Some(10));
        state.probes.requested = [true, false];
        state.probes.sync_scene(false, Some(10));
        assert!(state.probes.requested[0]);
        state.probes.sync_scene(true, Some(12));
        assert!(!state.probes.requested[0]);
        state.probes.requested = [true, true];
        state.probes.status[1].generation = 7;
        state.probes.sync_scene(true, Some(13));
        assert_eq!(state.probes.requested, [false, false]);
        assert_eq!(state.probes.status[1].generation, 0);
        state.scene_replaced();
        assert!(state.probes.scene.is_none());
    }

    #[test]
    fn projector_videos_do_not_cross_play_or_scene_changes() {
        let mut state = state_with_scene();
        assert!(state.video_scene().is_none(), "проект не открыт");
        let root = std::env::temp_dir().join(format!("rve-video-scene-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let project = crate::new_project::create_project("Video", &root).unwrap();
        state.project = Some(OpenProject::open(&project).unwrap());
        let mut seen = vec![state.video_scene().unwrap()];
        let document = engine_scene::SceneDocument::parse(
            "play.rvescene",
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        // Второй запуск Play начинается без кадра редактора между ними.
        for _ in 0..2 {
            let play = PlaySession::start(&document, None, |_| Ok(String::new())).unwrap();
            state.enter_play(play);
            seen.push(state.video_scene().unwrap());
            state.play = None;
        }
        seen.push(state.video_scene().unwrap());
        // Правка сцены видео не закрывает.
        let scene = state.scene.as_mut().unwrap();
        scene
            .create_object(&crate::scene_edit::NewObject::Empty, None)
            .unwrap();
        assert_eq!(seen.last(), state.video_scene().as_ref());
        state.scene_replaced();
        seen.push(state.video_scene().unwrap());
        for (index, scene) in seen.iter().enumerate() {
            assert!(!seen[..index].contains(scene), "{seen:?}");
        }
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn state_with_scene() -> EditorState {
        let mut state = EditorState::new(None);
        state.scene = Some(EditorScene::new_untitled().unwrap());
        state
    }

    fn camera_fov(state: &mut EditorState) -> f32 {
        let world = state.world_mut().unwrap();
        let handle = world.handle("camera-a").unwrap();
        world.camera_settings(handle).unwrap().projection.fov_deg
    }

    #[test]
    fn world_is_rebuilt_only_after_the_document_changes() {
        let mut state = state_with_scene();
        assert_eq!(state.world_mut().unwrap().objects().len(), 2);
        state.create_object(&NewObject::Empty, None);
        assert_eq!(state.world_mut().unwrap().objects().len(), 3);
    }

    #[test]
    fn invalid_camera_asset_keeps_default_edit_world_and_logs_once_per_revision() {
        for problem_settings in [None, Some("[projection]\nfov_deg = 190.0\n")] {
            let temp = TempProject::new(problem_settings);
            let mut state = state_with_camera_assets(&temp.0);

            for frame in 0..4 {
                let world = state
                    .world_mut()
                    .expect("camera asset errors keep the edit world");
                assert_eq!(world.objects().len(), 2);
                for object in world
                    .objects()
                    .iter()
                    .filter(|object| object.camera.is_some())
                {
                    if object.id == "camera-a" {
                        assert_eq!(
                            world
                                .camera_settings(object.handle)
                                .unwrap()
                                .projection
                                .fov_deg,
                            42.0
                        );
                    } else {
                        assert_eq!(
                            world.camera_settings(object.handle),
                            Some(&CameraSettings::default())
                        );
                    }
                }
                assert!(world.camera_of(world.active_camera()).is_some());
                if frame < 3 {
                    state.log.info(format!("frame {frame}"));
                }
            }

            let errors = state
                .log
                .entries()
                .filter(|entry| entry.level == crate::console::LogLevel::Error)
                .count();
            assert_eq!(errors, 1);

            state.create_object(&NewObject::Empty, None);
            assert!(state.world_mut().is_some());
            state.log.info("rebuilt scene");
            assert!(state.world_mut().is_some());
            let errors = state
                .log
                .entries()
                .filter(|entry| entry.level == crate::console::LogLevel::Error)
                .count();
            assert_eq!(errors, 2);
        }
    }

    #[test]
    fn failed_edit_is_logged_and_leaves_the_scene_unchanged() {
        let mut state = state_with_scene();
        state.create_object(&NewObject::DirectionalLight, None);
        assert_eq!(state.log.entries().count(), 1);
        assert_eq!(state.scene.as_ref().unwrap().document().objects.len(), 2);
    }

    #[test]
    fn camera_anti_aliasing_edits_update_the_asset_and_editor_world() {
        let temp = TempProject::new(None);
        let mut state = state_with_camera_assets(&temp.0);
        state.edit_scene(|scene| {
            scene.set_camera_settings(
                "camera-b",
                Some(VirtualPath::parse("/cameras/valid.camerasettings").unwrap()),
            )
        });
        state.edit_scene(|scene| {
            scene.edit_object("camera-a", None, |object| {
                object.camera.as_mut().unwrap().far = Some(75.0);
                Ok(())
            })
        });
        state.set_camera_anti_aliasing("camera-a", AntiAliasing::Taa);

        let settings = CameraSettings::parse(
            "saved camera settings",
            &fs::read_to_string(temp.0.join("Assets/cameras/valid.camerasettings")).unwrap(),
        )
        .unwrap();
        assert_eq!(settings.render.anti_aliasing, AntiAliasing::Taa);
        assert_eq!(settings.projection.far, 250.0);
        assert_eq!(
            state
                .camera_settings_for("camera-a")
                .unwrap()
                .projection
                .far,
            75.0
        );
        assert_eq!(
            state
                .camera_settings_for("camera-b")
                .unwrap()
                .projection
                .far,
            250.0
        );
        assert_eq!(
            state
                .camera_settings_for("camera-a")
                .unwrap()
                .render
                .anti_aliasing,
            AntiAliasing::Taa
        );
        assert_eq!(
            state
                .camera_settings_for("camera-b")
                .unwrap()
                .render
                .anti_aliasing,
            AntiAliasing::Taa
        );
    }

    #[test]
    fn camera_preview_keeps_last_valid_settings_but_play_stays_strict() {
        let temp = TempProject::new(None);
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        state.scene = Some(
            EditorScene::parse(
                VirtualPath::parse("main.rvescene").unwrap(),
                "[[assets]]\npath = \"/cameras/valid.camerasettings\"\n[[objects]]\nid = \"camera-a\"\n[objects.camera]\nsettings = \"/cameras/valid.camerasettings\"\n",
                no_prefabs(),
            )
            .unwrap(),
        );
        let valid_path = temp.0.join("Assets/cameras/valid.camerasettings");
        assert_eq!(camera_fov(&mut state), 42.0);

        fs::write(
            &valid_path,
            "[projection]\nfov_deg = 60.0\nnear = 0.3\nfar = 300.0\n",
        )
        .unwrap();
        state.camera_settings_changed();
        assert_eq!(camera_fov(&mut state), 60.0);

        fs::write(&valid_path, "[projection]\nfov_deg = 190.0\n").unwrap();
        state.camera_settings_changed();
        assert_eq!(camera_fov(&mut state), 60.0);
        state.create_object(&NewObject::Empty, None);
        assert_eq!(camera_fov(&mut state), 60.0);
        let revision = state.scene.as_ref().unwrap().revision();
        assert_eq!(state.camera_settings_error_revision, Some(revision));
        assert_eq!(
            state
                .log
                .entries()
                .filter(|entry| entry.level == crate::console::LogLevel::Error)
                .count(),
            1
        );

        let project = state.project.as_ref().unwrap();
        let mut play_world = World::from_document(state.scene.as_ref().unwrap().view()).unwrap();
        assert!(project.apply_camera_settings(&mut play_world).is_err());
    }

    #[test]
    fn dropping_a_non_model_asset_is_rejected() {
        let mut state = state_with_scene();
        state.create_from_asset("textures/a.png", None, [0.0; 3]);
        assert_eq!(state.log.entries().count(), 1);
        assert_eq!(state.pending_frame, None);
        state.create_from_asset("models/a.fbx", None, [1.0, 0.0, 3.0]);
        let scene = state.scene.as_ref().unwrap();
        assert_eq!(scene.document().objects.len(), 3);
        let id = state.pending_frame.as_deref().unwrap();
        assert_eq!(
            scene.object(id).unwrap().transform.position,
            [1.0, 0.0, 3.0]
        );
    }

    #[test]
    fn dropping_a_terrain_asset_creates_a_static_root_object_with_one_undo() {
        let temp = TempProject::new(None);
        let mut state = state_with_scene();
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        state
            .project
            .as_ref()
            .unwrap()
            .create_terrain_asset("", "Island")
            .unwrap();

        state.create_from_asset("Island.rveterrain", Some("ignored-parent"), [2.0, 0.0, 3.0]);

        let scene = state.scene.as_mut().unwrap();
        let id = state.pending_frame.as_deref().unwrap();
        let object = scene.object(id).unwrap();
        assert!(object.is_static);
        assert_eq!(object.parent, None);
        assert_eq!(object.name.as_deref(), Some("Island"));
        assert_eq!(object.transform.position, [2.0, 0.0, 3.0]);
        assert_eq!(
            object.terrain.as_ref().unwrap().terrain.as_str(),
            "Island.rveterrain"
        );
        assert!(scene.undo());
        assert!(scene.object(id).is_none());
        assert!(scene.redo());
        assert!(scene.object(id).is_some());
    }

    #[test]
    fn game_object_terrain_opens_a_named_creation_dialog() {
        let temp = TempProject::new(None);
        let mut state = state_with_scene();
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        let object_count = state.scene.as_ref().unwrap().document().objects.len();

        state.create_object(&NewObject::Terrain, Some("ignored-parent"));

        assert!(matches!(
            state.project_dialog,
            Some(crate::ui::project_panel::ProjectDialog::NewTerrain {
                folder,
                name,
                with_object: true,
            }) if folder.is_empty() && name == "Terrain"
        ));
        assert_eq!(
            state.scene.as_ref().unwrap().document().objects.len(),
            object_count
        );
    }

    #[test]
    fn assets_are_filtered_by_kind_through_nested_folders() {
        let mut state = EditorState::new(None);
        let file = |path: &str| AssetEntry {
            name: path.rsplit('/').next().unwrap().to_owned(),
            path: path.to_owned(),
            is_dir: false,
            children: Vec::new(),
        };
        state.asset_tree = vec![
            AssetEntry {
                name: "m".to_owned(),
                path: "m".to_owned(),
                is_dir: true,
                children: vec![file("m/a.fbx"), file("m/a.png")],
            },
            file("b.fbx"),
        ];
        assert_eq!(state.assets_of_kind(AssetKind::Model), ["m/a.fbx", "b.fbx"]);
        assert_eq!(state.assets_of_kind(AssetKind::Script), [] as [&str; 0]);
    }

    #[test]
    fn lite_schemas_are_read_from_the_project_once_and_errors_logged_once() {
        let mut state = EditorState::new(None);
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        state.project = Some(OpenProject::open(std::path::Path::new(dir)).unwrap());
        let schema = state.lite_schema("scripts/rotate.lua").unwrap().unwrap();
        assert!(schema.get("speed").is_some());
        assert!(state.lite_schemas.contains_key("scripts/rotate.lua"));

        assert!(state.lite_schema("scripts/missing.lua").is_err());
        assert!(state.lite_schema("scripts/missing.lua").is_err());
        assert_eq!(state.log.entries().count(), 1);
    }

    #[test]
    fn changed_lua_schema_keeps_last_valid_on_error_and_reloads_after_fix() {
        let temp = TempProject::new(None);
        fs::create_dir_all(temp.0.join("Assets/scripts")).unwrap();
        let first = temp.0.join("Assets/scripts/first.lua");
        let second = temp.0.join("Assets/scripts/second.lua");
        let source = |name: &str| {
            format!(
                "local Script = {{}}\nScript.properties = {{ {name} = {{ type = 'float', default = 1 }} }}\nreturn Script\n"
            )
        };
        fs::write(&first, source("speed")).unwrap();
        fs::write(&second, source("height")).unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        let first_schema = state.lite_schema("scripts/first.lua").unwrap().unwrap();
        assert!(first_schema.get("speed").is_some());
        assert!(
            state
                .lite_schema("scripts/second.lua")
                .unwrap()
                .unwrap()
                .get("height")
                .is_some()
        );

        fs::write(&first, "this is not valid Lua").unwrap();
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("scripts/first.lua").unwrap()]),
            ..AssetChanges::default()
        };
        state.refresh_lite_schemas(&changes);
        assert!(state.dirty_lite_schemas.contains("scripts/first.lua"));
        assert!(!state.dirty_lite_schemas.contains("scripts/second.lua"));
        assert!(
            state
                .lite_schema("scripts/first.lua")
                .unwrap()
                .unwrap()
                .get("speed")
                .is_some()
        );
        assert_eq!(state.log.entries().count(), 1);

        fs::write(&first, source("height")).unwrap();
        state.refresh_lite_schemas(&changes);
        let fixed = state.lite_schema("scripts/first.lua").unwrap().unwrap();
        assert!(fixed.get("height").is_some());
        assert!(fixed.get("speed").is_none());
        assert!(
            state
                .lite_schema("scripts/second.lua")
                .unwrap()
                .unwrap()
                .get("height")
                .is_some()
        );
    }

    #[test]
    fn hanging_schema_chunk_is_interrupted() {
        let timeout = Duration::from_millis(20);
        assert!(read_lite_schema("loop.lua", "while true do end", timeout).is_err());
    }

    #[test]
    fn play_waits_for_auto_scripts_build_and_is_cancelled_on_failure() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(std::path::Path::new(dir)).unwrap());

        assert!(!state.request_play());
        assert!(state.pending_play);
        assert!(!state.finish_pending_play(false));
        assert!(!state.pending_play);

        assert!(!state.request_play());
        assert!(state.finish_pending_play(true));

        state.scripts_path = Some(PathBuf::from("manual.dll"));
        assert!(state.request_play());
    }

    #[test]
    fn unsaved_project_prefab_list_counts_until_it_is_saved() {
        let temp = TempProject::new(None);
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        state.project_prefabs = Some(ProjectPrefabs::open(&temp.0));
        assert!(!state.has_unsaved_changes());

        state
            .project_prefabs
            .as_mut()
            .unwrap()
            .add("prefabs/crate.rveprefab")
            .unwrap();
        assert!(state.has_unsaved_changes());
        state.save_project_prefabs().unwrap();
        assert!(!state.has_unsaved_changes());
        assert_eq!(ProjectPrefabs::open(&temp.0).entries().len(), 1);
    }

    #[test]
    fn opening_another_project_drops_unsaved_prefab_list_edits() {
        let temp = TempProject::new(None);
        let mut state = EditorState::new(None);
        state.project_prefabs = Some(ProjectPrefabs::open(&temp.0));
        state
            .project_prefabs
            .as_mut()
            .unwrap()
            .add("prefabs/crate.rveprefab")
            .unwrap();
        assert!(state.has_unsaved_changes());

        state.project_replaced();
        assert!(state.project_prefabs.is_none());
        assert!(!state.has_unsaved_changes());
        assert!(ProjectPrefabs::open(&temp.0).entries().is_empty());
    }

    const DISK_SCENE: &str = "[[objects]]\nid = \"cam\"\n[objects.camera]\n";

    fn scene_ids(state: &EditorState) -> Vec<String> {
        state
            .scene
            .as_ref()
            .unwrap()
            .document()
            .objects
            .iter()
            .map(|object| object.id.clone())
            .collect()
    }

    #[test]
    fn external_scene_changes_reload_a_clean_scene_and_ask_before_dropping_edits() {
        let temp = TempProject::new(None);
        let file = temp.0.join("Assets/s.rvescene");
        fs::write(&file, DISK_SCENE).unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        let path = VirtualPath::parse("s.rvescene").unwrap();
        state.scene = Some(EditorScene::parse(path.clone(), DISK_SCENE, no_prefabs()).unwrap());

        // Событие без изменения содержимого и собственное сохранение не трогают сцену.
        state.check_scene_file();
        state
            .scene
            .as_mut()
            .unwrap()
            .save(&file, path.clone())
            .unwrap();
        state.check_scene_file();
        assert!(state.external_scene_prompt.is_none());
        assert!(!state.scene.as_ref().unwrap().can_undo());

        // Сцена без правок перечитывается молча, выделение сохраняется.
        state.scene.as_mut().unwrap().select(Some("cam"));
        let outside = format!("{DISK_SCENE}\n[[objects]]\nid = \"box\"\n");
        fs::write(&file, &outside).unwrap();
        state.check_scene_file();
        assert_eq!(scene_ids(&state), ["cam", "box"]);
        assert!(!state.scene.as_ref().unwrap().is_dirty());
        assert_eq!(state.scene.as_ref().unwrap().selection(), Some("cam"));
        assert!(state.external_scene_prompt.is_none());

        // С несохранёнными правками — вопрос; Keep оставляет правки и не спрашивает повторно.
        state
            .scene
            .as_mut()
            .unwrap()
            .create_object(&NewObject::Empty, None)
            .unwrap();
        let edited = scene_ids(&state);
        let second = format!("{outside}\n[[objects]]\nid = \"wall\"\n");
        fs::write(&file, &second).unwrap();
        state.check_scene_file();
        assert_eq!(
            state.external_scene_prompt.as_deref(),
            Some(second.as_str())
        );
        assert_eq!(scene_ids(&state), edited);
        state.resolve_external_scene(false);
        assert!(state.external_scene_prompt.is_none());
        assert!(state.scene.as_ref().unwrap().is_dirty());
        state.check_scene_file();
        assert!(state.external_scene_prompt.is_none());

        // Reload заменяет документ файлом и очищает историю.
        let third = format!("{outside}\n[[objects]]\nid = \"door\"\n");
        fs::write(&file, &third).unwrap();
        state.check_scene_file();
        state.resolve_external_scene(true);
        assert_eq!(scene_ids(&state), ["cam", "box", "door"]);
        assert!(!state.scene.as_ref().unwrap().is_dirty());
        assert!(!state.scene.as_mut().unwrap().undo());
        assert!(!state.scene.as_mut().unwrap().redo());
    }

    #[test]
    fn external_scene_reload_replaces_terrains_and_clears_history_only_on_success() {
        let temp = TempProject::new(None);
        let assets_root = temp.0.join("Assets");
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        let old_path = VirtualPath::parse("Terrains/Old.rveterrain").unwrap();
        let old_albedo = VirtualPath::parse("Terrains/Old.layers/default.png").unwrap();
        let mut old_source = EditorScene::new_untitled().unwrap();
        old_source
            .create_terrain(old_path.clone(), old_albedo, png.clone(), [0.0; 3])
            .unwrap();
        old_source.terrains_mut().save_dirty(&assets_root).unwrap();

        let new_path = VirtualPath::parse("Terrains/New.rveterrain").unwrap();
        let new_albedo = VirtualPath::parse("Terrains/New.layers/default.png").unwrap();
        let mut new_source = EditorScene::new_untitled().unwrap();
        new_source
            .create_terrain(new_path.clone(), new_albedo, png, [0.0; 3])
            .unwrap();
        new_source.terrains_mut().save_dirty(&assets_root).unwrap();
        let new_text = new_source.document().to_toml().unwrap();

        let scene_path = VirtualPath::parse("main.rvescene").unwrap();
        old_source
            .save(&temp.0.join("Assets/main.rvescene"), scene_path.clone())
            .unwrap();
        let old_text = std::fs::read_to_string(temp.0.join("Assets/main.rvescene")).unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        let mut scene = EditorScene::parse(scene_path, &old_text, no_prefabs()).unwrap();
        scene.load_terrains(&assets_root).unwrap();
        let terrain_object = scene
            .document()
            .objects
            .iter()
            .find(|object| object.terrain.is_some())
            .unwrap()
            .id
            .clone();
        scene
            .add_terrain_chunk(&terrain_object, ChunkCoord::new(1, 0))
            .unwrap();
        state.scene = Some(scene);

        let missing_terrain_text =
            new_text.replace("/Terrains/New.rveterrain", "/Terrains/Missing.rveterrain");
        let scene = state.scene.as_mut().unwrap();
        let previous_document = scene.document().to_toml().unwrap();
        assert!(
            scene
                .reload_from_disk(&missing_terrain_text, &assets_root)
                .is_err()
        );
        assert_eq!(scene.document().to_toml().unwrap(), previous_document);
        assert!(scene.can_undo());
        let retained = scene.terrains().by_path(old_path.as_str()).unwrap();
        assert!(retained.is_dirty());
        assert!(retained.terrain().chunk(ChunkCoord::new(1, 0)).is_some());

        std::fs::write(temp.0.join("Assets/main.rvescene"), &new_text).unwrap();
        state.check_scene_file();
        assert!(state.external_scene_prompt.is_some());
        state.resolve_external_scene(true);

        let scene = state.scene.as_mut().unwrap();
        assert!(scene.terrains().by_path(old_path.as_str()).is_none());
        assert!(scene.terrains().by_path(new_path.as_str()).is_some());
        assert!(!scene.undo());
        assert!(!scene.redo());
    }

    #[test]
    fn broken_external_scene_keeps_the_document_and_reports_once() {
        let temp = TempProject::new(None);
        let file = temp.0.join("Assets/s.rvescene");
        fs::write(&file, DISK_SCENE).unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(&temp.0).unwrap());
        let path = VirtualPath::parse("s.rvescene").unwrap();
        state.scene = Some(EditorScene::parse(path, DISK_SCENE, no_prefabs()).unwrap());
        let errors = |state: &EditorState| {
            state
                .log
                .entries()
                .filter(|entry| entry.level == crate::console::LogLevel::Error)
                .count()
        };

        fs::write(&file, "objects = [").unwrap();
        state.check_scene_file();
        state.check_scene_file();
        assert_eq!(scene_ids(&state), ["cam"]);
        assert_eq!(errors(&state), 1);

        // Удалённый файл не меняет открытую сцену.
        fs::remove_file(&file).unwrap();
        state.check_scene_file();
        assert_eq!(scene_ids(&state), ["cam"]);
        assert_eq!(errors(&state), 1);
    }
}
