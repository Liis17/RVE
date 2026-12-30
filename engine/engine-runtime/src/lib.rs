//! Startup, module ownership and runtime thread coordination for the RVE player.

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod activation;
mod cli;
#[cfg(feature = "dev-console")]
mod console;
mod crash;
#[cfg(all(
    feature = "crash-dumps",
    any(all(windows, target_arch = "x86_64"), target_os = "macos")
))]
mod crash_dumps;
mod cursor;
#[cfg(any(feature = "dev-console", test))]
mod dev_overlays;
mod editor_ipc;
mod game_ui;
mod hardware;
mod headless;
mod input;
mod layout;
mod module_host;
mod net;
mod pipeline;
mod platform;
mod player;
mod prefabs;
mod profiling;
mod scene;
mod scene_switch;
mod server_terrain;
mod splash_screen;
mod terrain_stream;

use activation::{ActivationFailure, InstanceOutcome, PendingActivation, acquire_or_activate};
use cli::{PlayerArgs, SERVER_USAGE, USAGE};
#[cfg(feature = "dev-console")]
use console::{CommandCatalogSnapshot, ConsoleUiSlot};
use crash::Role;
use cursor::CursorControl;
use editor_ipc::EditorIpc;
use engine_assets::{Assets, TextureData};
#[cfg(feature = "dev-console")]
use engine_console::ConsoleBuffer;
use engine_console::{install_logger, install_logger_with_output};
use engine_files::VirtualPath;
use engine_network::{NetworkEngine, NetworkHandle};
use engine_physics::{
    PhysicsClient, PhysicsInitialization, PhysicsRequest, PhysicsServer, StepDriver,
};
use engine_platform::{Acquire, ActivationError, InstanceLock, activate_running_instance};
use engine_project::{BootstrapConfig, BootstrapFogQuality, PrefabCatalogFile, ProjectSettings};
use engine_render::{DebugView, probe_devices};
use engine_resources::{ResourceConfig, ResourceHandle, ResourceSystem};
use engine_script::{PrefabCatalog, PrefabKind, PrefabSpec, ScriptInterruptHandle};
use engine_window::{RedrawMode, WindowConfig, WindowIcon};
use hardware::{hardware_issues, memory_and_cpu_issues};
use headless::{run_resource_responder, spawn_quit_listener};
use layout::{
    Layout, PrefabCatalogLocation, ProjectSettingsLocation, normalize_layout_path,
    normalize_scripts_path, release_root, server_release_root,
};
use module_host::ModuleHost;
use net::{NetworkSession, prepare};
use pipeline::{
    Clock, MonotonicClock, RuntimeStatus, SCRIPTS_THREAD, ScriptControl, ScriptStartupError,
    ScriptThreadConfig, start_scripts,
};
use prefabs::{RenderResourceRequest, start_prefab_loader};
use profiling::StartupProfile;
use rve_play_ipc::PlayerStatus;
use scene::PreparedScene;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{CpuRefreshKind, System};

const SCRIPTS_READY_TIMEOUT: Duration = Duration::from_secs(30);
const SCRIPTS_READY_GRACE: Duration = Duration::from_secs(2);
const EDITOR_STOP_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// Runs an RVE game using the release layout or a loose-file development project.
pub fn run_player() -> ExitCode {
    // Ctrl+C в терминале не закрывает движок: он завершается окном, скриптом или `quit`.
    if let Err(error) = engine_platform::ignore_console_interrupt() {
        eprintln!("Не удалось отключить Ctrl+C: {error}");
    }
    let mut args = match PlayerArgs::parse_for_build(
        std::env::args_os().skip(1),
        cfg!(feature = "dev-console"),
    ) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("Ошибка аргументов: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    #[cfg(feature = "dev-console")]
    let console_buffer = Arc::new(Mutex::new(ConsoleBuffer::default()));
    #[cfg(feature = "dev-console")]
    let _ = if args.editor_ipc {
        install_logger_with_output(
            Some(Arc::clone(&console_buffer)),
            editor_ipc::write_log_line,
        )
    } else {
        install_logger(Some(Arc::clone(&console_buffer)))
    };
    #[cfg(not(feature = "dev-console"))]
    let _ = if args.editor_ipc {
        install_logger_with_output(None, editor_ipc::write_log_line)
    } else {
        install_logger(None)
    };
    let exe_dir = match executable_dir() {
        Ok(exe_dir) => exe_dir,
        Err(error) => {
            return ExitCode::from(fail(
                2,
                format!("не удалось определить каталог исполняемого файла: {error}"),
            ));
        }
    };
    crash::install(Role::Player, &exe_dir);
    let release_root = release_root(&exe_dir);
    // SAFETY: this is the first runtime operation that can affect process-wide
    // Vulkan configuration, and no runtime, resource, or activation thread exists yet.
    unsafe { engine_platform::prepare_vulkan_environment(&release_root) };
    let editor_ipc = if args.editor_ipc {
        let ipc = match EditorIpc::start() {
            Ok(ipc) => Arc::new(ipc),
            Err(error) => {
                return ExitCode::from(fail(
                    2,
                    format!("не удалось запустить editor IPC: {error}"),
                ));
            }
        };
        ipc.send_hello();
        let Some((password, scene, splash)) = ipc.wait_for_start() else {
            ipc.send_exit(0);
            return ExitCode::SUCCESS;
        };
        args.network.editor_password = password.filter(|password| !password.is_empty());
        args.editor_scene = scene;
        args.skip_splash = !splash;
        ipc.send_status(PlayerStatus::Loading);
        Some(ipc)
    } else {
        None
    };
    let activation = PendingActivation::default();
    #[cfg(feature = "dev-console")]
    let exit_code = run_from_args(
        release_root,
        exe_dir,
        args,
        false,
        activation,
        editor_ipc.clone(),
        console_buffer,
    );
    #[cfg(not(feature = "dev-console"))]
    let exit_code = run_from_args(
        release_root,
        exe_dir,
        args,
        false,
        activation,
        editor_ipc.clone(),
    );
    if let Some(ipc) = editor_ipc {
        ipc.send_exit(exit_code);
    }
    ExitCode::from(exit_code)
}

/// Runs a dedicated headless server (`rve-server`): no window, renderer, GPU probe or audio output.
/// Scripts run in background ticks at `[network].tick_hz`. Stops on `--frames`, `quit` on stdin,
/// or a fatal error.
pub fn run_server() -> ExitCode {
    // Ctrl+C в терминале не закрывает движок: он завершается окном, скриптом или `quit`.
    if let Err(error) = engine_platform::ignore_console_interrupt() {
        eprintln!("Не удалось отключить Ctrl+C: {error}");
    }
    let args = match PlayerArgs::parse_server(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("Ошибка аргументов: {error}");
            eprintln!("{SERVER_USAGE}");
            return ExitCode::from(2);
        }
    };
    let _ = install_logger(None);
    let exe_dir = match executable_dir() {
        Ok(exe_dir) => exe_dir,
        Err(error) => {
            return ExitCode::from(fail(
                2,
                format!("не удалось определить каталог исполняемого файла: {error}"),
            ));
        }
    };
    crash::install(Role::Server, &exe_dir);
    let release_root = server_release_root(&exe_dir);
    #[cfg(feature = "dev-console")]
    let console_buffer = Arc::new(Mutex::new(ConsoleBuffer::default()));
    #[cfg(feature = "dev-console")]
    return ExitCode::from(run_from_args(
        release_root,
        exe_dir,
        args,
        true,
        PendingActivation::default(),
        None,
        console_buffer,
    ));
    #[cfg(not(feature = "dev-console"))]
    ExitCode::from(run_from_args(
        release_root,
        exe_dir,
        args,
        true,
        PendingActivation::default(),
        None,
    ))
}

