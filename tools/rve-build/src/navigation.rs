use crate::acoustics::atomic_replace_file;
use crate::error::BuildError;
use crate::models::ModelPreparationMode;
use crate::project::require_asset_file;
use crate::project::snapshot::Revision;
use engine_files::VirtualPath;
use engine_nav::{BakeError, NavFormatError};
use engine_nav_scene::{NavInputs, NavSceneError, TerrainReadError, TerrainSource};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const NAV_CACHE_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Готовит `.rvenav` для сцен с секцией `[navigation]`: берёт актуальный файл рядом со сценой или
/// из кеша, иначе запекает заново.
pub(crate) struct NavigationPreparer {
    cache_dir: PathBuf,
    mode: ModelPreparationMode,
    implicit_paths: BTreeSet<VirtualPath>,
    files: BTreeMap<VirtualPath, PathBuf>,
}

impl NavigationPreparer {
    pub(crate) fn new(project_dir: &Path, mode: ModelPreparationMode) -> Self {
        Self {
            cache_dir: navigation_cache_dir(project_dir),
            mode,
            implicit_paths: BTreeSet::new(),
            files: BTreeMap::new(),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.mode != ModelPreparationMode::Direct
    }

    pub(crate) fn prepare(
        &mut self,
        scene_path: &VirtualPath,
        inputs: NavInputs<'_>,
        hash: [u8; 32],
        source: &dyn TerrainSource,
        assets_dir: &Path,
    ) -> Result<(VirtualPath, Option<Revision>), BuildError> {
        let sidecar = engine_nav_scene::sidecar_path(Path::new(scene_path.as_str()))
            .ok_or_else(|| BuildError::input(format!("неверный путь сцены /{scene_path}")))?;
        let sidecar = VirtualPath::parse(&sidecar.to_string_lossy())
            .map_err(|error| BuildError::input(format!("неверный sidecar сцены: {error}")))?;
        self.implicit_paths.insert(sidecar.clone());
        match fs::symlink_metadata(assets_dir.join(sidecar.as_str())) {
            Ok(_) => {
                let file = require_asset_file(assets_dir, &sidecar)?;
                if let Some(revision) = current_revision(&file, hash)? {
                    self.files.insert(sidecar.clone(), file);
                    return Ok((sidecar, Some(revision)));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(BuildError::operational(format!("/{sidecar}: {e}"))),
        }
        let hex = blake3::Hash::from_bytes(hash).to_hex().to_string();
        let cache_file = self
            .cache_dir
            .join(&hex[..2])
            .join(format!("{hex}.{}", engine_nav_scene::NAV_EXTENSION));
        let revision = match current_revision(&cache_file, hash)? {
            Some(revision) => revision,
            None if self.mode != ModelPreparationMode::Build => return Ok((sidecar, None)),
            None => write_cache(&cache_file, hash, |output| {
                engine_nav_scene::bake_streamed(
                    inputs.world,
                    inputs.models,
                    source,
                    hash,
                    output,
                    &|| false,
                )
                .map_err(|error| {
                    let message = format!("навигационная сетка сцены /{scene_path}: {error}");
                    match error {
                        NavSceneError::Bake(BakeError::Write(kind)) => {
                            cache_error(&cache_file, kind.into())
                        }
                        NavSceneError::Terrain {
                            error: TerrainReadError::Io(_),
                            ..
                        } => BuildError::operational(message),
                        _ => BuildError::input(message),
                    }
                })?;
                Ok(())
            })?,
        };
        self.files.insert(sidecar.clone(), cache_file);
        Ok((sidecar, Some(revision)))
    }

    pub(crate) fn is_implicit_path(&self, path: &VirtualPath) -> bool {
        self.implicit_paths.contains(path)
    }

    pub(crate) fn file_for(&self, path: &VirtualPath) -> Option<&Path> {
        self.files.get(path).map(PathBuf::as_path)
    }
}

pub(crate) fn navigation_cache_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".rve").join("nav-cache")
}

/// Файл существует, цел и запечён по тем же входам. Проверка читает его частями.
fn current_revision(path: &Path, hash: [u8; 32]) -> Result<Option<Revision>, BuildError> {
    let unreadable = |error: io::Error| {
        BuildError::operational(format!(
            "не удалось прочитать навигационную сетку {}: {error}",
            path.display()
        ))
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(error)),
    };
    match engine_nav::verify_nav_revision(&mut BufReader::new(file), hash, &|| false) {
        Ok(current) => Ok(current.map(|(len, hash)| Revision { len, hash })),
        Err(NavFormatError::Io(kind)) => Err(unreadable(kind.into())),
        // Прежняя версия или повреждение: файл запекается заново.
        Err(_) => Ok(None),
    }
}

