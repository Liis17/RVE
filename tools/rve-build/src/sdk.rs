use crate::error::BuildError;
use crate::platform;
use crate::player::{self, BuildProfile, PlayerFlavor};
use crate::temporary::TempDir;
use engine_assets::PREBUILT_MODEL_VERSION;
use engine_audio::prepared::PREPARED_AUDIO_VERSION;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

const SDK_MARKER: &str = "rve-sdk.toml";

#[derive(Debug, Deserialize)]
pub(crate) struct SdkManifest {
    pub(crate) engine_version: String,
    abi_version: u32,
    target: String,
    #[serde(default)]
    pub(crate) dlss_enabled: bool,
    #[serde(default)]
    pub(crate) prebuilt_model_version: u32,
    #[serde(default)]
    pub(crate) prepared_audio_version: u32,
}

/// Игрок и монитор, собранные cargo в checkout. Оба пути берутся из `compiler-artifact` в выводе cargo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckoutPlayer {
    pub(crate) executable: PathBuf,
    pub(crate) crash_monitor: PathBuf,
}

#[derive(Debug)]
pub(crate) enum PlayerLocation {
    Checkout(CheckoutPlayer),
    Sdk {
        executable: PathBuf,
        /// `None` у SDK, собранного до появления монитора падений.
        crash_monitor: Option<PathBuf>,
        manifest: SdkManifest,
    },
}

pub(crate) fn locate_player_in(
    executable_dir: &Path,
    flavor: PlayerFlavor,
    checkout_player: impl FnOnce(PlayerFlavor) -> Result<CheckoutPlayer, BuildError>,
) -> Result<PlayerLocation, BuildError> {
    locate_player_in_with_dlss(executable_dir, flavor, false, checkout_player)
}

pub(crate) fn locate_player_in_with_dlss(
    executable_dir: &Path,
    flavor: PlayerFlavor,
    requires_dlss: bool,
    checkout_player: impl FnOnce(PlayerFlavor) -> Result<CheckoutPlayer, BuildError>,
) -> Result<PlayerLocation, BuildError> {
    let marker = executable_dir.join(SDK_MARKER);
    let contents = match fs::read_to_string(&marker) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return checkout_player(flavor)
                .map(PlayerLocation::Checkout)
                .map_err(|error| {
                    BuildError::operational(format!(
                        "{error}; рядом с rve-build нет {SDK_MARKER} (если это SDK — маркер потерян)"
                    ))
                });
        }
        Err(error) => {
            return Err(BuildError::operational(format!(
                "не удалось прочитать SDK-маркер {}: {error}",
                marker.display()
            )));
        }
    };
    let manifest = parse_sdk_manifest(&contents).map_err(|error| {
        BuildError::operational(format!(
            "некорректный SDK-маркер {}: {error}",
            marker.display()
        ))
    })?;
    validate_sdk_manifest(&manifest, flavor != PlayerFlavor::Dev)?;
    if requires_dlss && !manifest.dlss_enabled {
        return Err(BuildError::operational(
            "этот SDK player собран без DLSS; пересоберите SDK с RVE_DLSS_SDK, указывающим на NVIDIA DLSS SDK",
        ));
    }

    let executable = executable_dir.join(player_filename(flavor));
    if !executable.is_file() {
        if matches!(
            flavor,
            PlayerFlavor::Distribution(BuildProfile::Debug)
                | PlayerFlavor::Server(BuildProfile::Debug)
        ) {
            return Err(BuildError::operational(format!(
                "SDK не содержит Debug-шаблон {}: обновите SDK или выберите Release",
                player_filename(flavor)
            )));
        }
        return Err(BuildError::operational(format!(
            "в SDK отсутствует {} рядом с rve-build; повторно соберите SDK из checkout командой `rve-build sdk --output <dir>`",
            executable.display()
        )));
    }
    let crash_monitor = executable_dir.join(crash_monitor_filename());
    Ok(PlayerLocation::Sdk {
        executable,
        crash_monitor: crash_monitor.is_file().then_some(crash_monitor),
        manifest,
    })
}

fn parse_sdk_manifest(contents: &str) -> Result<SdkManifest, String> {
    toml::from_str(contents).map_err(|error| error.to_string())
}

