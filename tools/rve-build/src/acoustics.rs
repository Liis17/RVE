use crate::error::BuildError;
use engine_audio::{
    AcousticBakeCancellation, AcousticBakeInputs, AcousticBakeSettings, BakedAcoustics,
    acoustic_bake_sidecar_path, bake_acoustics, baked_acoustics_file_is_current,
    snapshot_acoustic_bake_inputs, validate_steam_audio_library,
};
use engine_files::VirtualPath;
use engine_project::{
    AudioSettings, STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME, STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME,
};
use engine_scene::{AcousticMaterialAsset, World};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AcousticPreparationMode {
    Direct,
    Check,
    Build,
    ServerOnly,
}

pub(crate) trait AcousticBakeBackend: Send + Sync {
    fn validate_library(&self, library: &Path) -> Result<(), String>;
    fn bake(&self, library: &Path, inputs: &AcousticBakeInputs) -> Result<BakedAcoustics, String>;
}

#[derive(Default)]
pub(crate) struct SteamAudioBakeBackend;

impl AcousticBakeBackend for SteamAudioBakeBackend {
    fn validate_library(&self, library: &Path) -> Result<(), String> {
        validate_steam_audio_library(library)
    }

    fn bake(&self, library: &Path, inputs: &AcousticBakeInputs) -> Result<BakedAcoustics, String> {
        bake_acoustics(library, inputs, &AcousticBakeCancellation::new(), |_| {})
    }
}

pub(crate) struct AcousticPreparer {
    project_dir: PathBuf,
    mode: AcousticPreparationMode,
    library: Option<PathBuf>,
    backend: Arc<dyn AcousticBakeBackend>,
    implicit_paths: BTreeSet<VirtualPath>,
    files: BTreeMap<VirtualPath, PathBuf>,
}

impl AcousticPreparer {
    pub(crate) fn new(
        project_dir: &Path,
        settings: &AudioSettings,
        mode: AcousticPreparationMode,
        backend: Arc<dyn AcousticBakeBackend>,
    ) -> Result<Self, BuildError> {
        let configured = settings
            .steam_audio_library_path(project_dir)
            .map_err(BuildError::input)?;
        let library = if mode == AcousticPreparationMode::ServerOnly {
            None
        } else {
            configured
        };
        Ok(Self {
            project_dir: project_dir.to_owned(),
            mode,
            library,
            backend,
            implicit_paths: BTreeSet::new(),
            files: BTreeMap::new(),
        })
    }

    pub(crate) fn library_path(&self) -> Option<&Path> {
        self.library.as_deref()
    }

    pub(crate) fn needs_scene_snapshot(&self) -> bool {
        matches!(
            self.mode,
            AcousticPreparationMode::Check | AcousticPreparationMode::Build
        )
    }

    pub(crate) fn should_ignore_asset(&self, path: &VirtualPath) -> bool {
        self.mode == AcousticPreparationMode::ServerOnly
            && (extension_is(path, "rveacoustic") || extension_is(path, "rveacoustics"))
    }