#[cfg(all(
    feature = "crash-dumps",
    any(all(windows, target_arch = "x86_64"), target_os = "macos")
))]
use crash_dumps::start as start_crash_dumps;

/// Без `crash-dumps` или на платформе без minidump дампы не пишутся.
#[cfg(not(all(
    feature = "crash-dumps",
    any(all(windows, target_arch = "x86_64"), target_os = "macos")
)))]
fn start_crash_dumps(_exe_dir: &Path, _logs_dir: Option<&Path>) {}

fn executable_dir() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let executable = normalize_layout_path(&executable).map_err(|error| error.to_string())?;
    executable
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "путь исполняемого файла не содержит родительский каталог".to_owned())
}

fn normalize_override_path(flag: &str, path: &Path) -> Result<PathBuf, String> {
    normalize_scripts_path(path).map_err(|error| {
        format!(
            "не удалось разрешить путь {flag} {}: {error}",
            path.display()
        )
    })
}

/// Каталог тяжёлых префабов и файл сохранения: флаги `--prefab-catalog` и `--save-path` заменяют
/// значения раскладки проекта, без флага остаётся раскладка и значение по умолчанию.
fn override_paths(
    layout_catalog: &PrefabCatalogLocation,
    prefab_catalog: Option<&Path>,
    save_path: Option<&Path>,
) -> Result<(PrefabCatalogLocation, Option<PathBuf>), String> {
    let catalog = match prefab_catalog {
        Some(path) => {
            PrefabCatalogLocation::File(normalize_override_path("--prefab-catalog", path)?)
        }
        None => layout_catalog.clone(),
    };
    let save = save_path
        .map(|path| normalize_override_path("--save-path", path))
        .transpose()?;
    Ok((catalog, save))
}