fn validate_sdk_manifest(
    manifest: &SdkManifest,
    require_prebuilt_models: bool,
) -> Result<(), BuildError> {
    let expected_abi = rve_sdk::abi::RVE_SCRIPT_ABI_VERSION;
    if manifest.abi_version != expected_abi {
        return Err(BuildError::operational(format!(
            "SDK ABI version {} не совпадает с ожидаемой версией {expected_abi}",
            manifest.abi_version
        )));
    }
    let expected_target = current_target();
    if manifest.target != expected_target {
        return Err(BuildError::operational(format!(
            "SDK target {:?} не совпадает с текущей платформой {expected_target:?}",
            manifest.target
        )));
    }
    if require_prebuilt_models && manifest.prebuilt_model_version != PREBUILT_MODEL_VERSION {
        let sdk_model_format = if manifest.prebuilt_model_version == 0 {
            "маркер SDK не содержит версию формата готовой модели".to_owned()
        } else {
            format!(
                "SDK player читает готовые модели формата v{}",
                manifest.prebuilt_model_version
            )
        };
        return Err(BuildError::operational(format!(
            "{sdk_model_format}; rve-build требует формат v{PREBUILT_MODEL_VERSION}; обновите SDK"
        )));
    }
    if require_prebuilt_models && manifest.prepared_audio_version != PREPARED_AUDIO_VERSION {
        let sdk_audio_format = if manifest.prepared_audio_version == 0 {
            "маркер SDK не содержит версию формата готового звука".to_owned()
        } else {
            format!(
                "SDK player читает готовый звук формата v{}",
                manifest.prepared_audio_version
            )
        };
        return Err(BuildError::operational(format!(
            "{sdk_audio_format}; rve-build требует формат RVEAUDIO v{PREPARED_AUDIO_VERSION}; обновите SDK"
        )));
    }
    Ok(())
}

/// Имя монитора падений рядом с игроком и сервером в SDK и в release.
pub(crate) fn crash_monitor_filename() -> &'static str {
    if cfg!(windows) {
        "rve-crash-monitor.exe"
    } else {
        "rve-crash-monitor"
    }
}

/// Имя исполняемого файла варианта player или сервера рядом с rve-build и в release-раскладке.
pub(crate) fn player_filename(flavor: PlayerFlavor) -> &'static str {
    match (cfg!(windows), flavor) {
        (true, PlayerFlavor::Distribution(BuildProfile::Release)) => "rve-player.exe",
        (true, PlayerFlavor::Distribution(BuildProfile::Debug)) => "rve-player-debug.exe",
        (true, PlayerFlavor::Server(BuildProfile::Debug)) => "rve-server-debug.exe",
        (true, PlayerFlavor::Dev) => "rve-player-dev.exe",
        (true, PlayerFlavor::Server(BuildProfile::Release)) => "rve-server.exe",
        (false, PlayerFlavor::Distribution(BuildProfile::Release)) => "rve-player",
        (false, PlayerFlavor::Distribution(BuildProfile::Debug)) => "rve-player-debug",
        (false, PlayerFlavor::Server(BuildProfile::Debug)) => "rve-server-debug",
        (false, PlayerFlavor::Dev) => "rve-player-dev",
        (false, PlayerFlavor::Server(BuildProfile::Release)) => "rve-server",
    }
}

fn editor_filename() -> &'static str {
    if cfg!(windows) {
        "rve-editor.exe"
    } else {
        "rve-editor"
    }
}

fn rve_build_filename() -> &'static str {
    if cfg!(windows) {
        "rve-build.exe"
    } else {
        "rve-build"
    }
}

pub(crate) fn current_target() -> String {
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

pub(crate) fn build_sdk(
    output: &Path,
    rust_toolchain: Option<&Path>,
    vulkan_sdk: Option<&Path>,
) -> Result<(), BuildError> {
    if let Some(toolchain) = rust_toolchain {
        validate_toolchain(toolchain)?;
    }
    let output = player::absolute_output_path(output)?;
    player::ensure_output_missing(&output)?;

    let rve_build = player::current_executable_path()?;
    let executable_dir = player::executable_directory(&rve_build)?;
    let dlss_enabled = cfg!(windows) && std::env::var_os("RVE_DLSS_SDK").is_some();
    let location = locate_player_in(
        &executable_dir,
        PlayerFlavor::Distribution(BuildProfile::Release),
        |_| player::build_sdk_player(dlss_enabled),
    )?;
    let checkout = checkout_player_for_sdk(location)?;
    let rve_player = checkout.executable;
    let rve_crash_monitor = checkout.crash_monitor;
    let rve_player_dev = player::build_sdk_binary("rve-player", None, dlss_enabled, false)?;
    let rve_server =
        player::build_sdk_binary("rve-server", Some(BuildProfile::Release), false, true)?;
    let rve_player_debug =
        player::build_sdk_binary("rve-player", Some(BuildProfile::Debug), dlss_enabled, false)?;
    let rve_server_debug =
        player::build_sdk_binary("rve-server", Some(BuildProfile::Debug), false, true)?;
    let rve_editor = player::build_sdk_binary("rve-editor", None, false, false)?;
    let rve_build = player::build_sdk_binary("rve-build", None, false, false)?;

    let output_parent = output.parent().ok_or_else(|| {
        BuildError::input(format!(
            "output должен называть каталог: {}",
            output.display()
        ))
    })?;
    player::create_dir_all(output_parent)?;
    let output_parent = fs::canonicalize(output_parent).map_err(|error| {
        BuildError::operational(format!(
            "не удалось определить каталог output {}: {error}",
            output.display()
        ))
    })?;
    let output_name = output
        .file_name()
        .ok_or_else(|| BuildError::input("output должен иметь имя каталога"))?
        .to_owned();
    let output = player::normalize_build_path(&output_parent.join(output_name))?;
    player::ensure_output_missing(&output)?;

    let staging = TempDir::create(&output_parent, "rve-build-sdk")?;
    let root = player::repo_root()?;
    let docs_directory = sdk_docs_directory(staging.path());
    #[cfg(target_os = "macos")]
    let binary_dir = {
        let contents = staging.path().join("RVE Editor.app/Contents");
        player::create_dir_all(&contents.join("MacOS"))?;
        let plist = platform::info_plist(
            "rve-editor",
            "RVE Editor",
            "editor",
            env!("CARGO_PKG_VERSION"),
        );
        fs::write(contents.join("Info.plist"), plist)
            .map_err(|e| BuildError::operational(e.to_string()))?;
        let engine = contents.join("Resources/Engine");
        player::create_dir_all(&engine)?;
        platform::copy_macos_vulkan_files(
            &platform::find_macos_vulkan_files(vulkan_sdk)?,
            &engine,
        )?;
        contents.join("MacOS")
    };
    #[cfg(not(target_os = "macos"))]
    let binary_dir = {
        let _ = vulkan_sdk;
        staging.path().to_owned()
    };
    assemble_sdk_layout(
        &binary_dir,
        &SdkSources {
            rve_editor: &rve_editor,
            rust_toolchain,
            rve_build: &rve_build,
            rve_player: &rve_player,
            rve_player_dev: &rve_player_dev,
            rve_player_debug: &rve_player_debug,
            rve_server_debug: &rve_server_debug,
            rve_server: &rve_server,
            rve_crash_monitor: &rve_crash_monitor,
            rve_sdk: &root.join("engine/rve-sdk"),
            docs: &root.join("engine-docs"),
            docs_directory: &docs_directory,
            engine_version: env!("CARGO_PKG_VERSION"),
            abi_version: rve_sdk::abi::RVE_SCRIPT_ABI_VERSION,
            target: &current_target(),
            dlss_enabled,
            prebuilt_model_version: PREBUILT_MODEL_VERSION,
            prepared_audio_version: PREPARED_AUDIO_VERSION,
        },
    )?;

    match platform::publish_directory_no_replace(staging.path(), &output) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(BuildError::input(
            format!("output directory already exists: {}", output.display()),
        )),
        Err(error) => Err(BuildError::operational(format!(
            "не удалось опубликовать SDK {}: {error}",
            output.display()
        ))),
    }
}