    pub(crate) fn prepare_scene(
        &mut self,
        scene_path: &VirtualPath,
        world: &World,
        settings: &AudioSettings,
        mut load_material: impl FnMut(&str) -> Result<AcousticMaterialAsset, String>,
        assets_dir: &Path,
    ) -> Result<Option<VirtualPath>, BuildError> {
        if matches!(
            self.mode,
            AcousticPreparationMode::Direct | AcousticPreparationMode::ServerOnly
        ) {
            return Ok(None);
        }

        let inputs = snapshot_acoustic_bake_inputs(
            world,
            AcousticBakeSettings {
                acoustic_group_margin: settings
                    .acoustic_group_margin
                    .unwrap_or(engine_audio::DEFAULT_ACOUSTIC_GROUP_MARGIN),
            },
            |path| load_material(path),
        )
        .map_err(|error| BuildError::input(format!("сцена /{scene_path}: {error}")))?;

        if inputs.probes.is_empty() {
            if !inputs.shapes.is_empty() && self.library.is_none() {
                eprintln!(
                    "предупреждение: сцена /{scene_path} содержит acoustic_shape без acoustic_probes и Steam Audio; акустические формы игнорируются"
                );
            }
            return Ok(None);
        }

        let library = self.library.as_deref().ok_or_else(|| {
            BuildError::input(format!(
                "сцена /{scene_path} содержит acoustic_probes, но библиотека Steam Audio 4.8.1 для платформы сборки не настроена; задайте [audio].steam_audio_windows или [audio].steam_audio_macos с путём к библиотеке из SDK 4.8.1"
            ))
        })?;
        self.backend
            .validate_library(library)
            .map_err(|error| invalid_library_error(library, &error))?;
        let sidecar = acoustic_bake_sidecar_path(Path::new(scene_path.as_str()))
            .ok_or_else(|| BuildError::input(format!("неверный путь сцены /{scene_path}")))?;
        let sidecar = VirtualPath::parse(&sidecar.to_string_lossy())
            .map_err(|error| BuildError::input(format!("неверный sidecar сцены: {error}")))?;
        self.implicit_paths.insert(sidecar.clone());

        let input_hash = inputs.input_hash();
        if let Some(path) = current_sidecar(assets_dir, &sidecar, input_hash)? {
            self.files.insert(sidecar.clone(), path);
            return Ok(Some(sidecar));
        }

        if let Some(cache_file) = self.cached_bake(&sidecar, input_hash)? {
            self.files.insert(sidecar.clone(), cache_file);
            return Ok(Some(sidecar));
        }

        if self.mode == AcousticPreparationMode::Build {
            let baked = self.backend.bake(library, &inputs).map_err(|error| {
                BuildError::input(format!(
                    "не удалось запечь акустику сцены /{scene_path}: {error}"
                ))
            })?;
            if baked.input_hash() != &input_hash {
                return Err(BuildError::operational(
                    "Steam Audio backend returned baked data for different inputs",
                ));
            }
            let bytes = baked
                .encode()
                .map_err(|error| BuildError::input(format!("ошибка .rveacoustics: {error}")))?;
            let cache_file = self.write_cache(input_hash, &bytes)?;
            self.files.insert(sidecar.clone(), cache_file);
        }

        Ok(Some(sidecar))
    }

    pub(crate) fn is_implicit_path(&self, path: &VirtualPath) -> bool {
        self.implicit_paths.contains(path)
    }

    pub(crate) fn file_for(&self, path: &VirtualPath) -> Option<&Path> {
        self.files.get(path).map(PathBuf::as_path)
    }

    fn cache_file(&self, input_hash: [u8; 32]) -> PathBuf {
        let hex = blake3::Hash::from_bytes(input_hash).to_hex().to_string();
        self.project_dir
            .join(".rve/acoustics-cache")
            .join(&hex[..2])
            .join(format!("{hex}.rveacoustics"))
    }

    fn cached_bake(
        &self,
        sidecar: &VirtualPath,
        input_hash: [u8; 32],
    ) -> Result<Option<PathBuf>, BuildError> {
        let path = self.cache_file(input_hash);
        match baked_acoustics_file_is_current(&path, input_hash) {
            Ok(current) => Ok(current.then_some(path)),
            Err(error) => Err(BuildError::operational(format!(
                "не удалось прочитать кеш акустики /{sidecar}: {error}"
            ))),
        }
    }

    fn write_cache(&self, input_hash: [u8; 32], bytes: &[u8]) -> Result<PathBuf, BuildError> {
        let path = self.cache_file(input_hash);
        let parent = path.parent().ok_or_else(|| {
            BuildError::operational("acoustic bake cache path has no parent directory")
        })?;
        fs::create_dir_all(parent).map_err(|error| {
            BuildError::operational(format!(
                "не удалось создать кеш акустики {}: {error}",
                parent.display()
            ))
        })?;
        let temp = parent.join(format!(
            ".{}.tmp-{}-{}",
            path.file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("bake"),
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            publish_cache_file(&temp, &path, input_hash, || {})
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&temp);
            return Err(BuildError::operational(format!(
                "не удалось записать кеш акустики {}: {error}",
                path.display()
            )));
        }
        let _ = fs::remove_file(&temp);
        Ok(path)
    }
}