/// Общий путь запуска игры (`rve-player`) и выделенного сервера (`headless`). Окно, renderer, проверка
/// Vulkan, иконка, экземпляр и звуковой вывод есть только у игры.
fn run_from_args(
    release_root: PathBuf,
    exe_dir: PathBuf,
    args: PlayerArgs,
    headless: bool,
    activation: PendingActivation,
    editor_ipc: Option<Arc<EditorIpc>>,
    #[cfg(feature = "dev-console")] console_buffer: Arc<Mutex<ConsoleBuffer>>,
) -> u8 {
    let debug_view = args.debug_view.unwrap_or(DebugView::Lit);
    #[cfg(feature = "dev-console")]
    let command_catalog = Arc::new(Mutex::new(CommandCatalogSnapshot::default()));
    #[cfg(feature = "dev-console")]
    let console_ui = Arc::new(ConsoleUiSlot::default());
    let (layout, report_dir) = match args.project {
        Some(project) => {
            let project = match normalize_layout_path(&project) {
                Ok(path) if path.is_dir() => path,
                Ok(path) => {
                    return fail(
                        2,
                        format!("каталог проекта не является каталогом: {}", path.display()),
                    );
                }
                Err(error) => return fail(2, format!("проект {}: {error}", project.display())),
            };
            (Layout::dev(&project), crash::dev_report_dir(&project))
        }
        None => (
            Layout::release(&release_root),
            crash::release_report_dir(&exe_dir, cfg!(target_os = "macos")),
        ),
    };
    let (prefab_catalog_location, save_path_override) = match override_paths(
        &layout.prefab_catalog,
        args.prefab_catalog.as_deref(),
        args.save_path.as_deref(),
    ) {
        Ok(paths) => paths,
        Err(error) => return fail(2, error),
    };
    let scripts_override = match args.scripts.as_deref() {
        Some(path) => match normalize_scripts_path(path) {
            Ok(path) => Some(path),
            Err(error) => {
                return fail(
                    2,
                    format!(
                        "не удалось разрешить путь --scripts {}: {error}",
                        path.display()
                    ),
                );
            }
        },
        None => None,
    };
    let scripts_library = layout.scripts_library_path(scripts_override);
    let bootstrap = match BootstrapConfig::load(&layout.bootstrap) {
        Ok(config) => config,
        Err(error) => return fail(2, format!("ошибка bootstrap: {error}")),
    };

    // Declared before ResourceSystem so normal Rust drop order stops resources first,
    // then releases the process lock on every early-return path.
    let mut instance_lock = None;
    let mut resources = match ResourceSystem::start(ResourceConfig {
        root: layout.assets.clone(),
        source_mode: layout.source_mode.clone(),
        ..ResourceConfig::default()
    }) {
        Ok(resources) => resources,
        Err(error) => return fail(2, format!("ошибка ресурсов: {error}")),
    };
    let resource_handle = resources.handle();
    let project = match load_project_settings(&layout.project_settings, &resource_handle) {
        Ok(project) => project,
        Err(error) => return fail(2, format!("ошибка проекта: {error}")),
    };
    let steam_audio_library = match resolve_steam_audio_library(&layout, &project.audio, headless) {
        Ok(path) => path,
        Err(error) => return fail(2, format!("ошибка пути Steam Audio: {error}")),
    };
    let spatializer = match project.audio.spatializer {
        engine_project::AudioSpatializer::Hrtf => engine_audio::Spatializer::Hrtf,
        engine_project::AudioSpatializer::Panning => engine_audio::Spatializer::Panning,
    };
    let role = if headless { Role::Server } else { Role::Player };
    let report_dir = crash::set_target(
        role,
        report_dir,
        project.developer.as_deref(),
        &project.name,
    );
    let prefab_list = match load_prefab_catalog(&prefab_catalog_location, &resource_handle) {
        Ok(list) => list,
        Err(error) => return fail(2, format!("ошибка списка префабов: {error}")),
    };
    let save_schema = match load_save_schema(&project.save, &resource_handle) {
        Ok(schema) => schema,
        Err(error) => return fail(2, format!("ошибка схемы сохранений: {error}")),
    };
    let fsr_library = layout.fsr_library_path(project.runtime.fsr_library.as_deref());
    let dlss_library = layout.dlss_library_path(project.runtime.dlss_library.as_deref());

    if !headless && !bootstrap.allow_multiple_instances {
        let outcome = acquire_or_activate(
            || {
                let activation = activation.clone();
                match InstanceLock::acquire(&project.id, Box::new(move || activation.request())) {
                    Ok(Acquire::Acquired(lock)) => Ok(Some(lock)),
                    Ok(Acquire::AlreadyRunning) => Ok(None),
                    Err(error) => Err(error.to_string()),
                }
            },
            |deadline| match activate_running_instance(&project.id, deadline) {
                Ok(()) => Ok(()),
                Err(ActivationError::Timeout) => Err(ActivationFailure::Timeout),
                Err(error) => Err(ActivationFailure::Other(error.to_string())),
            },
            Duration::from_secs(5),
        );
        match outcome {
            InstanceOutcome::Continue(lock) => instance_lock = Some(lock),
            InstanceOutcome::Activated => {
                if let Err(error) = resources.shutdown() {
                    log::error!("Ошибка завершения ресурсного сервиса: {error}");
                }
                drop(instance_lock.take());
                return 0;
            }
            InstanceOutcome::Failure { code, message } => {
                if let Err(error) = resources.shutdown() {
                    log::error!("Ошибка завершения ресурсного сервиса: {error}");
                }
                drop(instance_lock.take());
                return fail(code, message);
            }
        }
    }

    // Монитор запускается только после проверки единственного экземпляра: второй экземпляр
    // не должен поднимать второй монитор и подключаться к той же игре.
    start_crash_dumps(&exe_dir, report_dir.as_deref());
    let mut startup = StartupProfile::default();
    let mut phase_started = Instant::now();
    let mut system = System::new();
    system.refresh_memory();
    system.refresh_cpu_list(CpuRefreshKind::nothing());
    let total_ram_mb = system.total_memory() / (1024 * 1024);
    let logical_cpus = system.cpus().len();
    let issues = if headless {
        // Серверу нужны RAM и CPU; Vulkan-устройство для него не требуется.
        memory_and_cpu_issues(total_ram_mb, logical_cpus, &project.requirements)
    } else {
        let reports = probe_devices().map_err(|error| error.to_string());
        hardware_issues(
            reports.as_deref().map_err(String::as_str),
            total_ram_mb,
            logical_cpus,
            &project.requirements,
        )
    };
    if !issues.is_empty() {
        let message = issues.join("\n");
        log::error!("{message}");
        if !headless {
            engine_platform::show_error_dialog("RVE: системные требования", &message);
        }
        if let Err(error) = resources.shutdown() {
            log::error!("Ошибка завершения ресурсного сервиса: {error}");
        }
        drop(instance_lock.take());
        return 3;
    }

    startup.record("hardware probe", phase_started.elapsed());
    phase_started = Instant::now();
    let assets = Assets::with_resources(resource_handle.clone());
    let icon = if headless {
        None
    } else {
        match load_window_icon(&bootstrap, &assets) {
            Ok(icon) => icon,
            Err(error) => return fail(2, format!("ошибка иконки приложения: {error}")),
        }
    };
    startup.record("window icon", phase_started.elapsed());
    phase_started = Instant::now();
    let status = Arc::new(RuntimeStatus::default());
    let ui_text_focus = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (script_tx, script_rx) = flume::unbounded();
    let (frame_tx, frame_rx) = flume::bounded(1);
    let (render_tx, render_rx) = flume::unbounded();
    let (resource_tx, resource_rx) = flume::unbounded::<RenderResourceRequest>();
    let interrupt = ScriptInterruptHandle::new();
    let input = Arc::new(Mutex::new(input::InputAccumulator::default()));
    let cursor = CursorControl::default();
    // Сервер без окна получает платформу без окна: диалоги отменяются, окно и скриншоты недоступны.
    let (player_platform, script_platform) = if headless {
        (None, platform::ScriptPlatform::default())
    } else {
        let (player, script) = platform::PlayerPlatform::new(
            project.window.clone(),
            engine_platform::screenshots_dir(project.developer.as_deref(), &project.name),
        );
        (Some(player), script)
    };
    // Подготовка сцены, физики, сети и потока скриптов. Без сплешскринов она выполняется сразу,
    // со сплешскринами окно открывается раньше, а подготовка идёт в отдельном потоке.
    let quit = Arc::new(AtomicBool::new(false));
    if headless && let Err(error) = spawn_quit_listener(script_tx.clone(), quit.clone()) {
        return finish_failed_start(
            &mut resources,
            &mut instance_lock,
            1,
            format!("не удалось читать команды из stdin: {error}"),
        );
    }
    let prepare_game = {
        let quit = quit.clone();
        let script_tx = script_tx.clone();
        let render_tx = render_tx.clone();
        let interrupt = interrupt.clone();
        let status = Arc::clone(&status);
        let input = Arc::clone(&input);
        let cursor = cursor.clone();
        let ui_text_focus = Arc::clone(&ui_text_focus);
        let editor_ipc = editor_ipc.clone();
        let project = project.clone();
        let resource_handle = resource_handle.clone();
        #[cfg(feature = "dev-console")]
        let command_catalog = Arc::clone(&command_catalog);
        move || -> Result<GameReady, (u8, String)> {
            let mut startup = startup;
            let mut phase_started = phase_started;
            let requested_scene = match args
                .editor_scene
                .as_deref()
                .or_else(|| project.starting_scene())
            {
                Some(path) => path,
                None => return Err(game_error(2, "в проекте не указана стартовая сцена")),
            };
            let scene_path = match VirtualPath::parse(requested_scene) {
                Ok(path) if path.as_str().ends_with(".rvescene") => path.as_str().to_owned(),
                _ => {
                    return Err(game_error(
                        2,
                        format!("некорректный путь сцены {requested_scene:?}"),
                    ));
                }
            };
            let stop: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || quit.load(Ordering::Acquire));
            let scene_resources = if headless {
                resource_handle.interruptible(&stop)
            } else {
                resource_handle.clone()
            };
            let assets = if headless {
                Assets::with_resources(scene_resources.clone())
            } else {
                assets
            };
            let mut prepared = match scene::load_scene_interruptible(
                &scene_resources,
                &assets,
                &scene_path,
                !headless,
                &project.physics,
                &*stop,
            )
            .map_err(scene::load_error_text)
            {
                Ok(prepared) => prepared,
                Err(error) => return Err(game_error(2, format!("ошибка загрузки сцены: {error}"))),
            };
            if let Some(settings) = &project.localization {
                match game_ui::load_localization(&resource_handle, &assets, settings) {
                    Ok(localization) => prepared.ui.localization = Some(localization),
                    Err(error) => {
                        return Err(game_error(2, format!("ошибка таблиц строк: {error}")));
                    }
                }
            }
            startup.record("scene load", phase_started.elapsed());
            phase_started = Instant::now();
            if let Err(error) = add_heavy_prefabs(&mut prepared.prefabs.catalog, &prefab_list) {
                return Err(game_error(2, format!("ошибка списка префабов: {error}")));
            }
            let physics_geometry = prepared.physics_geometry();
            let (physics_driver, physics_sync) =
                match prepared.build_physics(&physics_geometry, &project.physics) {
                    Ok(physics) => physics,
                    Err(error) => {
                        return Err(game_error(
                            2,
                            format!("ошибка построения физической сцены: {error}"),
                        ));
                    }
                };
            let physics_initialization = match PhysicsInitialization::from_prebuilt(
                &physics_driver,
                physics_sync.bindings().to_vec(),
            ) {
                Ok(initialization) => initialization,
                Err(error) => {
                    return Err(game_error(
                        2,
                        format!("ошибка инициализации физической сцены: {error}"),
                    ));
                }
            };

            startup.record("physics build", phase_started.elapsed());
            phase_started = Instant::now();
            let network = if args.network.is_requested() {
                let scene_hash = match prepared.network_scene_hash_until(&*stop) {
                    Ok(scene_hash) => scene_hash,
                    Err(error) => {
                        return Err(game_error(2, format!("ошибка рельефа сцены: {error}")));
                    }
                };
                if stop() {
                    return Err((0, String::new()));
                }
                let plan = match prepare(&args.network, &project, scene_hash, headless) {
                    Ok(plan) => plan,
                    Err(error) => {
                        return Err((2, format!("ошибка сетевых настроек: {error}")));
                    }
                };
                match NetworkEngine::new(plan.config) {
                    Ok((engine, handle)) => Some((
                        engine,
                        NetworkSession {
                            handle,
                            bridge: plan.bridge,
                        },
                    )),
                    Err(error) => {
                        return Err((1, format!("не удалось запустить сеть: {error}")));
                    }
                }
            } else {
                None
            };
            let (network_engine, network_session) = match network {
                Some((engine, session)) => (
                    Some((engine, NetworkHandle::clone(&session.handle))),
                    Some(session),
                ),
                None => (None, None),
            };
            let mut modules = ModuleHost::new();
            let (physics_client, audio_handle) = match start_modules(
                &mut modules,
                physics_driver,
                Arc::clone(&status),
                engine_audio::AudioConfig {
                    resources: Some(resource_handle.clone()),
                    output: !headless,
                    mono_output: project.audio.mono_output,
                    steam_audio_library,
                    spatializer,
                    acoustic_group_margin: project.audio.acoustic_group_margin,
                },
                network_engine,
            ) {
                Ok(started) => started,
                Err(error) => {
                    for error in modules.shutdown() {
                        log::error!("Ошибка остановки модуля: {error}");
                    }
                    return Err(game_error(
                        1,
                        format!("не удалось запустить модуль: {error}"),
                    ));
                }
            };

            startup.record("physics module", phase_started.elapsed());
            phase_started = Instant::now();
            let PreparedScene {
                world,
                name,
                sources,
                render_assets,
                prefabs,
                sound_events,
                physics_shapes,
                navigation,
                ui,
                ..
            } = prepared;
            let mut render_assets = render_assets;
            if !headless {
                // Исходники экранных шейдеров читает только игровой клиент; headless их не открывает.
                render_assets.screen_shaders =
                    scene::load_screen_shader_sources(&resource_handle, &world);
                render_assets.color_luts = scene::load_color_luts(&resource_handle, &world);
            }
            let (prefab_loader_tx, prefab_loader_stopped_rx) = match start_prefab_loader(
                &mut modules,
                resource_handle.clone(),
                script_tx.clone(),
                resource_tx.clone(),
                !headless,
            ) {
                Ok(started) => started,
                Err(error) => {
                    for error in modules.shutdown() {
                        log::error!("Ошибка остановки модуля: {error}");
                    }
                    return Err(game_error(
                        1,
                        format!("не удалось запустить загрузчик префабов: {error}"),
                    ));
                }
            };
            let clock: Arc<dyn Clock> = Arc::new(MonotonicClock::new());
            let script_thread = match start_scripts(
                &mut modules,
                world,
                ScriptThreadConfig {
                    scene_loader: Some(scene_switch::SceneLoader::new(
                        resource_handle.clone(),
                        project.physics.clone(),
                        !headless,
                        !headless,
                    )),
                    gpu_render: !headless,
                    scene_name: name,
                    save_path: save_path_override.or_else(|| {
                        engine_platform::save_data_path(project.developer.as_deref(), &project.name)
                    }),
                    save_schema,
                    enabled_scenes: project
                        .scenes
                        .iter()
                        .filter(|scene| scene.enabled)
                        .map(|scene| scene.path.clone())
                        .collect(),
                    sources,
                    navigation,
                    sound_events,
                    input_settings: project.input.clone(),
                    spatializer: match project.audio.spatializer {
                        engine_project::AudioSpatializer::Hrtf => {
                            engine_scene::AudioSpatializer::Hrtf
                        }
                        engine_project::AudioSpatializer::Panning => {
                            engine_scene::AudioSpatializer::Panning
                        }
                    },
                    fog_quality: match bootstrap.fog_quality.unwrap_or_default() {
                        BootstrapFogQuality::Off => engine_scene::FogQuality::Off,
                        BootstrapFogQuality::Low => engine_scene::FogQuality::Low,
                        BootstrapFogQuality::Medium => engine_scene::FogQuality::Medium,
                        BootstrapFogQuality::High => engine_scene::FogQuality::High,
                    },
                    scripts_library,
                    #[cfg(test)]
                    script_module: None,
                    interrupt: interrupt.clone(),
                    clock,
                    background_tick_hz: if headless {
                        project.network.tick_hz
                    } else {
                        project.runtime.background_tick_hz
                    },
                    gamepad_devices: !headless,
                    steam_app_id: project.steam.map(|s| s.app_id),
                    pad_presets: (!headless).then(|| resource_handle.clone()),
                    control_tx: script_tx.clone(),
                    control_rx: script_rx,
                    frame_tx,
                    render_tx: render_tx.clone(),
                    status: Arc::clone(&status),
                    input: Arc::clone(&input),
                    cursor: cursor.clone(),
                    physics_client: Some(physics_client),
                    physics_initialization: Some(physics_initialization),
                    prebuilt_physics: Some((physics_sync, physics_shapes)),
                    audio: Some((audio_handle, resource_handle.clone())),
                    prefabs,
                    physics_geometry,
                    ui,
                    ui_text_focus: Arc::clone(&ui_text_focus),
                    prefab_loader: prefab_loader_tx,
                    render_resources: resource_tx.clone(),
                    network: network_session,
                    frame_limit: if headless { args.frames } else { None },
                    #[cfg(feature = "dev-console")]
                    command_catalog: Arc::clone(&command_catalog),
                    platform: script_platform,
                },
            ) {
                Ok(ready) => ready,
                Err(error) => {
                    let shutdown_errors = modules.shutdown();
                    for error in shutdown_errors {
                        log::error!("Ошибка остановки модуля: {error}");
                    }
                    return Err(game_error(
                        1,
                        format!("не удалось запустить поток скриптов: {error}"),
                    ));
                }
            };
            startup.record("scripts start", phase_started.elapsed());
            phase_started = Instant::now();
            let mut scripts_ready_timed_out = false;
            if let Err((code, message)) = wait_scripts_ready_with_editor(
                &script_thread.ready,
                &interrupt,
                SCRIPTS_READY_TIMEOUT,
                SCRIPTS_READY_GRACE,
                &mut scripts_ready_timed_out,
                (headless || editor_ipc.is_some()).then_some(|| {
                    stop() || editor_ipc.as_ref().is_some_and(|ipc| ipc.stop_requested())
                }),
            ) {
                if code == 0
                    && let Some(ipc) = &editor_ipc
                {
                    ipc.send_status(PlayerStatus::Stopping);
                }
                if scripts_ready_timed_out {
                    modules.detach(SCRIPTS_THREAD);
                }
                for error in modules.shutdown() {
                    log::error!("Ошибка остановки модуля: {error}");
                }
                return Err((code, message));
            }

            if editor_ipc.as_ref().is_some_and(|ipc| ipc.stop_requested()) {
                if let Some(ipc) = &editor_ipc {
                    ipc.send_status(PlayerStatus::Stopping);
                }
                interrupt.interrupt();
                let _ = script_tx.send(ScriptControl::Shutdown);
                for error in modules.shutdown() {
                    log::error!("Ошибка остановки модуля: {error}");
                }
                return Err((0, String::new()));
            }

            // Do not start callbacks if quit raced the Ready reply. Shutdown
            // was already queued by the listener and still runs on_destroy.
            if headless && !stop() {
                // Сервер без render thread работает фоновыми тиками с CPU-данными сцены.
                let _ = script_tx.send(ScriptControl::Background(true));
                let _ = script_tx.send(ScriptControl::Go(Box::new(render_assets.cpu_table())));
            }
            startup.record("scripts ready", phase_started.elapsed());
            Ok(GameReady {
                modules,
                render_assets,
                prefab_loader_stopped_rx,
                script_stopped_rx: script_thread.stopped,
                startup,
            })
        }
    };
    let show_splash = !headless && !args.skip_splash && project.splash.is_active();
    let mut modules = ModuleHost::new();
    let code = if headless {
        let mut ready = match prepare_game() {
            Ok(ready) => ready,
            Err((code, message)) => {
                let code = if quit.load(Ordering::Acquire) {
                    0
                } else {
                    code
                };
                return finish_failed_start(&mut resources, &mut instance_lock, code, message);
            }
        };
        modules.absorb(std::mem::take(&mut ready.modules));
        drop(ready.render_assets);
        run_headless(
            &mut modules,
            &status,
            resource_rx,
            script_tx,
            ready.script_stopped_rx,
        )
    } else {
        let game = if show_splash {
            player::GameStart::AfterSplash(player::SplashStart {
                settings: project.splash.clone(),
                resources: resource_handle.clone(),
                prepare: Box::new(prepare_game),
            })
        } else {
            match prepare_game() {
                Ok(ready) => player::GameStart::Ready(Box::new(ready)),
                Err((code, message)) => {
                    return finish_failed_start(&mut resources, &mut instance_lock, code, message);
                }
            }
        };
        let pipeline_cache_path =
            engine_platform::pipeline_cache_path(project.developer.as_deref(), &project.name);
        let pipeline_cache = engine_platform::load_pipeline_cache(pipeline_cache_path.as_deref());
        let title = bootstrap.window_title.unwrap_or(project.name);
        let default_window = WindowConfig::default();
        let config = WindowConfig {
            title,
            width: bootstrap.window_size_x.unwrap_or(default_window.width),
            height: bootstrap.window_size_y.unwrap_or(default_window.height),
            icon,
            redraw: RedrawMode::OnDemand,
        };
        player::run_window(
            player::PlayerConfig {
                window: config,
                present_mode: bootstrap.present_mode,
                reflex: bootstrap.reflex,
                pipeline_cache_path,
                fsr_library,
                dlss_library,
                dlss_project_id: project.runtime.dlss_project_id,
                dlss_application_id: project.runtime.dlss_application_id,
                dlss_engine_version: project.runtime.dlss_engine_version,
                pipeline_cache,
                frame_limit: args.frames,
                debug_view,
                game,
                activation,
                cursor,
                script_tx,
                render_tx,
                render_rx,
                frame_rx,
                resources: resource_rx,
                interrupt,
                status: Arc::clone(&status),
                editor_ipc: editor_ipc.clone(),
                resource_stats: resource_handle.clone(),
                input,
                text_focus: ui_text_focus,
                platform: player_platform.expect("окно игрока создаёт платформу окна"),
                #[cfg(feature = "dev-console")]
                console_buffer,
                #[cfg(feature = "dev-console")]
                command_catalog,
                #[cfg(feature = "dev-console")]
                console_ui,
            },
            &mut modules,
        )
    };
    let mut code = code;
    for error in modules.shutdown() {
        log::error!("Ошибка завершения модуля: {error}");
        code = 1;
    }
    if let Err(error) = resources.shutdown() {
        log::error!("Ошибка завершения ресурсного сервиса: {error}");
        if code == 0 {
            code = 1;
        }
    }
    drop(instance_lock.take());
    code
}

