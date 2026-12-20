#[cfg(windows)]
use engine_files::strip_windows_verbatim_prefix;
#[cfg(target_os = "macos")]
use engine_project::STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME;
#[cfg(windows)]
use engine_project::STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME;
use engine_project::{AudioSettings, PREFAB_CATALOG_FILE_NAME, PREFAB_CATALOG_RELEASE_PATH};
use engine_resources::SourceMode;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) fn normalize_layout_path(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        let absolute = std::path::absolute(path)?;
        strip_windows_verbatim_prefix(&absolute)
    }
    #[cfg(not(windows))]
    {
        std::fs::canonicalize(path)
    }
}

pub(crate) fn normalize_scripts_path(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    #[cfg(windows)]
    {
        strip_windows_verbatim_prefix(&absolute)
    }
    #[cfg(not(windows))]
    {
        match std::fs::canonicalize(&absolute) {
            Ok(path) => Ok(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(absolute),
            Err(error) => Err(error),
        }
    }
}

/// Returns the directory holding release `Engine/` and `Assets/`.
///
/// On macOS a player inside `<Name>.app/Contents/MacOS` reads them from
/// `Contents/Resources`; otherwise they sit next to the executable.
pub(crate) fn release_root(exe_dir: &Path) -> PathBuf {
    if cfg!(target_os = "macos")
        && let Some(resources) = app_bundle_resources(exe_dir)
    {
        return resources;
    }
    exe_dir.to_owned()
}

/// Корень release-раскладки для `rve-server`. На macOS сервер лежит рядом с `.app`, а не внутри него,
/// поэтому без `Engine` рядом берётся ресурсы единственного `*.app` в том же каталоге. Иначе — каталог
/// исполняемого файла, как у игры.
pub(crate) fn server_release_root(exe_dir: &Path) -> PathBuf {
    if !cfg!(target_os = "macos") || exe_dir.join("Engine").is_dir() {
        return exe_dir.to_owned();
    }
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return exe_dir.to_owned();
    };
    let mut bundles = entries.filter_map(Result::ok).filter_map(|entry| {
        let path = entry.path();
        let resources = path.join("Contents").join("Resources");
        let is_bundle = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));
        (is_bundle && resources.join("Engine").is_dir()).then_some(resources)
    });
    match (bundles.next(), bundles.next()) {
        (Some(resources), None) => resources,
        _ => exe_dir.to_owned(),
    }
}