fn publish_cache_file(
    temp: &Path,
    path: &Path,
    input_hash: [u8; 32],
    before_publish: impl FnOnce(),
) -> io::Result<()> {
    before_publish();
    if baked_acoustics_file_is_current(path, input_hash)? {
        return Ok(());
    }
    match atomic_replace_file(temp, path) {
        Ok(()) => Ok(()),
        Err(_error) if baked_acoustics_file_is_current(path, input_hash)? => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(not(windows))]
pub(crate) fn atomic_replace_file(temp: &Path, path: &Path) -> io::Result<()> {
    fs::rename(temp, path)
}

#[cfg(windows)]
pub(crate) fn atomic_replace_file(temp: &Path, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let temp = temp
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let path = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        MoveFileExW(
            temp.as_ptr(),
            path.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn invalid_library_error(path: &Path, error: &str) -> BuildError {
    BuildError::input(format!(
        "библиотека Steam Audio {} недействительна: {error}; требуется официальная библиотека Steam Audio 4.8.1 для платформы сборки",
        path.display()
    ))
}

fn current_sidecar(
    assets_dir: &Path,
    path: &VirtualPath,
    input_hash: [u8; 32],
) -> Result<Option<PathBuf>, BuildError> {
    let file = assets_dir.join(path.as_str());
    match fs::symlink_metadata(&file) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(BuildError::input(format!(
                "ресурс /{path} должен быть обычным файлом без symlink"
            )))
        }
        Ok(_) => {
            let canonical_file = require_sidecar_file(assets_dir, path)?;
            match baked_acoustics_file_is_current(&canonical_file, input_hash) {
                Ok(current) => Ok(current.then_some(canonical_file)),
                Err(error) => Err(BuildError::operational(format!(
                    "не удалось прочитать запечённую акустику /{path}: {error}"
                ))),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BuildError::operational(format!(
            "не удалось проверить запечённую акустику /{path}: {error}"
        ))),
    }
}

pub(crate) fn require_sidecar_file(
    assets_dir: &Path,
    path: &VirtualPath,
) -> Result<PathBuf, BuildError> {
    let file = assets_dir.join(path.as_str());
    let metadata = fs::symlink_metadata(&file)
        .map_err(|error| BuildError::input(format!("ресурс /{path}: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(BuildError::input(format!(
            "ресурс /{path} должен быть обычным файлом без symlink"
        )));
    }
    let canonical_root = fs::canonicalize(assets_dir).map_err(|error| {
        BuildError::operational(format!("не удалось определить каталог Assets: {error}"))
    })?;
    let canonical_file = fs::canonicalize(&file)
        .map_err(|error| BuildError::operational(format!("/{}: {error}", path)))?;
    if !canonical_file.starts_with(canonical_root) {
        return Err(BuildError::input(format!(
            "ресурс /{path} выходит за пределы Assets"
        )));
    }
    Ok(canonical_file)
}

fn extension_is(path: &VirtualPath, extension: &str) -> bool {
    Path::new(path.as_str())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|found| found.eq_ignore_ascii_case(extension))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(crate) enum ReleasePlatform {
    Windows,
    MacOs,
}

pub(crate) fn release_library_path(resources_dir: &Path, platform: ReleasePlatform) -> PathBuf {
    let filename = match platform {
        ReleasePlatform::Windows => STEAM_AUDIO_WINDOWS_LIBRARY_FILE_NAME,
        ReleasePlatform::MacOs => STEAM_AUDIO_MACOS_LIBRARY_FILE_NAME,
    };
    resources_dir.join("Engine").join(filename)
}

pub(crate) fn current_release_platform() -> Option<ReleasePlatform> {
    #[cfg(windows)]
    {
        return Some(ReleasePlatform::Windows);
    }
    #[cfg(target_os = "macos")]
    {
        return Some(ReleasePlatform::MacOs);
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(test)]
mod tests {
    use super::{
        AcousticBakeBackend, ReleasePlatform, publish_cache_file, release_library_path,
        validate_steam_audio_library,
    };
    use crate::archives::build_project_archives;
    use crate::project::{
        Owner, prepare_project_for_build_with_backend, prepare_project_for_check,
        prepare_project_for_server_build, prepare_project_traced_with_backend,
    };
    use crate::temporary::TempDir;
    use engine_audio::{AcousticBakeInputs, AcousticBakeStateKey, BakedAcoustics, BakedProbeBatch};
    use engine_files::VirtualPath;
    use engine_pak::{Archive, BuildCompression};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    const PROBE_SCENE: &str = "[[assets]]\npath = \"/materials/wall.rveacoustic\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"wall\"\n[objects.transform]\nposition = [0.0, -1.5, 0.0]\n[objects.acoustic_shape]\nhalf_extents = [4.0, 0.1, 4.0]\nmaterial = \"/materials/wall.rveacoustic\"\n[[objects]]\nid = \"probes\"\n[objects.acoustic_probes]\nhalf_extents = [1.0, 1.0, 1.0]\nspacing = 1.0\nheight = 1.0\n";
    const SHAPE_SCENE: &str = "[[assets]]\npath = \"/materials/wall.rveacoustic\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"wall\"\n[objects.acoustic_shape]\nhalf_extents = [4.0, 0.5, 4.0]\nmaterial = \"/materials/wall.rveacoustic\"\n";
    const PLAIN_SCENE: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    struct TestBackend {
        bake_calls: AtomicUsize,
        validation_error: Option<&'static str>,
    }

    impl TestBackend {
        fn valid() -> Arc<Self> {
            Arc::new(Self {
                bake_calls: AtomicUsize::new(0),
                validation_error: None,
            })
        }
    }

    impl AcousticBakeBackend for TestBackend {
        fn validate_library(&self, _library: &Path) -> Result<(), String> {
            self.validation_error
                .map_or(Ok(()), |error| Err(error.to_owned()))
        }

        fn bake(
            &self,
            _library: &Path,
            inputs: &AcousticBakeInputs,
        ) -> Result<BakedAcoustics, String> {
            self.bake_calls.fetch_add(1, Ordering::SeqCst);
            BakedAcoustics::new(
                inputs.input_hash(),
                vec![BakedProbeBatch {
                    state_key: AcousticBakeStateKey::from_bytes([7; 32]),
                    origin: [0; 3],
                    data: vec![1, 2, 3],
                }],
            )
        }
    }

    fn library_setting() -> (&'static str, &'static str) {
        #[cfg(windows)]
        {
            return ("steam_audio_windows", "vendor/phonon.dll");
        }
        #[cfg(target_os = "macos")]
        {
            return ("steam_audio_macos", "vendor/libphonon.dylib");
        }
        #[allow(unreachable_code)]
        ("steam_audio_windows", "vendor/phonon.dll")
    }

    fn create_project(root: &Path, scene: &str, with_library: bool) -> PathBuf {
        let assets = root.join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("materials")).unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        fs::write(assets.join("scenes/main.rvescene"), scene).unwrap();
        fs::write(
            assets.join("materials/wall.rveacoustic"),
            "preset = \"brick\"\n",
        )
        .unwrap();
        let audio = if with_library {
            let (setting, path) = library_setting();
            let library = root.join(path);
            fs::create_dir_all(library.parent().unwrap()).unwrap();
            fs::write(&library, b"test Steam Audio library").unwrap();
            format!("[audio]\n{setting} = {path:?}\n")
        } else {
            String::new()
        };
        fs::write(
            root.join("project.rveproject"),
            format!(
                "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n{audio}"
            ),
        )
        .unwrap();
        root.to_path_buf()
    }

    fn scene_path(path: &str) -> VirtualPath {
        VirtualPath::parse(path).unwrap()
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn navigation_rechecks_the_scene_and_nested_prefabs_before_baking() {
        // Library validation runs after expansion but before the navigation pass.
        struct ReplaceAfterExpansion(PathBuf);
        impl AcousticBakeBackend for ReplaceAfterExpansion {
            fn validate_library(&self, _: &Path) -> Result<(), String> {
                let text = fs::read_to_string(&self.0).unwrap();
                assert!(text.starts_with("# A"));
                fs::write(&self.0, text.replacen("# A", "# B", 1)).unwrap();
                Ok(())
            }

            fn bake(
                &self,
                library: &Path,
                inputs: &AcousticBakeInputs,
            ) -> Result<BakedAcoustics, String> {
                TestBackend::valid().bake(library, inputs)
            }
        }

        let scene = format!(
            "# A\n[navigation]\n{PROBE_SCENE}[[assets]]\npath='/room.rveprefab'\n[[instances]]\nid='room'\nprefab='/room.rveprefab'\n"
        );
        for name in ["scenes/main.rvescene", "room.rveprefab", "floor.rveprefab"] {
            for check in [true, false] {
                let dir = TempDir::create(&std::env::temp_dir(), "rve-build-nav-reload").unwrap();
                let root = dir.path();
                create_project(root, &scene, true);
                let assets = root.join("Assets");
                fs::write(assets.join("room.rveprefab"),
                    "# A\n[[assets]]\npath='/floor.rveprefab'\n[[objects]]\nid='room'\n[[instances]]\nid='floor'\nparent='room'\nprefab='/floor.rveprefab'\n").unwrap();
                fs::write(assets.join("floor.rveprefab"),
                    "# A\n[[objects]]\nid='floor'\n[objects.collider]\nshape='box'\nhalf_extents=[4.0,0.5,4.0]\n").unwrap();
                let backend = Arc::new(ReplaceAfterExpansion(assets.join(name)));
                let error = if check {
                    prepare_project_traced_with_backend(root, backend).unwrap_err()
                } else {
                    prepare_project_for_build_with_backend(root, backend).unwrap_err()
                };
                assert_eq!(error.exit_code(), 2);
                assert!(
                    error.to_string().contains(name) && error.to_string().contains("изменился"),
                    "{name}: {error}"
                );
                assert!(!crate::navigation::navigation_cache_dir(root).exists());
                if check {
                    assert!(!root.join(".rve").exists());
                }
            }
        }
    }

    #[test]
    fn build_packs_acoustic_material_and_generated_sidecar_and_explain_has_both_edges() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-package").unwrap();
        create_project(root.path(), PROBE_SCENE, true);
        let backend = TestBackend::valid();
        let project = prepare_project_for_build_with_backend(root.path(), backend.clone()).unwrap();
        let material = scene_path("/materials/wall.rveacoustic");
        let sidecar = scene_path("/scenes/main.rveacoustics");
        assert_eq!(backend.bake_calls.load(Ordering::SeqCst), 1);
        assert_eq!(project.assignments[&material], "scene-main");
        assert_eq!(project.assignments[&sidecar], "scene-main");

        let archives = root.path().join("packed");
        build_project_archives(&project, &archives, BuildCompression::default(), None).unwrap();
        let scene_archive = Archive::open_file(archives.join("scene-main.rvepak")).unwrap();
        assert!(scene_archive.read_all(&material).is_ok());
        assert!(scene_archive.read_all(&sidecar).is_ok());

        let backend = TestBackend::valid();
        let (project, trace) = prepare_project_traced_with_backend(root.path(), backend).unwrap();
        assert!(project.assignments.contains_key(&material));
        assert!(project.assignments.contains_key(&sidecar));
        let root_scene = scene_path("/scenes/main.rvescene");
        let edges = trace.edges_from(&Owner::Scene(0), &root_scene);
        assert!(edges.iter().any(|edge| {
            edge.to == material
                && matches!(&edge.kind, crate::trace::EdgeKind::Dependency(label) if label.contains("acoustic_shape.material"))
        }));
        assert!(edges.iter().any(|edge| {
            edge.to == sidecar
                && matches!(&edge.kind, crate::trace::EdgeKind::Dependency(label) if label.contains("запечённая акустика"))
        }));
    }

    #[test]
    fn acoustic_bake_cache_avoids_a_second_backend_call() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-cache").unwrap();
        create_project(root.path(), PROBE_SCENE, true);
        let backend = TestBackend::valid();

        let project = prepare_project_for_build_with_backend(root.path(), backend.clone()).unwrap();
        prepare_project_for_build_with_backend(root.path(), backend.clone()).unwrap();

        assert_eq!(backend.bake_calls.load(Ordering::SeqCst), 1);
        assert!(root.path().join(".rve/acoustics-cache").is_dir());

        let sidecar = scene_path("/scenes/main.rveacoustics");
        fs::copy(
            project.files.get(&sidecar).unwrap(),
            root.path().join("Assets/scenes/main.rveacoustics"),
        )
        .unwrap();
        let fresh_sidecar_backend = TestBackend::valid();
        prepare_project_for_build_with_backend(root.path(), fresh_sidecar_backend.clone()).unwrap();
        assert_eq!(fresh_sidecar_backend.bake_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn old_damaged_and_stale_files_are_baked_again_without_changing_the_sources() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-old").unwrap();
        create_project(root.path(), PROBE_SCENE, true);
        let backend = TestBackend::valid();
        let calls = || backend.bake_calls.load(Ordering::SeqCst);
        let build =
            || prepare_project_for_build_with_backend(root.path(), backend.clone()).unwrap();
        let path = scene_path("/scenes/main.rveacoustics");
        let cache = build().files[&path].clone();
        assert_eq!(calls(), 1);
        let good = fs::read(&cache).unwrap();
        let mut old = good.clone();
        old[8..12].copy_from_slice(&1_u32.to_le_bytes());
        let mut damaged = good.clone();
        *damaged.last_mut().unwrap() ^= 1;

        // An obsolete file beside the scene stays as it is; the build takes the cached bake.
        let sidecar = root.path().join("Assets/scenes/main.rveacoustics");
        fs::write(&sidecar, &old).unwrap();
        assert_eq!(build().files[&path], cache);
        assert_eq!(calls(), 1);
        assert_eq!(fs::read(&sidecar).unwrap(), old);

        // An unusable cache is replaced, and the next build changes nothing.
        for (index, bytes) in [&old[..], &damaged[..], &good[..good.len() / 2], &[][..]]
            .into_iter()
            .enumerate()
        {
            fs::write(&cache, bytes).unwrap();
            build();
            assert_eq!(calls(), index + 2);
            assert_eq!(fs::read(&cache).unwrap(), good);
            build();
            assert_eq!(calls(), index + 2);
        }
        assert_eq!(fs::read(&sidecar).unwrap(), old);
        let left = fs::read_dir(cache.parent().unwrap()).unwrap().count();
        assert_eq!(left, 1, "temporary files are removed");

        // A moved wall needs another bake.
        let scene = root.path().join("Assets/scenes/main.rvescene");
        fs::write(&scene, PROBE_SCENE.replace("-1.5", "-1.51")).unwrap();
        assert_ne!(build().files[&path], cache);
        assert_eq!(calls(), 6);
    }

    #[test]
    fn cache_publish_keeps_an_existing_result_available_to_a_competing_writer() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-publish").unwrap();
        let input_hash = [11; 32];
        let bytes = BakedAcoustics::new(
            input_hash,
            vec![BakedProbeBatch {
                state_key: AcousticBakeStateKey::from_bytes([7; 32]),
                origin: [0; 3],
                data: vec![1, 2, 3],
            }],
        )
        .unwrap()
        .encode()
        .unwrap();
        let path = root.path().join("cache.rveacoustics");
        let first_temp = root.path().join("first.tmp");
        let second_temp = root.path().join("second.tmp");
        fs::write(&path, &bytes).unwrap();
        fs::write(&first_temp, &bytes).unwrap();
        fs::write(&second_temp, &bytes).unwrap();

        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_path = path.clone();
        let first_publisher = thread::spawn(move || {
            publish_cache_file(&first_temp, &first_path, input_hash, || {
                ready_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });

        ready_rx.recv().unwrap();
        let available = fs::read(&path).expect("published cache remains available");
        assert!(BakedAcoustics::decode(&available, input_hash).is_ok());
        publish_cache_file(&second_temp, &path, input_hash, || {})
            .expect("a competing writer accepts an already published valid result");
        release_tx.send(()).unwrap();
        first_publisher
            .join()
            .unwrap()
            .expect("both cache publishers complete");

        let final_bytes = fs::read(path).unwrap();
        assert!(BakedAcoustics::decode(&final_bytes, input_hash).is_ok());
    }

    #[test]
    fn probes_without_a_configured_library_are_a_code_two_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-no-library").unwrap();
        create_project(root.path(), PROBE_SCENE, false);

        let error = prepare_project_for_check(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("Steam Audio 4.8.1"));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn library_with_a_wrong_hash_is_a_code_two_error() {
        let root =
            TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-wrong-library").unwrap();
        create_project(root.path(), PROBE_SCENE, true);

        for result in [
            prepare_project_for_check(root.path()),
            crate::project::prepare_project_for_build(root.path()),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error.exit_code(), 2);
            assert!(error.to_string().contains("SHA-256"));
        }
    }

    #[test]
    fn shapes_without_probes_and_without_a_library_are_ignored() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-no-probes").unwrap();
        create_project(root.path(), SHAPE_SCENE, false);

        let project = prepare_project_for_build_with_backend(root.path(), TestBackend::valid())
            .expect("acoustic shapes without probes do not require Steam Audio");
        assert!(
            !project
                .assignments
                .contains_key(&scene_path("/scenes/main.rveacoustics"))
        );
        assert!(
            project
                .assignments
                .contains_key(&scene_path("/materials/wall.rveacoustic"))
        );
    }

    #[test]
    fn server_only_build_skips_acoustic_files_and_library_validation() {
        let root =
            TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-server-only").unwrap();
        create_project(root.path(), PROBE_SCENE, false);

        let project = prepare_project_for_server_build(root.path())
            .expect("server-only package does not need Steam Audio");
        assert!(project.steam_audio_library.is_none());
        assert!(
            !project
                .assignments
                .contains_key(&scene_path("/scenes/main.rveacoustics"))
        );
        assert!(
            !project
                .assignments
                .contains_key(&scene_path("/materials/wall.rveacoustic"))
        );
    }

    #[test]
    fn server_only_ignores_explicit_archives_for_acoustic_assets() {
        let root =
            TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-server-archive").unwrap();
        let scene = PROBE_SCENE.replace(
            "[[assets]]\npath = \"/materials/wall.rveacoustic\"",
            "[[assets]]\npath = \"/materials/wall.rveacoustic\"\narchive = \"audio\"",
        );
        create_project(root.path(), &scene, false);

        let prefab = root.path().join("Assets/prefabs/acoustic.rveprefab");
        fs::create_dir_all(prefab.parent().unwrap()).unwrap();
        fs::write(
            &prefab,
            "[[assets]]\npath = \"/materials/prefab.rveacoustic\"\narchive = \"prefab-audio\"\n[[objects]]\nid = \"prop\"\n",
        )
        .unwrap();
        fs::write(
            root.path().join("prefabs.rveprefabs"),
            "[[prefabs]]\npath = \"/prefabs/acoustic.rveprefab\"\nmax_instances = 3\n",
        )
        .unwrap();
        fs::write(
            root.path().join("Assets/materials/prefab.rveacoustic"),
            "preset = \"brick\"\n",
        )
        .unwrap();

        let project = prepare_project_for_server_build(root.path())
            .expect("server-only build skips explicitly archived acoustic resources");
        for path in [
            "/materials/wall.rveacoustic",
            "/materials/prefab.rveacoustic",
        ] {
            let path = scene_path(path);
            assert!(!project.files.contains_key(&path));
            assert!(!project.assignments.contains_key(&path));
        }
        assert!(
            !project
                .archives
                .iter()
                .any(|archive| { archive == "audio" || archive == "prefab-audio" })
        );

        fs::remove_file(root.path().join("Assets/materials/wall.rveacoustic")).unwrap();
        fs::remove_file(root.path().join("Assets/materials/prefab.rveacoustic")).unwrap();
        prepare_project_for_server_build(root.path())
            .expect("missing acoustic resources are skipped by server-only builds");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn steam_audio_library_symlink_outside_the_project_is_rejected() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-symlink").unwrap();
        let project_root = root.path().join("project");
        create_project(&project_root, PLAIN_SCENE, false);
        let external = root.path().join("outside.dll");
        fs::write(&external, b"external").unwrap();
        let (setting, relative) = library_setting();
        let library = project_root.join(relative);
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&external, &library).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external, &library).unwrap();
        fs::write(
            project_root.join("project.rveproject"),
            format!(
                "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n[audio]\n{setting} = {relative:?}\n"
            ),
        )
        .unwrap();

        let error = crate::project::prepare_project(&project_root).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("outside the project"));
    }

    #[test]
    fn release_library_paths_match_the_player_runtime_layout() {
        assert_eq!(
            release_library_path(Path::new("release"), ReleasePlatform::Windows),
            PathBuf::from("release/Engine/phonon.dll")
        );
        assert_eq!(
            release_library_path(
                Path::new("Game.app/Contents/Resources"),
                ReleasePlatform::MacOs
            ),
            PathBuf::from("Game.app/Contents/Resources/Engine/libphonon.dylib")
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn production_library_validation_rejects_test_bytes_without_loading_them() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-hash").unwrap();
        let path = root.path().join("phonon.dll");
        fs::write(&path, b"not Steam Audio").unwrap();

        let error = validate_steam_audio_library(&path).unwrap_err();
        assert!(error.contains("SHA-256"));
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn rve_build_bakes_a_probe_scene_with_the_official_library() {
        let source = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .map(PathBuf::from)
            .expect("set RVE_STEAM_AUDIO_LIB to official Steam Audio 4.8.1");
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-acoustic-real-bake").unwrap();
        let project_root = root.path().join("project");
        create_project(&project_root, PROBE_SCENE, false);
        let (setting, relative) = library_setting();
        let library = project_root.join(relative);
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::copy(source, &library).unwrap();
        let settings = fs::read_to_string(project_root.join("project.rveproject")).unwrap();
        fs::write(
            project_root.join("project.rveproject"),
            format!("{settings}[audio]\n{setting} = {relative:?}\n"),
        )
        .unwrap();

        let project = crate::project::prepare_project_for_build(&project_root).unwrap();
        let sidecar = scene_path("/scenes/main.rveacoustics");
        let cache_file = project
            .files
            .get(&sidecar)
            .expect("build generated an acoustic sidecar");
        assert!(cache_file.starts_with(project_root.join(".rve/acoustics-cache")));
        let sidecar_size = fs::metadata(cache_file).unwrap().len();
        assert!(sidecar_size > 0);

        let second_project = crate::project::prepare_project_for_build(&project_root).unwrap();
        assert_eq!(second_project.files.get(&sidecar), Some(cache_file));
        eprintln!(
            "Steam Audio sidecar: {sidecar_size} bytes; second build reused cache file {}",
            cache_file.display()
        );
    }
}