/// Читает список тяжёлых префабов. Отсутствующий файл dev-проекта — пустой список; в release
/// ресурс всегда есть, поэтому его отсутствие тоже ошибка.
fn load_prefab_catalog(
    location: &PrefabCatalogLocation,
    resources: &ResourceHandle,
) -> Result<PrefabCatalogFile, String> {
    match location {
        PrefabCatalogLocation::File(path) => PrefabCatalogFile::load(path),
        PrefabCatalogLocation::Resource(path) => {
            let bytes = resources
                .read_all(path)
                .map_err(|error| format!("{path}: {error}"))?
                .wait()
                .map_err(|error| format!("{path}: {error}"))?;
            let contents = String::from_utf8(bytes)
                .map_err(|error| format!("{path}: список префабов должен быть UTF-8: {error}"))?;
            PrefabCatalogFile::parse(&contents).map_err(|error| format!("{path}: {error}"))
        }
    }
}

/// Добавляет тяжёлые префабы списка проекта в каталог сцены. Путь, который сцена уже объявила
/// быстрым, остаётся быстрым: его запись сцены приоритетнее.
fn add_heavy_prefabs(catalog: &mut PrefabCatalog, list: &PrefabCatalogFile) -> Result<(), String> {
    for entry in &list.prefabs {
        let path = VirtualPath::parse(&entry.path)
            .map_err(|_| format!("некорректный путь префаба {:?}", entry.path))?;
        if catalog.get(path.as_str()).is_some() {
            continue;
        }
        catalog.insert(
            path.as_str(),
            PrefabSpec {
                kind: PrefabKind::Heavy,
                max_instances: entry.max_instances,
            },
        );
    }
    Ok(())
}