fn app_bundle_resources(exe_dir: &Path) -> Option<PathBuf> {
    let contents = exe_dir.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = exe_dir.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"));
    is_bundle.then(|| contents.join("Resources"))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ProjectSettingsLocation {
    File(PathBuf),
    Resource(&'static str),
}

/// Где лежит список тяжёлых префабов: файл проекта в dev или ресурс `base` в release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PrefabCatalogLocation {
    File(PathBuf),
    Resource(&'static str),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Layout {
    pub bootstrap: PathBuf,
    pub assets: PathBuf,
    pub scripts_library: Option<PathBuf>,
    pub source_mode: SourceMode,
    pub project_settings: ProjectSettingsLocation,
    pub prefab_catalog: PrefabCatalogLocation,
}

impl Layout {
    pub fn release(exe_dir: &Path) -> Self {
        #[cfg(windows)]
        let scripts_library = Some(exe_dir.join("Engine/game_scripts.dll"));
        #[cfg(target_os = "macos")]
        let scripts_library = Some(exe_dir.join("Engine/libgame_scripts.dylib"));
        #[cfg(not(any(windows, target_os = "macos")))]
        let scripts_library = None;
        Self {
            bootstrap: exe_dir.join("Engine/bootstrap.rves"),
            assets: exe_dir.join("Assets"),
            scripts_library,
            source_mode: SourceMode::Registry,
            project_settings: ProjectSettingsLocation::Resource("/rve/project.toml"),
            prefab_catalog: PrefabCatalogLocation::Resource(PREFAB_CATALOG_RELEASE_PATH),
        }
    }

    pub fn dev(project_dir: &Path) -> Self {
        Self {
            bootstrap: project_dir.join("bootstrap.rves"),
            assets: project_dir.join("Assets"),
            scripts_library: None,
            source_mode: SourceMode::Loose,
            project_settings: ProjectSettingsLocation::File(project_dir.join("project.rveproject")),
            prefab_catalog: PrefabCatalogLocation::File(project_dir.join(PREFAB_CATALOG_FILE_NAME)),
        }
    }

    pub fn scripts_library_path(&self, override_path: Option<PathBuf>) -> Option<PathBuf> {
        override_path.or_else(|| {
            self.scripts_library
                .as_ref()
                .filter(|path| path.is_file())
                .cloned()
        })
    }

    pub fn fsr_library_path(&self, configured_path: Option<&str>) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let configured_path = configured_path?;
            let root = self.bootstrap.parent()?;
            if self.source_mode == SourceMode::Registry {
                Some(root.join(Path::new(configured_path).file_name()?))
            } else {
                Some(root.join(configured_path))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = configured_path;
            None
        }
    }

    pub fn dlss_library_path(&self, configured_path: Option<&str>) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let configured_path = configured_path?;
            let root = self.bootstrap.parent()?;
            if self.source_mode == SourceMode::Registry {
                Some(root.join(Path::new(configured_path).file_name()?))
            } else {
                Some(root.join(configured_path))
            }
        }
        #[cfg(not(windows))]
        {
            let _ = configured_path;
            None
        }
    }

    pub fn steam_audio_library_path(
        &self,
        settings: &AudioSettings,
    ) -> Result<Option<PathBuf>, String> {
        let root = self
            .bootstrap
            .parent()
            .ok_or_else(|| "Steam Audio library project root is unavailable".to_owned())?;
        if self.source_mode == SourceMode::Registry {
            #[cfg(windows)]
            return Ok(settings
                .steam_audio_windows
                .as_ref()
                .map(|_| root.join(STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME)));
            #[cfg(target_os = "macos")]
            return Ok(settings
                .steam_audio_macos
                .as_ref()
                .map(|_| root.join(STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME)));
            #[cfg(not(any(windows, target_os = "macos")))]
            return Ok(None);
        }
        settings.steam_audio_library_path(root)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Layout, PrefabCatalogLocation, ProjectSettingsLocation, app_bundle_resources,
        server_release_root,
    };
    use engine_project::AudioSettings;
    use engine_resources::SourceMode;
    use std::path::Path;

    #[test]
    fn server_root_uses_engine_next_to_it_or_the_only_app_bundle() {
        let dir = std::env::temp_dir().join(format!("rve-server-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bundle = dir.join("Game.app/Contents/Resources");
        std::fs::create_dir_all(bundle.join("Engine")).unwrap();
        let expected = if cfg!(target_os = "macos") {
            bundle.clone()
        } else {
            dir.clone()
        };
        assert_eq!(server_release_root(&dir), expected);

        std::fs::create_dir_all(dir.join("Engine")).unwrap();
        assert_eq!(server_release_root(&dir), dir);

        std::fs::remove_dir_all(dir.join("Engine")).unwrap();
        std::fs::create_dir_all(dir.join("Other.app/Contents/Resources/Engine")).unwrap();
        assert_eq!(
            server_release_root(&dir),
            dir,
            "неоднозначные bundle не выбираются"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_layout_is_anchored_to_executable_directory() {
        let layout = Layout::release(Path::new("/opt/game"));
        assert_eq!(
            layout.bootstrap,
            Path::new("/opt/game/Engine/bootstrap.rves")
        );
        assert_eq!(layout.assets, Path::new("/opt/game/Assets"));
        #[cfg(windows)]
        assert_eq!(
            layout.scripts_library,
            Some(Path::new("/opt/game/Engine/game_scripts.dll").into())
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            layout.scripts_library,
            Some(Path::new("/opt/game/Engine/libgame_scripts.dylib").into())
        );
        #[cfg(not(any(windows, target_os = "macos")))]
        assert_eq!(layout.scripts_library, None);
        assert_eq!(layout.source_mode, SourceMode::Registry);
        assert_eq!(
            layout.project_settings,
            ProjectSettingsLocation::Resource("/rve/project.toml")
        );
        assert_eq!(
            layout.prefab_catalog,
            PrefabCatalogLocation::Resource("/rve/prefabs.toml")
        );
    }

    #[test]
    fn steam_audio_library_path_stays_inside_the_project_directory() {
        if !cfg!(any(windows, target_os = "macos")) {
            return;
        }
        let root =
            std::env::temp_dir().join(format!("rve-steam-audio-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let layout = Layout::dev(&root);
        let mut settings = AudioSettings::default();
        if cfg!(windows) {
            settings.steam_audio_windows = Some("vendor/phonon.dll".to_owned());
        } else {
            settings.steam_audio_macos = Some("vendor/libphonon.dylib".to_owned());
        }
        let path = layout
            .steam_audio_library_path(&settings)
            .unwrap()
            .expect("configured library path");
        let expected_name = if cfg!(windows) {
            "vendor/phonon.dll"
        } else {
            "vendor/libphonon.dylib"
        };
        assert_eq!(
            path,
            std::fs::canonicalize(&root).unwrap().join(expected_name)
        );

        if cfg!(windows) {
            settings.steam_audio_windows = Some("../phonon.dll".to_owned());
        } else {
            settings.steam_audio_macos = Some("../libphonon.dylib".to_owned());
        }
        assert!(layout.steam_audio_library_path(&settings).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn release_steam_audio_path_uses_the_platform_filename() {
        let layout = Layout::release(Path::new("/opt/game"));
        let settings = AudioSettings {
            steam_audio_windows: Some("vendor/custom.dll".to_owned()),
            steam_audio_macos: Some("vendor/custom.dylib".to_owned()),
            ..AudioSettings::default()
        };

        #[cfg(windows)]
        assert_eq!(
            layout.steam_audio_library_path(&settings).unwrap(),
            Some(Path::new("/opt/game/Engine/phonon.dll").into())
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            layout.steam_audio_library_path(&settings).unwrap(),
            Some(Path::new("/opt/game/Engine/libphonon.dylib").into())
        );
        #[cfg(not(any(windows, target_os = "macos")))]
        assert_eq!(layout.steam_audio_library_path(&settings).unwrap(), None);
    }

    #[test]
    fn release_steam_audio_path_is_absent_without_the_platform_setting() {
        let layout = Layout::release(Path::new("/opt/game"));
        let mut settings = AudioSettings::default();

        assert_eq!(layout.steam_audio_library_path(&settings).unwrap(), None);

        #[cfg(windows)]
        {
            settings.steam_audio_macos = Some("vendor/libphonon.dylib".to_owned());
            assert_eq!(layout.steam_audio_library_path(&settings).unwrap(), None);
        }
        #[cfg(target_os = "macos")]
        {
            settings.steam_audio_windows = Some("vendor/phonon.dll".to_owned());
            assert_eq!(layout.steam_audio_library_path(&settings).unwrap(), None);
        }
    }

    #[test]
    fn app_bundle_executable_reads_release_files_from_contents_resources() {
        assert_eq!(
            app_bundle_resources(Path::new("/Applications/Demo Game.app/Contents/MacOS")),
            Some(Path::new("/Applications/Demo Game.app/Contents/Resources").into())
        );
        assert_eq!(
            app_bundle_resources(Path::new("/opt/Demo.APP/Contents/MacOS")),
            Some(Path::new("/opt/Demo.APP/Contents/Resources").into())
        );
        for not_bundle in [
            "/opt/game",
            "/opt/game/Contents/MacOS",
            "/opt/Demo.app/MacOS",
            "/opt/Demo.app/Contents",
            "MacOS",
        ] {
            assert_eq!(
                app_bundle_resources(Path::new(not_bundle)),
                None,
                "{not_bundle}"
            );
        }
    }

    #[test]
    fn dev_layout_is_anchored_to_project_and_uses_loose_files() {
        let layout = Layout::dev(Path::new("/tmp/demo"));
        assert_eq!(layout.bootstrap, Path::new("/tmp/demo/bootstrap.rves"));
        assert_eq!(layout.assets, Path::new("/tmp/demo/Assets"));
        assert_eq!(layout.scripts_library, None);
        assert_eq!(layout.source_mode, SourceMode::Loose);
        assert_eq!(
            layout.project_settings,
            ProjectSettingsLocation::File(Path::new("/tmp/demo/project.rveproject").into())
        );
        assert_eq!(
            layout.prefab_catalog,
            PrefabCatalogLocation::File(Path::new("/tmp/demo/prefabs.rveprefabs").into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn fsr_loader_path_uses_project_relative_path_in_dev_and_engine_name_in_release() {
        let dev = Layout::dev(Path::new("C:/projects/demo"));
        assert_eq!(
            dev.fsr_library_path(Some("vendor/amd_fidelityfx_loader_vk.dll")),
            Some(Path::new("C:/projects/demo/vendor/amd_fidelityfx_loader_vk.dll").into())
        );
        let release = Layout::release(Path::new("C:/games/demo"));
        assert_eq!(
            release.fsr_library_path(Some("vendor/amd_fidelityfx_loader_vk.dll")),
            Some(Path::new("C:/games/demo/Engine/amd_fidelityfx_loader_vk.dll").into())
        );
        assert_eq!(release.fsr_library_path(None), None);
    }

    #[cfg(windows)]
    #[test]
    fn dlss_runtime_path_uses_project_relative_path_in_dev_and_engine_name_in_release() {
        let dev = Layout::dev(Path::new("C:/projects/demo"));
        assert_eq!(
            dev.dlss_library_path(Some("vendor/nvngx_dlss.dll")),
            Some(Path::new("C:/projects/demo/vendor/nvngx_dlss.dll").into())
        );
        let release = Layout::release(Path::new("C:/games/demo"));
        assert_eq!(
            release.dlss_library_path(Some("vendor/nvngx_dlss.dll")),
            Some(Path::new("C:/games/demo/Engine/nvngx_dlss.dll").into())
        );
        assert_eq!(release.dlss_library_path(None), None);
    }

    #[test]
    fn explicit_scripts_path_overrides_release_library_and_dev_never_auto_selects_one() {
        let override_path = std::env::temp_dir().join("custom/game-scripts.dll");
        let release = Layout::release(Path::new("/opt/game"));
        assert_eq!(
            release.scripts_library_path(Some(override_path.clone())),
            Some(override_path.clone())
        );
        let dev = Layout::dev(Path::new("/tmp/game"));
        assert_eq!(dev.scripts_library_path(None), None);
        assert_eq!(
            dev.scripts_library_path(Some(override_path.clone())),
            Some(override_path)
        );
    }

    #[test]
    fn release_library_is_selected_only_when_the_file_exists() {
        let root = std::env::temp_dir().join(format!("rve-layout-scripts-{}", std::process::id()));
        let layout = Layout::release(&root);
        let Some(library) = layout.scripts_library.clone() else {
            return;
        };
        assert_eq!(layout.scripts_library_path(None), None);
        std::fs::create_dir_all(library.parent().unwrap()).unwrap();
        std::fs::write(&library, b"test library path").unwrap();
        assert_eq!(layout.scripts_library_path(None), Some(library));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn relative_scripts_path_is_absolute_from_cwd_without_a_file() {
        let relative =
            Path::new(&format!("rve-missing-scripts-{}", std::process::id())).join("game.dll");
        let cwd = std::env::current_dir().unwrap();

        let absolute = super::normalize_scripts_path(&relative).unwrap();

        assert!(absolute.is_absolute());
        assert!(absolute.starts_with(cwd));
        assert!(absolute.ends_with(relative));
    }
}