fn cache_error(path: &Path, error: io::Error) -> BuildError {
    BuildError::operational(format!(
        "не удалось записать кеш навигации {}: {error}",
        path.display()
    ))
}

/// Публикует файл кеша только целиком: `write` пишет во временный файл рядом с ним.
fn write_cache(
    path: &Path,
    hash: [u8; 32],
    write: impl FnOnce(&mut BufWriter<File>) -> Result<(), BuildError>,
) -> Result<Revision, BuildError> {
    let failed = |error| cache_error(path, error);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let temp = path.with_file_name(format!(
        ".{}.tmp-{}-{}",
        path.file_stem().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let file = File::create_new(&temp).map_err(failed)?;
    let result = (|| {
        let mut output = BufWriter::new(file);
        write(&mut output)?;
        output.flush().map_err(failed)?;
        drop(output);
        let revision = current_revision(&temp, hash)?.ok_or_else(|| {
            BuildError::operational(format!(
                "проверка временного файла навигации {} не пройдена",
                temp.display()
            ))
        })?;
        atomic_replace_file(&temp, path).map_err(failed)?;
        Ok(revision)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::archives::build_project_archives;
    use crate::project::{
        Owner, model_geometry, prepare_project_for_build, prepare_project_for_check,
        prepare_project_for_server_build, prepare_project_traced,
    };
    use crate::temporary::TempDir;
    use engine_assets::Assets;
    use engine_files::VirtualPath;
    use engine_nav_scene::NavInputs;
    use engine_pak::{Archive, BuildCompression};
    use engine_scene::{SceneDocument, World};
    use std::fs;
    use std::path::{Path, PathBuf};

    const SCENE: &str = "[navigation]\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"floor\"\n[objects.collider]\nshape = \"box\"\nhalf_extents = [4.0, 0.5, 4.0]\n";
    const CUBE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../editor/templates/new_project/Assets/models/cube.fbx"
    );

    fn project(root: &Path, scene: &str) {
        fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        fs::write(root.join("Assets/scenes/main.rvescene"), scene).unwrap();
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
    }

    fn sidecar() -> VirtualPath {
        VirtualPath::parse("/scenes/main.rvenav").unwrap()
    }

    fn cached_files(root: &Path) -> Vec<PathBuf> {
        let Ok(shards) = fs::read_dir(super::navigation_cache_dir(root)) else {
            return Vec::new();
        };
        shards
            .flat_map(|shard| fs::read_dir(shard.unwrap().path()).unwrap())
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    #[test]
    fn build_bakes_the_mesh_into_the_scene_archive_of_the_game_and_the_server() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-nav").unwrap();
        project(root.path(), SCENE);
        for (name, build) in [
            ("game", prepare_project_for_build(root.path()).unwrap()),
            (
                "server",
                prepare_project_for_server_build(root.path()).unwrap(),
            ),
        ] {
            assert_eq!(build.assignments[&sidecar()], "scene-main", "{name}");
            let packed = root.path().join(name);
            build_project_archives(&build, &packed, BuildCompression::default(), None).unwrap();
            let archive = Archive::open_file(packed.join("scene-main.rvepak")).unwrap();
            let graph = engine_nav_scene::load(&archive.read_all(&sidecar()).unwrap(), None)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert!(
                graph
                    .find_path([-2.0, 0.5, 0.0].into(), [2.0, 0.5, 0.0].into())
                    .is_ok()
            );
        }
        assert_eq!(cached_files(root.path()).len(), 1);
    }

    #[test]
    fn check_reports_the_sidecar_without_baking() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-nav-check").unwrap();
        project(root.path(), SCENE);
        let build = prepare_project_for_check(root.path()).unwrap();
        assert!(!build.files.contains_key(&sidecar()));
        let (_, trace) = prepare_project_traced(root.path()).unwrap();
        let scene = VirtualPath::parse("/scenes/main.rvescene").unwrap();
        assert!(
            trace
                .edges_from(&Owner::Scene(0), &scene)
                .iter()
                .any(|edge| edge.to == sidecar())
        );
        assert!(!root.path().join(".rve/nav-cache").exists());
    }

    #[test]
    fn a_current_sidecar_is_packed_and_a_stale_or_corrupt_one_is_baked_again() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-nav-stale").unwrap();
        project(root.path(), SCENE);
        let file = root.path().join("Assets/scenes/main.rvenav");
        let baked = prepare_project_for_build(root.path()).unwrap().files[&sidecar()].clone();
        let bytes = fs::read(&baked).unwrap();

        fs::write(&file, &bytes).unwrap();
        fs::remove_dir_all(root.path().join(".rve/nav-cache")).unwrap();
        let current = prepare_project_for_build(root.path()).unwrap();
        assert!(current.files[&sidecar()].ends_with("scenes/main.rvenav"));
        assert!(cached_files(root.path()).is_empty());

        // Прежняя версия формата, повреждённая плитка и усечённый файл запекаются в кеш.
        let mut old = bytes.clone();
        old[8..12].copy_from_slice(&1u32.to_le_bytes());
        let mut damaged = bytes.clone();
        damaged[240] ^= 1;
        for broken in [&old[..], &damaged, &bytes[..bytes.len() - 1], b"corrupt"] {
            fs::write(&file, broken).unwrap();
            let rebuilt = prepare_project_for_build(root.path()).unwrap();
            assert_eq!(fs::read(&rebuilt.files[&sidecar()]).unwrap(), bytes);
            assert_eq!(fs::read(&file).unwrap(), broken);
        }

        // Повторная сборка берёт готовый кеш, а повреждённый кеш запекает заново.
        let [cached] = &cached_files(root.path())[..] else {
            panic!("one cached mesh is expected");
        };
        let written = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
        let before = written(cached);
        prepare_project_for_build(root.path()).unwrap();
        assert_eq!(written(cached), before);
        fs::write(cached, &damaged).unwrap();
        prepare_project_for_build(root.path()).unwrap();
        assert_eq!(fs::read(cached).unwrap(), bytes);
        assert_eq!(cached_files(root.path()), std::slice::from_ref(cached));

        fs::write(&file, &bytes).unwrap();
        let moved = SCENE.replace("half_extents = [4.0", "half_extents = [6.0");
        project(root.path(), &moved);
        let rebuilt = prepare_project_for_build(root.path()).unwrap();
        assert_ne!(fs::read(&rebuilt.files[&sidecar()]).unwrap(), bytes);
        // Файл проекта сборка не переписывает.
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }

    #[test]
    fn scenes_without_the_section_get_no_mesh_and_an_exceeded_budget_is_an_input_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-nav-errors").unwrap();
        project(root.path(), &SCENE.replace("[navigation]\n", ""));
        let build = prepare_project_for_build(root.path()).unwrap();
        assert!(!build.assignments.contains_key(&sidecar()));

        project(
            root.path(),
            &SCENE.replace(
                "half_extents = [4.0, 0.5, 4.0]",
                "half_extents = [4.0, 10000.0, 4.0]",
            ),
        );
        let error = prepare_project_for_build(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("/scenes/main.rvescene"),
            "{error}"
        );
        assert!(cached_files(root.path()).is_empty());
    }

    #[test]
    fn fbx_and_the_prepared_model_have_the_same_input_hash() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-nav-model").unwrap();
        let assets = Assets::new(root.path());
        let fbx = fs::read(CUBE).unwrap();
        let prepared = assets.convert_model_from_bytes("/cube.fbx", &fbx).unwrap();
        let world = World::from_document(
            &SceneDocument::parse(
                "nav",
                "[navigation]\n[[assets]]\npath = \"/cube.fbx\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"floor\"\n[objects.mesh_renderer]\nmodel = \"/cube.fbx\"\n[objects.collider]\nshape = \"triangle_mesh\"\n",
            )
            .unwrap(),
        )
        .unwrap();
        let hash = |bytes: &[u8]| {
            fs::write(root.path().join("cube.fbx"), bytes).unwrap();
            let model = assets.load_model("/cube.fbx").unwrap();
            let models = [model_geometry("cube.fbx", &model)];
            engine_nav_scene::input_hash(NavInputs {
                world: &world,
                models: &models,
                terrain: &|_| None,
            })
            .unwrap()
        };
        assert_eq!(hash(&fbx), hash(&prepared));
    }

    #[test]
    fn verified_sidecar_and_cache_skip_chunk_reads_but_an_oversized_pruned_entry_is_baked_again() {
        use super::{ModelPreparationMode, NavigationPreparer, TerrainReadError, TerrainSource};
        use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc, TerrainLayer};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Source {
            desc: TerrainDesc,
            reads: AtomicUsize,
            error: Option<TerrainReadError>,
        }
        impl TerrainSource for Source {
            fn description(&self, _: &str) -> Option<&TerrainDesc> {
                Some(&self.desc)
            }
            fn read(&self, _: &str, c: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
                self.reads.fetch_add(1, Ordering::Relaxed);
                if let Some(error) = &self.error {
                    return Err(error.clone());
                }
                Ok(TerrainChunk::new(c, 0).unwrap())
            }
        }
        let root = TempDir::create(&std::env::temp_dir(), "rve-nav-prune").unwrap();
        let text = "[navigation]\ncell_size=1.0\n[[assets]]\npath='/ground.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='g'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\n";
        project(root.path(), text);
        let scene = VirtualPath::parse("scenes/main.rvescene").unwrap();
        let world = World::from_document(&SceneDocument::parse("main", text).unwrap()).unwrap();
        let inputs = NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| None,
        };
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Soil", "/ground.png")]);
        desc.cell_size = 0.25;
        desc.chunks.push(ChunkCoord::new(0, 0));
        let mut source = Source {
            desc,
            reads: AtomicUsize::new(0),
            error: None,
        };
        let prepare = |source: &Source, mode, hash| {
            let mut nav = NavigationPreparer::new(root.path(), mode);
            let (path, revision) =
                nav.prepare(&scene, inputs, hash, source, &root.path().join("Assets"))?;
            Ok::<_, crate::error::BuildError>((
                nav.file_for(&path).map(Path::to_path_buf),
                revision,
            ))
        };
        let hash = [5; 32];
        let mode = ModelPreparationMode::Build;
        let (cached, revision) = prepare(&source, mode, hash).unwrap();
        let cached = cached.unwrap();
        let bytes = fs::read(&cached).unwrap();
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert_eq!(
            prepare(&source, mode, hash).unwrap(),
            (Some(cached.clone()), revision)
        );
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        let budget = bytes.len() as u64 - 1;
        crate::models::prune_navigation_cache(root.path(), budget).unwrap();
        assert!(!cached.exists());
        assert_eq!(
            prepare(&source, ModelPreparationMode::ReadOnly, hash).unwrap(),
            (None, None)
        );
        assert_eq!(source.reads.load(Ordering::Relaxed), 1);
        assert_eq!(
            prepare(&source, mode, hash).unwrap(),
            (Some(cached.clone()), revision)
        );
        assert_eq!(source.reads.load(Ordering::Relaxed), 2);
        assert_eq!(fs::read(&cached).unwrap(), bytes);
        let file = root.path().join("Assets/scenes/main.rvenav");
        fs::write(&file, &bytes).unwrap();
        crate::models::prune_navigation_cache(root.path(), budget).unwrap();
        let (sidecar, actual) = prepare(&source, mode, hash).unwrap();
        assert_eq!(actual, revision);
        assert_eq!(
            fs::canonicalize(sidecar.unwrap()).unwrap(),
            fs::canonicalize(&file).unwrap()
        );
        assert_eq!(source.reads.load(Ordering::Relaxed), 2);
        assert!(!cached.exists());
        for (error, code) in [
            (TerrainReadError::Io("reader".into()), 1),
            (TerrainReadError::Input("changed".into()), 2),
        ] {
            source.error = Some(error);
            let error = prepare(&source, mode, [8; 32]).unwrap_err();
            assert_eq!(error.exit_code(), code);
            assert!(
                error.to_string().contains("ground.rveterrain")
                    && error.to_string().contains("(0, 0)"),
                "{error}"
            );
            assert!(cached_files(root.path()).is_empty());
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }

    #[test]
    fn publishing_invalid_navigation_never_replaces_a_good_cache_record() {
        use std::io::Write;
        let root = TempDir::create(&std::env::temp_dir(), "rve-nav-atomic").unwrap();
        project(root.path(), SCENE);
        let build = prepare_project_for_build(root.path()).unwrap();
        let file = &build.files[&sidecar()];
        let original = fs::read(file).unwrap();
        let header = engine_nav::NavHeader::parse(&original).unwrap();
        let error = super::write_cache(file, header.input_hash, |out| {
            out.write_all(&original[..engine_nav::NavHeader::SIZE])
                .unwrap();
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert_eq!(fs::read(file).unwrap(), original);
        assert_eq!(cached_files(&build.project_dir), std::slice::from_ref(file));
    }
}