/// Читает Lua-мигратор `[save] migration` через ресурсы: loose-файл в dev и RVEPAK в release.
fn load_save_schema(
    settings: &engine_project::SaveSettings,
    resources: &ResourceHandle,
) -> Result<engine_script::SaveSchema, String> {
    let lua_migration = match settings.migration_path() {
        Some(path) => {
            let bytes = resources
                .read_all(format!("/{path}"))
                .map_err(|error| format!("/{path}: {error}"))?
                .wait()
                .map_err(|error| format!("/{path}: {error}"))?;
            let source = String::from_utf8(bytes)
                .map_err(|error| format!("/{path}: мигратор должен быть UTF-8: {error}"))?;
            Some(engine_script::LuaSaveMigration {
                path: path.as_str().to_owned(),
                source,
            })
        }
        None => None,
    };
    Ok(engine_script::SaveSchema {
        version: settings.version,
        lua_migration,
    })
}

fn load_project_settings(
    location: &ProjectSettingsLocation,
    resources: &ResourceHandle,
) -> Result<ProjectSettings, String> {
    match location {
        ProjectSettingsLocation::File(path) => ProjectSettings::load(path),
        ProjectSettingsLocation::Resource(path) => {
            let bytes = resources
                .read_all(path)
                .map_err(|error| format!("{path}: {error}"))?
                .wait()
                .map_err(|error| format!("{path}: {error}"))?;
            let contents = String::from_utf8(bytes)
                .map_err(|error| format!("{path}: настройки проекта должны быть UTF-8: {error}"))?;
            ProjectSettings::parse(&contents).map_err(|error| format!("{path}: {error}"))
        }
    }
}