fn checkout_player_for_sdk(location: PlayerLocation) -> Result<CheckoutPlayer, BuildError> {
    match location {
        PlayerLocation::Checkout(checkout) => Ok(checkout),
        PlayerLocation::Sdk { .. } => Err(BuildError::operational(
            "команда `sdk` доступна только в checkout-режиме rve-build",
        )),
    }
}

struct SdkSources<'a> {
    rve_editor: &'a Path,
    rust_toolchain: Option<&'a Path>,
    rve_build: &'a Path,
    rve_player: &'a Path,
    rve_player_dev: &'a Path,
    rve_player_debug: &'a Path,
    rve_server_debug: &'a Path,
    rve_server: &'a Path,
    rve_crash_monitor: &'a Path,
    rve_sdk: &'a Path,
    docs: &'a Path,
    docs_directory: &'a Path,
    engine_version: &'a str,
    abi_version: u32,
    target: &'a str,
    dlss_enabled: bool,
    prebuilt_model_version: u32,
    prepared_audio_version: u32,
}

/// User documentation lives outside `Contents/MacOS`: codesign treats that folder as nested code.
fn sdk_docs_directory(staging: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        staging.join("RVE Editor.app/Contents/Resources/docs")
    } else {
        staging.join("docs")
    }
}

fn assemble_sdk_layout(staging: &Path, sources: &SdkSources<'_>) -> Result<(), BuildError> {
    if let Some(toolchain) = sources.rust_toolchain {
        validate_toolchain(toolchain)?;
        copy_directory(toolchain, &staging.join("toolchain"))?;
    }
    player::copy_file(sources.rve_editor, &staging.join(editor_filename()))?;
    player::copy_file(sources.rve_build, &staging.join(rve_build_filename()))?;
    player::copy_file(
        sources.rve_player,
        &staging.join(player_filename(PlayerFlavor::Distribution(
            BuildProfile::Release,
        ))),
    )?;
    player::copy_file(
        sources.rve_player_dev,
        &staging.join(player_filename(PlayerFlavor::Dev)),
    )?;
    player::copy_file(
        sources.rve_server,
        &staging.join(player_filename(PlayerFlavor::Server(BuildProfile::Release))),
    )?;
    player::copy_file(
        sources.rve_player_debug,
        &staging.join(player_filename(PlayerFlavor::Distribution(
            BuildProfile::Debug,
        ))),
    )?;
    player::copy_file(
        sources.rve_server_debug,
        &staging.join(player_filename(PlayerFlavor::Server(BuildProfile::Debug))),
    )?;
    player::copy_file(
        sources.rve_crash_monitor,
        &staging.join(crash_monitor_filename()),
    )?;

    let sdk_directory = staging.join("rve-sdk");
    player::create_dir_all(&sdk_directory)?;
    player::copy_file(
        &sources.rve_sdk.join("Cargo.toml"),
        &sdk_directory.join("Cargo.toml"),
    )?;
    copy_directory(&sources.rve_sdk.join("src"), &sdk_directory.join("src"))?;
    copy_directory(sources.docs, sources.docs_directory)?;

    let marker = format!(
        "engine_version = {:?}\nabi_version = {}\ntarget = {:?}\ndlss_enabled = {}\nprebuilt_model_version = {}\nprepared_audio_version = {}\n",
        sources.engine_version,
        sources.abi_version,
        sources.target,
        sources.dlss_enabled,
        sources.prebuilt_model_version,
        sources.prepared_audio_version
    );
    fs::write(staging.join(SDK_MARKER), marker).map_err(|error| {
        BuildError::operational(format!("не удалось записать SDK-маркер: {error}"))
    })
}