fn scripts_ready_result(
    result: Result<Result<(), ScriptStartupError>, std::sync::mpsc::RecvError>,
) -> Result<(), (u8, String)> {
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(ScriptStartupError::Load(error))) => {
            Err((2, format!("ошибка загрузки скриптов: {error}")))
        }
        Ok(Err(ScriptStartupError::Physics(error))) => {
            Err((1, format!("ошибка запуска физики: {error}")))
        }
        Ok(Err(ScriptStartupError::Network(error))) => {
            Err((1, format!("ошибка запуска сетевого моста: {error}")))
        }
        Ok(Err(ScriptStartupError::Panic(error))) => Err((1, error)),
        Err(error) => Err((1, format!("поток скриптов не подтвердил запуск: {error}"))),
    }
}

fn wait_scripts_ready(
    receiver: &std::sync::mpsc::Receiver<Result<(), ScriptStartupError>>,
    interrupt: &ScriptInterruptHandle,
    timeout: Duration,
    grace: Duration,
    timed_out: &mut bool,
) -> Result<(), (u8, String)> {
    wait_scripts_ready_after_timeout(
        receiver,
        timeout,
        grace,
        || interrupt.interrupt(),
        timed_out,
    )
}

/// Stop редактора прерывает ожидание скриптов тем же путём, что и таймаут: сначала interrupt,
/// затем `grace`. Без ответа за это время поток отсоединяется, как при таймауте.
fn wait_scripts_ready_with_editor(
    receiver: &std::sync::mpsc::Receiver<Result<(), ScriptStartupError>>,
    interrupt: &ScriptInterruptHandle,
    timeout: Duration,
    grace: Duration,
    timed_out: &mut bool,
    stop_requested: Option<impl Fn() -> bool>,
) -> Result<(), (u8, String)> {
    let Some(stop_requested) = stop_requested else {
        return wait_scripts_ready(receiver, interrupt, timeout, grace, timed_out);
    };

    let deadline = Instant::now() + timeout;
    let mut grace_deadline = None;
    loop {
        if stop_requested() {
            return Err(stop_scripts_ready_wait(
                receiver, interrupt, grace, timed_out,
            ));
        }
        let now = Instant::now();
        let phase_deadline = grace_deadline.unwrap_or(deadline);
        let wait = phase_deadline
            .saturating_duration_since(now)
            .min(EDITOR_STOP_CHECK_INTERVAL);
        match receiver.recv_timeout(wait) {
            Ok(result) => return scripts_ready_result(Ok(result)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return scripts_ready_result(Err(std::sync::mpsc::RecvError));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                match grace_deadline {
                    Some(grace_deadline) if now >= grace_deadline => {
                        *timed_out = true;
                        return Err((
                            1,
                            format!("поток скриптов не подтвердил запуск за {timeout:?}"),
                        ));
                    }
                    None if now >= deadline => {
                        interrupt.interrupt();
                        grace_deadline = Some(now + grace);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn stop_scripts_ready_wait(
    receiver: &std::sync::mpsc::Receiver<Result<(), ScriptStartupError>>,
    interrupt: &ScriptInterruptHandle,
    grace: Duration,
    timed_out: &mut bool,
) -> (u8, String) {
    interrupt.interrupt();
    if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = receiver.recv_timeout(grace) {
        *timed_out = true;
    }
    (0, "Play остановлен редактором".to_owned())
}

fn wait_scripts_ready_after_timeout(
    receiver: &std::sync::mpsc::Receiver<Result<(), ScriptStartupError>>,
    timeout: Duration,
    grace: Duration,
    on_timeout: impl FnOnce(),
    timed_out: &mut bool,
) -> Result<(), (u8, String)> {
    match receiver.recv_timeout(timeout) {
        Ok(result) => scripts_ready_result(Ok(result)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            scripts_ready_result(Err(std::sync::mpsc::RecvError))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            on_timeout();
            match receiver.recv_timeout(grace) {
                Ok(result) => scripts_ready_result(Ok(result)),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    scripts_ready_result(Err(std::sync::mpsc::RecvError))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    *timed_out = true;
                    Err((
                        1,
                        format!("поток скриптов не подтвердил запуск за {timeout:?}"),
                    ))
                }
            }
        }
    }
}

fn load_window_icon(
    bootstrap: &BootstrapConfig,
    assets: &Assets,
) -> Result<Option<WindowIcon>, String> {
    let Some(path) = bootstrap.app_icon.as_deref() else {
        return Ok(None);
    };
    let TextureData {
        width,
        height,
        rgba,
    } = assets
        .load_texture(path)
        .map_err(|error| error.to_string())?;
    Ok(Some(WindowIcon {
        rgba,
        width,
        height,
    }))
}

fn start_modules(
    modules: &mut ModuleHost,
    physics_driver: StepDriver,
    status: Arc<RuntimeStatus>,
    audio_config: engine_audio::AudioConfig,
    network: Option<(NetworkEngine, NetworkHandle)>,
) -> std::io::Result<(PhysicsClient, engine_audio::AudioHandle)> {
    let (audio, audio_handle) = engine_audio::AudioEngine::new(audio_config);
    let audio_stop = audio_handle.clone();
    modules.spawn(
        "rve-audio",
        move || audio_stop.shutdown(),
        move || audio.run(),
    )?;

    let (physics_request_tx, physics_request_rx) = flume::unbounded();
    let (physics_reply_tx, physics_reply_rx) = flume::unbounded();
    let physics_stop_tx = physics_request_tx.clone();
    let physics_status = Arc::clone(&status);
    modules.spawn(
        "rve-physics",
        move || {
            let _ = physics_stop_tx.send(PhysicsRequest::Shutdown);
        },
        move || {
            if let Err(error) = PhysicsServer::run_preinitialized(
                physics_request_rx,
                physics_reply_tx,
                physics_driver,
            ) {
                physics_status
                    .record_failure(format!("поток физики завершился с ошибкой: {error}"));
            }
        },
    )?;

    if let Some((engine, handle)) = network {
        modules.spawn(
            "rve-network",
            move || handle.shutdown(),
            move || engine.run(),
        )?;
    }
    Ok((
        PhysicsClient::new_preinitialized(physics_request_tx, physics_reply_rx),
        audio_handle,
    ))
}

/// Ждёт завершения scripts thread. Оно наступает по `--frames`, строке `quit`, фатальной ошибке
/// любого потока или Ctrl+C (процесс завершается без `on_destroy`). Код выхода берётся из
/// `RuntimeStatus`; ответчик ресурсов и чтение stdin работают, пока не остановит `ModuleHost`.
fn run_headless(
    modules: &mut ModuleHost,
    status: &RuntimeStatus,
    requests: flume::Receiver<RenderResourceRequest>,
    script_tx: flume::Sender<ScriptControl>,
    stopped: std::sync::mpsc::Receiver<()>,
) -> u8 {
    let responder_stop = Arc::new(AtomicBool::new(false));
    let responder_flag = Arc::clone(&responder_stop);
    let responder_tx = script_tx.clone();
    if let Err(error) = modules.spawn(
        "rve-headless-resources",
        move || responder_flag.store(true, Ordering::Release),
        move || run_resource_responder(requests, responder_tx, responder_stop),
    ) {
        log::error!("не удалось запустить ответчик ресурсов: {error}");
        return 1;
    }
    let _ = stopped.recv();
    if let Some(message) = status.failure_message() {
        log::error!("{message}");
    }
    status.exit_code()
}

/// Подготовка игры не удалась: ресурсы останавливаются до освобождения блокировки экземпляра.
/// Код 0 — остановка из редактора, она не считается ошибкой.
fn finish_failed_start(
    resources: &mut ResourceSystem,
    instance_lock: &mut Option<InstanceLock>,
    code: u8,
    message: String,
) -> u8 {
    if let Err(error) = resources.shutdown() {
        log::error!("Ошибка завершения ресурсного сервиса: {error}");
    }
    drop(instance_lock.take());
    if code == 0 { 0 } else { fail(code, message) }
}

fn game_error(code: u8, message: impl Into<String>) -> (u8, String) {
    (code, message.into())
}

/// Сцена, модули и поток скриптов, готовые к запуску игры.
pub(crate) struct GameReady {
    pub modules: ModuleHost,
    pub render_assets: scene::PreparedRenderAssets,
    pub prefab_loader_stopped_rx: std::sync::mpsc::Receiver<()>,
    pub script_stopped_rx: std::sync::mpsc::Receiver<()>,
    pub startup: StartupProfile,
}

fn fail(code: u8, message: impl AsRef<str>) -> u8 {
    log::error!("{}", message.as_ref());
    code
}

fn resolve_steam_audio_library(
    layout: &Layout,
    settings: &engine_project::AudioSettings,
    headless: bool,
) -> Result<Option<PathBuf>, String> {
    if headless {
        Ok(None)
    } else {
        layout.steam_audio_library_path(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        add_heavy_prefabs, load_prefab_catalog, load_project_settings, override_paths,
        resolve_steam_audio_library, scripts_ready_result, wait_scripts_ready,
        wait_scripts_ready_after_timeout, wait_scripts_ready_with_editor,
    };
    use crate::layout::{PrefabCatalogLocation, ProjectSettingsLocation, normalize_scripts_path};
    use crate::module_host::ModuleHost;
    use crate::pipeline::{RuntimeStatus, ScriptStartupError};
    use engine_physics::PhysicsSceneDesc;
    use engine_project::AudioSettings;
    use engine_project::PrefabCatalogFile;
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::{SceneDocument, World};
    use engine_script::{PrefabCatalog, PrefabKind, PrefabSpec};
    use glam::Vec3;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn headless_server_ignores_an_invalid_steam_audio_path() {
        if !cfg!(any(windows, target_os = "macos")) {
            return;
        }
        let layout = crate::layout::Layout::dev(Path::new("project"));
        let settings = if cfg!(windows) {
            AudioSettings {
                steam_audio_windows: Some("../phonon.dll".to_owned()),
                ..AudioSettings::default()
            }
        } else {
            AudioSettings {
                steam_audio_macos: Some("../libphonon.dylib".to_owned()),
                ..AudioSettings::default()
            }
        };

        assert_eq!(
            resolve_steam_audio_library(&layout, &settings, true),
            Ok(None)
        );
        assert!(resolve_steam_audio_library(&layout, &settings, false).is_err());
    }

    #[test]
    fn local_modules_start_without_neural_thread() {
        let root = std::env::temp_dir().join(format!(
            "rve-runtime-modules-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            ..ResourceConfig::default()
        })
        .unwrap();
        let document = SceneDocument::parse(
            "empty.rvescene",
            "[[objects]]\nid='camera'\n[objects.transform]\nposition=[0.0,0.0,-2.0]\n[objects.camera]\n",
        )
        .unwrap();
        let world = World::from_document(&document).unwrap();
        let (driver, _) = PhysicsSceneDesc::from_world(&world, &[], Vec3::ZERO, 60, 8)
            .unwrap()
            .build()
            .unwrap();

        let mut modules = ModuleHost::new();
        let _started = super::start_modules(
            &mut modules,
            driver,
            Arc::new(RuntimeStatus::default()),
            engine_audio::AudioConfig {
                resources: Some(resources.handle()),
                ..engine_audio::AudioConfig::default()
            },
            None,
        )
        .expect("local modules start without an output device");
        assert_eq!(modules.names(), ["rve-audio", "rve-physics"]);
        assert!(modules.shutdown().is_empty());

        resources.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_release_project_settings_through_resource_handle() {
        let root = std::env::temp_dir().join(format!(
            "rve-runtime-project-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("rve")).unwrap();
        fs::write(
            root.join("rve/project.toml"),
            "id = \"runtime-test\"\nname = \"Runtime Test\"\nversion = \"1\"\n[[scenes]]\npath = \"start.rvescene\"\n",
        )
        .unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            ..ResourceConfig::default()
        })
        .unwrap();
        let project = load_project_settings(
            &ProjectSettingsLocation::Resource("/rve/project.toml"),
            &resources.handle(),
        )
        .unwrap();
        assert_eq!(project.id, "runtime-test");
        resources.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn script_load_handshake_errors_map_to_exit_code_two() {
        let (code, message) = scripts_ready_result(Ok(Err(ScriptStartupError::Load(
            "bad.lua: syntax error".to_owned(),
        ))))
        .unwrap_err();
        assert_eq!(code, 2);
        assert!(message.contains("bad.lua"));
    }

    #[test]
    fn physics_startup_failure_maps_to_runtime_exit_code_one() {
        let (code, message) = scripts_ready_result(Ok(Err(ScriptStartupError::Physics(
            "server disconnected".to_owned(),
        ))))
        .unwrap_err();
        assert_eq!(code, 1);
        assert!(message.contains("server disconnected"));
    }

    #[test]
    fn script_ready_handshake_accepts_ready_and_preserves_disconnect() {
        let (ready_tx, ready_rx) = mpsc::channel();
        ready_tx.send(Ok(())).unwrap();
        let mut timed_out = false;
        assert!(
            wait_scripts_ready(
                &ready_rx,
                &engine_script::ScriptInterruptHandle::new(),
                Duration::ZERO,
                Duration::ZERO,
                &mut timed_out,
            )
            .is_ok()
        );
        assert!(!timed_out);

        let (ready_tx, ready_rx) = mpsc::channel();
        drop(ready_tx);
        let mut timed_out = false;
        let (code, message) = wait_scripts_ready(
            &ready_rx,
            &engine_script::ScriptInterruptHandle::new(),
            Duration::ZERO,
            Duration::ZERO,
            &mut timed_out,
        )
        .unwrap_err();
        assert_eq!(code, 1);
        assert!(message.contains("не подтвердил запуск"));
        assert!(!timed_out);
    }

    #[test]
    fn script_ready_timeout_interrupts_then_accepts_grace_response() {
        let (ready_tx, ready_rx) = mpsc::channel();
        let interrupt = engine_script::ScriptInterruptHandle::new();
        let timeout_interrupt = interrupt.clone();
        let mut timed_out = false;
        assert!(
            wait_scripts_ready_after_timeout(
                &ready_rx,
                Duration::ZERO,
                Duration::ZERO,
                move || {
                    timeout_interrupt.interrupt();
                    ready_tx.send(Ok(())).unwrap();
                },
                &mut timed_out,
            )
            .is_ok()
        );
        assert!(interrupt.is_interrupted());
        assert!(!timed_out);
    }

    #[test]
    fn late_script_load_error_during_grace_keeps_exit_code_two() {
        let (ready_tx, ready_rx) = mpsc::channel();
        let mut timed_out = false;
        let (code, message) = wait_scripts_ready_after_timeout(
            &ready_rx,
            Duration::ZERO,
            Duration::ZERO,
            move || {
                ready_tx
                    .send(Err(ScriptStartupError::Load("late load error".to_owned())))
                    .unwrap();
            },
            &mut timed_out,
        )
        .unwrap_err();
        assert_eq!(code, 2);
        assert!(message.contains("late load error"));
        assert!(!timed_out);
    }

    #[test]
    fn editor_stop_during_script_wait_accepts_reply_within_grace() {
        let (ready_tx, ready_rx) = mpsc::channel();
        ready_tx.send(Ok(())).unwrap();
        let interrupt = engine_script::ScriptInterruptHandle::new();
        let mut timed_out = false;
        let (code, message) = wait_scripts_ready_with_editor(
            &ready_rx,
            &interrupt,
            Duration::from_secs(30),
            Duration::ZERO,
            &mut timed_out,
            Some(|| true),
        )
        .unwrap_err();
        assert_eq!(code, 0);
        assert!(message.contains("остановлен редактором"));
        assert!(interrupt.is_interrupted());
        assert!(!timed_out);
    }

    #[test]
    fn editor_stop_without_script_reply_detaches_after_grace() {
        let (_ready_tx, ready_rx) = mpsc::channel::<Result<(), ScriptStartupError>>();
        let interrupt = engine_script::ScriptInterruptHandle::new();
        let mut timed_out = false;
        let (code, _) = wait_scripts_ready_with_editor(
            &ready_rx,
            &interrupt,
            Duration::from_secs(30),
            Duration::ZERO,
            &mut timed_out,
            Some(|| true),
        )
        .unwrap_err();
        assert_eq!(code, 0);
        assert!(interrupt.is_interrupted());
        assert!(timed_out, "scripts that ignore the stop must be detached");
    }

    #[test]
    fn script_ready_timeout_interrupts_and_reports_failure_after_grace() {
        let (_ready_tx, ready_rx) = mpsc::channel();
        let interrupt = engine_script::ScriptInterruptHandle::new();
        let mut timed_out = false;
        let (code, message) = wait_scripts_ready(
            &ready_rx,
            &interrupt,
            Duration::ZERO,
            Duration::ZERO,
            &mut timed_out,
        )
        .unwrap_err();
        assert_eq!(code, 1);
        assert!(message.contains("не подтвердил запуск за"));
        assert!(interrupt.is_interrupted());
        assert!(timed_out);
    }

    #[test]
    fn fast_prefab_of_the_scene_keeps_its_spec_when_the_project_list_repeats_it() {
        let mut catalog = PrefabCatalog::default();
        catalog.insert(
            "prefabs/fast.rveprefab",
            PrefabSpec {
                kind: PrefabKind::Fast,
                max_instances: Some(4),
            },
        );
        let list = PrefabCatalogFile::parse(
            "[[prefabs]]\npath = \"/prefabs/fast.rveprefab\"\nmax_instances = 9\n\
             [[prefabs]]\npath = \"/prefabs/house.rveprefab\"\nmax_instances = 2\n",
        )
        .unwrap();
        add_heavy_prefabs(&mut catalog, &list).unwrap();
        assert_eq!(
            catalog.get("prefabs/fast.rveprefab"),
            Some(PrefabSpec {
                kind: PrefabKind::Fast,
                max_instances: Some(4),
            })
        );
        assert_eq!(
            catalog.get("prefabs/house.rveprefab"),
            Some(PrefabSpec {
                kind: PrefabKind::Heavy,
                max_instances: Some(2),
            })
        );
    }

    #[test]
    fn release_prefab_list_is_read_through_resources_and_bad_format_names_the_file() {
        let root =
            std::env::temp_dir().join(format!("rve-runtime-prefab-list-{}", std::process::id()));
        fs::create_dir_all(root.join("rve")).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            ..ResourceConfig::default()
        })
        .unwrap();
        let location = PrefabCatalogLocation::Resource("/rve/prefabs.toml");

        fs::write(
            root.join("rve/prefabs.toml"),
            "[[prefabs]]\npath = \"/prefabs/a.txt\"\n",
        )
        .unwrap();
        let error = load_prefab_catalog(&location, &resources.handle()).unwrap_err();
        assert!(error.contains("/rve/prefabs.toml"), "{error}");

        fs::write(
            root.join("rve/prefabs.toml"),
            "[[prefabs]]\npath = \"/prefabs/a.rveprefab\"\nmax_instances = 3\n",
        )
        .unwrap();
        let list = load_prefab_catalog(&location, &resources.handle()).unwrap();
        assert_eq!(list.prefabs.len(), 1);
        assert_eq!(list.prefabs[0].max_instances, Some(3));

        resources.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn script_thread_panics_before_ready_map_to_exit_code_one() {
        let (code, message) = scripts_ready_result(Ok(Err(ScriptStartupError::Panic(
            "script thread panic".to_owned(),
        ))))
        .unwrap_err();
        assert_eq!(code, 1);
        assert!(message.contains("panic"));
    }

    #[test]
    fn override_flags_replace_the_layout_paths_and_missing_files_are_loaded_later() {
        let dir = std::env::temp_dir().join(format!("rve-override-paths-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let catalog = dir.join("custom.rveprefabs");
        let save = dir.join("save.toml");
        fs::write(&catalog, b"").unwrap();
        fs::write(&save, b"").unwrap();
        let layout = PrefabCatalogLocation::File(dir.join("layout.rveprefabs"));

        // Без флагов остаются значения раскладки; переопределения сохранения нет.
        assert_eq!(
            override_paths(&layout, None, None).unwrap(),
            (layout.clone(), None)
        );

        // Оба флага заменяют раскладку и путь сохранения.
        let (location, save_override) =
            override_paths(&layout, Some(&catalog), Some(&save)).unwrap();
        assert_eq!(
            location,
            PrefabCatalogLocation::File(normalize_scripts_path(&catalog).unwrap())
        );
        assert_eq!(save_override, Some(normalize_scripts_path(&save).unwrap()));

        // Отсутствующий файл не ошибка выбора пути: путь становится абсолютным, а загрузка каталога
        // или сохранения сообщит о нём при старте.
        let missing = dir.join("missing.rveprefabs");
        let (location, save_override) = override_paths(&layout, Some(&missing), None).unwrap();
        assert_eq!(
            location,
            PrefabCatalogLocation::File(normalize_scripts_path(&missing).unwrap())
        );
        assert_eq!(save_override, None);
        fs::remove_dir_all(dir).unwrap();
    }
}