fn validate_toolchain(root: &Path) -> Result<(), BuildError> {
    for binary in ["cargo", "rustc"] {
        let path = root
            .join("bin")
            .join(format!("{binary}{}", std::env::consts::EXE_SUFFIX));
        if !path.is_file() {
            return Err(BuildError::input(format!(
                "toolchain missing {}",
                path.display()
            )));
        }
    }
    #[cfg(windows)]
    {
        let target = root
            .join("lib/rustlib")
            .join(format!("{}-pc-windows-gnu", std::env::consts::ARCH));
        if !target.join("bin/rust-lld.exe").is_file() || !target.join("lib/self-contained").is_dir()
        {
            return Err(BuildError::input(
                "Windows SDK requires a GNU toolchain with rust-lld.exe and self-contained libraries",
            ));
        }
    }
    Ok(())
}

/// Copies only changed guest API files so Cargo keeps its incremental cache.
pub(crate) fn sync_guest_sdk(source: &Path, destination: &Path) -> Result<(), BuildError> {
    fn sync(source: &Path, destination: &Path) -> Result<(), BuildError> {
        player::create_dir_all(destination)?;
        for entry in fs::read_dir(source).map_err(|e| BuildError::operational(e.to_string()))? {
            let entry = entry.map_err(|e| BuildError::operational(e.to_string()))?;
            let target = destination.join(entry.file_name());
            if entry.path().is_dir() {
                sync(&entry.path(), &target)?;
            } else {
                let bytes =
                    fs::read(entry.path()).map_err(|e| BuildError::operational(e.to_string()))?;
                if fs::read(&target).ok().as_deref() != Some(bytes.as_slice()) {
                    fs::write(&target, bytes)
                        .map_err(|e| BuildError::operational(e.to_string()))?;
                }
            }
        }
        for entry in
            fs::read_dir(destination).map_err(|e| BuildError::operational(e.to_string()))?
        {
            let entry = entry.map_err(|e| BuildError::operational(e.to_string()))?;
            if !source.join(entry.file_name()).exists() {
                if entry.path().is_dir() {
                    fs::remove_dir_all(entry.path())
                } else {
                    fs::remove_file(entry.path())
                }
                .map_err(|e| BuildError::operational(e.to_string()))?;
            }
        }
        Ok(())
    }
    player::create_dir_all(destination)?;
    let manifest = source.join("Cargo.toml");
    let bytes = fs::read(&manifest)
        .map_err(|e| BuildError::operational(format!("{}: {e}", manifest.display())))?;
    let target = destination.join("Cargo.toml");
    if fs::read(&target).ok().as_deref() != Some(bytes.as_slice()) {
        fs::write(target, bytes).map_err(|e| BuildError::operational(e.to_string()))?;
    }
    sync(&source.join("src"), &destination.join("src"))
}

pub(crate) fn copy_directory(source: &Path, destination: &Path) -> Result<(), BuildError> {
    player::create_dir_all(destination)?;
    let entries = fs::read_dir(source).map_err(|error| {
        BuildError::operational(format!(
            "не удалось прочитать каталог SDK {}: {error}",
            source.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            BuildError::operational(format!(
                "не удалось прочитать запись каталога SDK {}: {error}",
                source.display()
            ))
        })?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if source_path.is_dir() {
            copy_directory(&source_path, &destination_path)?;
        } else {
            player::copy_file(&source_path, &destination_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        CheckoutPlayer, PlayerLocation, SdkManifest, SdkSources, assemble_sdk_layout,
        checkout_player_for_sdk, crash_monitor_filename, current_target, locate_player_in,
        locate_player_in_with_dlss, player_filename,
    };
    use crate::error::BuildError;
    use crate::player::{BuildProfile, PlayerFlavor};
    use crate::temporary::TempDir;
    use engine_assets::PREBUILT_MODEL_VERSION;
    use engine_audio::prepared::PREPARED_AUDIO_VERSION;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn sdk_marker(abi_version: u32, target: &str) -> String {
        format!(
            "engine_version = \"0.1.0\"\nabi_version = {abi_version}\ntarget = \"{target}\"\ndlss_enabled = false\nprebuilt_model_version = {PREBUILT_MODEL_VERSION}\nprepared_audio_version = {PREPARED_AUDIO_VERSION}\n"
        )
    }

    fn player_name() -> &'static str {
        player_filename(PlayerFlavor::Distribution(BuildProfile::Release))
    }

    fn dev_player_name() -> &'static str {
        player_filename(PlayerFlavor::Dev)
    }

    fn server_name() -> &'static str {
        player_filename(PlayerFlavor::Server(BuildProfile::Release))
    }

    fn build_name() -> &'static str {
        if cfg!(windows) {
            "rve-build.exe"
        } else {
            "rve-build"
        }
    }

    fn temp_dir(prefix: &str) -> TempDir {
        TempDir::create(&std::env::temp_dir(), prefix).unwrap()
    }

    #[test]
    fn guest_sync_preserves_unchanged_files_and_updates_and_removes_changed_sources() {
        let temp = temp_dir("guest-sync");
        let source = temp.path().join("source");
        let destination = temp.path().join("guest");
        fs::create_dir_all(source.join("src")).unwrap();
        fs::write(source.join("Cargo.toml"), "manifest").unwrap();
        fs::write(source.join("src/lib.rs"), "first").unwrap();
        super::sync_guest_sdk(&source, &destination).unwrap();
        let file = destination.join("src/lib.rs");
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        super::sync_guest_sdk(&source, &destination).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), modified);
        fs::write(source.join("src/lib.rs"), "second").unwrap();
        fs::write(destination.join("src/obsolete.rs"), "obsolete").unwrap();
        super::sync_guest_sdk(&source, &destination).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "second");
        assert!(!destination.join("src/obsolete.rs").exists());
    }

    /// Checkout-локатор в тестах: монитор лежит рядом с игроком.
    fn checkout_at(executable: &Path) -> Result<CheckoutPlayer, BuildError> {
        Ok(CheckoutPlayer {
            executable: executable.to_owned(),
            crash_monitor: executable.with_file_name(crash_monitor_filename()),
        })
    }

    #[test]
    fn debug_lookup_never_substitutes_release_or_play_templates() {
        let root = temp_dir("rve-sdk-debug");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();
        for name in [player_name(), dev_player_name(), server_name()] {
            fs::write(root.path().join(name), b"legacy runtime").unwrap();
        }
        for flavor in [
            PlayerFlavor::Distribution(BuildProfile::Debug),
            PlayerFlavor::Server(BuildProfile::Debug),
        ] {
            let error = locate_player_in(root.path(), flavor, |_| panic!("unexpected checkout"))
                .unwrap_err();
            assert!(error.to_string().contains("Debug-шаблон"));
            let path = root.path().join(player_filename(flavor));
            fs::write(&path, b"debug runtime").unwrap();
            let found =
                locate_player_in(root.path(), flavor, |_| panic!("unexpected checkout")).unwrap();
            assert!(matches!(found, PlayerLocation::Sdk { executable, .. } if executable == path));
        }
    }

    #[test]
    fn sdk_without_crash_monitor_is_located_with_none() {
        let root = temp_dir("rve-sdk-no-monitor");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();
        let executable = root.path().join(player_name());
        fs::write(&executable, b"prebuilt player").unwrap();

        let found = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap();
        assert!(matches!(
            found,
            PlayerLocation::Sdk {
                crash_monitor: None,
                ..
            }
        ));

        let monitor = root.path().join(crash_monitor_filename());
        fs::write(&monitor, b"monitor").unwrap();
        let found = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap();
        assert!(matches!(
            found,
            PlayerLocation::Sdk { crash_monitor: Some(ref path), .. } if *path == monitor
        ));
    }

    #[test]
    fn marker_absence_selects_checkout_and_calls_injected_locator() {
        let root = temp_dir("rve-sdk-no-marker");
        let checkout_player = PathBuf::from("checkout/rve-player");
        let found = locate_player_in(root.path(), PlayerFlavor::Dev, |flavor| {
            assert_eq!(flavor, PlayerFlavor::Dev);
            checkout_at(&checkout_player)
        })
        .unwrap();
        assert!(matches!(
            found,
            PlayerLocation::Checkout(ref checkout) if checkout.executable == checkout_player
        ));
    }

    #[test]
    fn checkout_failure_hints_that_the_sdk_marker_may_be_missing() {
        let root = temp_dir("rve-sdk-checkout-error");
        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| Err(BuildError::operational("checkout unavailable")),
        )
        .unwrap_err();

        assert_eq!(error.exit_code(), 1);
        assert!(error.to_string().contains("rve-sdk.toml"));
        assert!(error.to_string().contains("маркер потерян"));
    }

    #[test]
    fn marker_selects_the_sdk_player_without_calling_checkout_locator() {
        let root = temp_dir("rve-sdk-marker");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();
        let executable = root.path().join(player_name());
        fs::write(&executable, b"prebuilt player").unwrap();

        let found = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap();
        assert!(matches!(
            found,
            PlayerLocation::Sdk { executable: path, manifest, .. }
                if path == executable
                    && manifest.engine_version == "0.1.0"
                    && manifest.prebuilt_model_version == PREBUILT_MODEL_VERSION
                    && manifest.prepared_audio_version == PREPARED_AUDIO_VERSION
        ));
    }

    #[test]
    fn sdk_location_selects_the_requested_dev_player() {
        let root = temp_dir("rve-sdk-dev-player");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();
        let executable = root.path().join(dev_player_name());
        fs::write(&executable, b"dev player").unwrap();

        let found = locate_player_in(root.path(), PlayerFlavor::Dev, |_| {
            panic!("checkout must not be used")
        })
        .unwrap();
        assert!(
            matches!(found, PlayerLocation::Sdk { executable: path, .. } if path == executable)
        );
    }

    #[test]
    fn old_sdk_marker_is_accepted_for_dev_run_but_rejected_for_distribution_build() {
        let root = temp_dir("rve-sdk-old-model-format");
        fs::write(
            root.path().join("rve-sdk.toml"),
            format!(
                "engine_version = \"0.1.0\"\nabi_version = {}\ntarget = {:?}\ndlss_enabled = false\n",
                rve_sdk::abi::RVE_SCRIPT_ABI_VERSION,
                current_target()
            ),
        )
        .unwrap();
        fs::write(root.path().join(dev_player_name()), b"dev player").unwrap();
        fs::write(root.path().join(player_name()), b"release player").unwrap();

        let dev = locate_player_in(root.path(), PlayerFlavor::Dev, |_| {
            panic!("checkout must not be used")
        })
        .unwrap();
        assert!(matches!(
            dev,
            PlayerLocation::Sdk { manifest, .. } if manifest.prebuilt_model_version == 0
        ));

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("не содержит версию формата готовой модели"));
        assert!(message.contains(&format!(
            "rve-build требует формат v{PREBUILT_MODEL_VERSION}"
        )));
        assert!(message.contains("обновите SDK"));
    }

    #[test]
    fn sdk_marker_rejects_a_different_prebuilt_model_version_for_build() {
        let root = temp_dir("rve-sdk-wrong-model-format");
        let marker = sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()).replace(
            &format!("prebuilt_model_version = {PREBUILT_MODEL_VERSION}"),
            &format!("prebuilt_model_version = {}", PREBUILT_MODEL_VERSION + 1),
        );
        fs::write(root.path().join("rve-sdk.toml"), marker).unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&format!(
            "SDK player читает готовые модели формата v{}",
            PREBUILT_MODEL_VERSION + 1
        )));
        assert!(message.contains(&format!(
            "rve-build требует формат v{PREBUILT_MODEL_VERSION}"
        )));
        assert!(message.contains("обновите SDK"));
    }

    #[test]
    fn sdk_marker_rejects_a_different_prepared_audio_version_for_build() {
        let root = temp_dir("rve-sdk-wrong-audio-format");
        let marker = sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()).replace(
            &format!("prepared_audio_version = {PREPARED_AUDIO_VERSION}"),
            &format!("prepared_audio_version = {}", PREPARED_AUDIO_VERSION + 1),
        );
        fs::write(root.path().join("rve-sdk.toml"), marker).unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains(&format!(
            "SDK player читает готовый звук формата v{}",
            PREPARED_AUDIO_VERSION + 1
        )));
        assert!(message.contains(&format!(
            "rve-build требует формат RVEAUDIO v{PREPARED_AUDIO_VERSION}"
        )));
        assert!(message.contains("обновите SDK"));
    }

    #[test]
    fn sdk_marker_without_prepared_audio_version_is_rejected_for_distribution_build() {
        let root = temp_dir("rve-sdk-missing-audio-format");
        let marker = sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()).replace(
            &format!("prepared_audio_version = {PREPARED_AUDIO_VERSION}\n"),
            "",
        );
        fs::write(root.path().join("rve-sdk.toml"), marker).unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("не содержит версию формата готового звука")
        );
        assert!(
            error
                .to_string()
                .contains(&format!("RVEAUDIO v{PREPARED_AUDIO_VERSION}"))
        );
    }

    #[test]
    fn sdk_location_selects_the_server_and_asks_to_rebuild_an_sdk_without_it() {
        let root = temp_dir("rve-sdk-server");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();
        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Server(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("повторно соберите SDK"),
            "{error}"
        );

        let executable = root
            .path()
            .join(player_filename(PlayerFlavor::Server(BuildProfile::Release)));
        fs::write(&executable, b"server").unwrap();
        let found = locate_player_in(
            root.path(),
            PlayerFlavor::Server(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap();
        assert!(
            matches!(found, PlayerLocation::Sdk { executable: path, .. } if path == executable)
        );
    }

    #[test]
    fn sdk_without_dlss_cannot_satisfy_a_dlss_project() {
        let root = temp_dir("rve-sdk-no-dlss");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();

        let error = locate_player_in_with_dlss(root.path(), PlayerFlavor::Dev, true, |_| {
            panic!("checkout must not be used for an SDK")
        })
        .unwrap_err();

        assert_eq!(error.exit_code(), 1);
        assert!(error.to_string().contains("SDK player собран без DLSS"));
    }

    #[test]
    fn sdk_command_is_rejected_when_the_current_player_location_is_sdk_mode() {
        let error = checkout_player_for_sdk(PlayerLocation::Sdk {
            executable: PathBuf::from("sdk/rve-player"),
            crash_monitor: None,
            manifest: SdkManifest {
                engine_version: "0.1.0".to_owned(),
                abi_version: rve_sdk::abi::RVE_SCRIPT_ABI_VERSION,
                target: current_target(),
                dlss_enabled: false,
                prebuilt_model_version: PREBUILT_MODEL_VERSION,
                prepared_audio_version: PREPARED_AUDIO_VERSION,
            },
        })
        .unwrap_err();

        assert_eq!(error.exit_code(), 1);
        assert!(error.to_string().contains("checkout-режиме"));
    }

    #[test]
    fn sdk_marker_without_a_player_is_an_operational_error_with_a_hint() {
        let root = temp_dir("rve-sdk-missing-player");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, &current_target()),
        )
        .unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert!(error.to_string().contains("rve-player"));
        assert!(error.to_string().contains("rve-build sdk"));
    }

    #[test]
    fn sdk_marker_rejects_a_different_abi_version() {
        let root = temp_dir("rve-sdk-wrong-abi");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION + 1, &current_target()),
        )
        .unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("ABI version"));
    }

    #[test]
    fn sdk_marker_rejects_pre_current_abi_versions() {
        for abi_version in
            rve_sdk::abi::RVE_SCRIPT_ABI_MIN_VERSION..rve_sdk::abi::RVE_SCRIPT_ABI_VERSION
        {
            let root = temp_dir("rve-sdk-legacy-abi");
            fs::write(
                root.path().join("rve-sdk.toml"),
                sdk_marker(abi_version, &current_target()),
            )
            .unwrap();

            let error = locate_player_in(
                root.path(),
                PlayerFlavor::Distribution(BuildProfile::Release),
                |_| panic!("checkout must not be used"),
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("ABI version {abi_version}"))
            );
            assert!(error.to_string().contains(&format!(
                "ожидаемой версией {}",
                rve_sdk::abi::RVE_SCRIPT_ABI_VERSION
            )));
        }
    }

    #[test]
    fn sdk_marker_rejects_a_different_target() {
        let root = temp_dir("rve-sdk-wrong-target");
        fs::write(
            root.path().join("rve-sdk.toml"),
            sdk_marker(rve_sdk::abi::RVE_SCRIPT_ABI_VERSION, "other-unknown"),
        )
        .unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("target"));
    }

    #[test]
    fn sdk_marker_rejects_invalid_toml() {
        let root = temp_dir("rve-sdk-invalid-toml");
        fs::write(root.path().join("rve-sdk.toml"), "abi_version = [\n").unwrap();

        let error = locate_player_in(
            root.path(),
            PlayerFlavor::Distribution(BuildProfile::Release),
            |_| panic!("checkout must not be used"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("SDK-маркер"));
    }

    #[test]
    fn sdk_layout_copies_editor_toolchain_players_and_guest_api() {
        let root = temp_dir("rve-sdk-layout");
        let source = root.path().join("source");
        let staging = root.path().join("staging");
        let sdk_source = source.join("rve-sdk");
        fs::create_dir_all(sdk_source.join("src/nested")).unwrap();
        fs::create_dir_all(sdk_source.join("target")).unwrap();
        fs::write(source.join("rve-build"), b"build binary").unwrap();
        fs::write(source.join("rve-player"), b"player binary").unwrap();
        fs::write(source.join("rve-player-dev"), b"dev player binary").unwrap();
        fs::write(source.join("rve-server"), b"server binary").unwrap();
        fs::write(source.join(crash_monitor_filename()), b"monitor binary").unwrap();
        fs::write(
            sdk_source.join("Cargo.toml"),
            b"[package]\nname = \"rve-sdk\"\n",
        )
        .unwrap();
        fs::write(sdk_source.join("src/lib.rs"), b"pub fn api() {}\n").unwrap();
        fs::write(
            sdk_source.join("src/nested/api.rs"),
            b"pub fn nested() {}\n",
        )
        .unwrap();
        fs::write(sdk_source.join("target/ignored"), b"not packaged").unwrap();
        let docs_source = source.join("engine-docs");
        fs::create_dir_all(docs_source.join("scripting/lua")).unwrap();
        fs::write(docs_source.join("README.md"), b"# Docs\n").unwrap();
        fs::write(docs_source.join("scripting/lua/README.md"), b"# Lua\n").unwrap();
        fs::create_dir(&staging).unwrap();
        let docs_directory = super::sdk_docs_directory(&staging);

        let toolchain = source.join("toolchain");
        fs::create_dir_all(toolchain.join("bin")).unwrap();
        assert!(super::validate_toolchain(&toolchain).is_err());
        fs::write(
            toolchain.join(format!("bin/cargo{}", std::env::consts::EXE_SUFFIX)),
            b"cargo",
        )
        .unwrap();
        assert!(super::validate_toolchain(&toolchain).is_err());
        fs::write(
            toolchain.join(format!("bin/rustc{}", std::env::consts::EXE_SUFFIX)),
            b"rustc",
        )
        .unwrap();
        #[cfg(windows)]
        {
            assert!(super::validate_toolchain(&toolchain).is_err());
            let target = toolchain
                .join("lib/rustlib")
                .join(format!("{}-pc-windows-gnu", std::env::consts::ARCH));
            fs::create_dir_all(target.join("bin")).unwrap();
            fs::create_dir_all(target.join("lib/self-contained")).unwrap();
            fs::write(target.join("bin/rust-lld.exe"), b"lld").unwrap();
        }
        super::validate_toolchain(&toolchain).unwrap();
        let rve_editor = source.join("rve-editor");
        fs::write(&rve_editor, b"editor binary").unwrap();
        let rve_build = source.join("rve-build");
        let rve_player = source.join("rve-player");
        let rve_player_dev = source.join("rve-player-dev");
        let rve_player_debug = source.join("rve-player-debug");
        let rve_server_debug = source.join("rve-server-debug");
        fs::write(&rve_player_debug, b"debug runtime").unwrap();
        fs::write(&rve_server_debug, b"debug server").unwrap();
        let rve_server = source.join("rve-server");
        let rve_crash_monitor = source.join(crash_monitor_filename());
        let target = current_target();
        assemble_sdk_layout(
            &staging,
            &SdkSources {
                rve_editor: &rve_editor,
                rust_toolchain: Some(&toolchain),
                rve_build: &rve_build,
                rve_player: &rve_player,
                rve_player_dev: &rve_player_dev,
                rve_player_debug: &rve_player_debug,
                rve_server_debug: &rve_server_debug,
                rve_server: &rve_server,
                rve_crash_monitor: &rve_crash_monitor,
                rve_sdk: &sdk_source,
                docs: &docs_source,
                docs_directory: &docs_directory,
                engine_version: "0.1.0-test",
                abi_version: 42,
                target: &target,
                dlss_enabled: true,
                prebuilt_model_version: PREBUILT_MODEL_VERSION,
                prepared_audio_version: PREPARED_AUDIO_VERSION,
            },
        )
        .unwrap();

        assert_eq!(
            fs::read(staging.join(build_name())).unwrap(),
            b"build binary"
        );
        assert_eq!(
            fs::read(staging.join(player_name())).unwrap(),
            b"player binary"
        );
        assert_eq!(
            fs::read(staging.join(dev_player_name())).unwrap(),
            b"dev player binary"
        );
        for (flavor, bytes) in [
            (
                PlayerFlavor::Distribution(BuildProfile::Debug),
                b"debug runtime".as_slice(),
            ),
            (
                PlayerFlavor::Server(BuildProfile::Debug),
                b"debug server".as_slice(),
            ),
        ] {
            assert_eq!(
                fs::read(staging.join(player_filename(flavor))).unwrap(),
                bytes
            );
        }
        assert_eq!(
            fs::read(staging.join(server_name())).unwrap(),
            b"server binary"
        );
        assert_eq!(
            fs::read(staging.join(crash_monitor_filename())).unwrap(),
            b"monitor binary"
        );
        assert_eq!(
            fs::read(staging.join("rve-sdk/Cargo.toml")).unwrap(),
            b"[package]\nname = \"rve-sdk\"\n"
        );
        assert_eq!(
            fs::read(staging.join("rve-sdk/src/nested/api.rs")).unwrap(),
            b"pub fn nested() {}\n"
        );
        assert_eq!(
            fs::read(staging.join(super::editor_filename())).unwrap(),
            b"editor binary"
        );
        assert_eq!(
            fs::read(staging.join(format!(
                "toolchain/bin/rustc{}",
                std::env::consts::EXE_SUFFIX
            )))
            .unwrap(),
            b"rustc"
        );
        assert!(!staging.join("rve-sdk/target").exists());
        let expected_docs = if cfg!(target_os = "macos") {
            staging.join("RVE Editor.app/Contents/Resources/docs")
        } else {
            staging.join("docs")
        };
        assert_eq!(docs_directory, expected_docs);
        assert_eq!(
            fs::read(expected_docs.join("README.md")).unwrap(),
            b"# Docs\n"
        );
        assert_eq!(
            fs::read(expected_docs.join("scripting/lua/README.md")).unwrap(),
            b"# Lua\n"
        );
        let marker = fs::read_to_string(staging.join("rve-sdk.toml")).unwrap();
        assert!(marker.contains("engine_version = \"0.1.0-test\""));
        assert!(marker.contains("abi_version = 42"));
        assert!(marker.contains(&format!("target = \"{target}\"")));
        assert!(marker.contains("dlss_enabled = true"));
        assert!(marker.contains(&format!(
            "prebuilt_model_version = {PREBUILT_MODEL_VERSION}"
        )));
        assert!(marker.contains(&format!(
            "prepared_audio_version = {PREPARED_AUDIO_VERSION}"
        )));
    }
}
