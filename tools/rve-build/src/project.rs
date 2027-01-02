pub(crate) mod snapshot;
mod terrain;
use crate::acoustics::{
    AcousticBakeBackend, AcousticPreparationMode, AcousticPreparer, SteamAudioBakeBackend,
};
use crate::audio::{AudioPreparer, source_exceeds_prepared_limit};
use crate::error::BuildError;
use crate::models::{ModelPreparationMode, ModelPreparer};
use crate::navigation::NavigationPreparer;
use crate::temporary::TempDir;
use crate::trace::{ArchiveReason, BuildTrace};
use engine_assets::{AssetError, Assets, Model};
use engine_files::{VirtualPath, strip_windows_verbatim_prefix};
use engine_gui::document::UiDocument;
use engine_gui::strings::StringTable;
use engine_nav_scene::NavInputs;
use engine_physics::{ModelGeometry, ModelMesh};
use engine_project::{
    BootstrapConfig, PREFAB_CATALOG_FILE_NAME, PrefabCatalogFile, ProjectSettings, SplashMedia,
};
use engine_render::{ScreenShaderStage, compile_screen_shader};
use engine_resources::{
    ResourceConfig, ResourceError, ResourceErrorKind, ResourceHandle, ResourceSystem, SourceMode,
};
use engine_scene::audio::AudioSourceComponent;
use engine_scene::audio_zone::AudioZoneComponent;
use engine_scene::{
    AcousticMaterialAsset, CameraSettings, ComponentKind, CubeLut, MaterialAsset, ParamKind,
    PhysicsMaterialSettings, PostProcessSettings, SoundEvent, World,
};
use engine_scene::{
    Expansion, ParamSchema, ParamValue, PrefabTemplate, SceneAsset, SceneDocument, SceneError,
    SceneObject, SceneWarning, ShaderAsset, ShaderPropertyDefault, expand,
};
use engine_script::{ScriptInterruptHandle, ScriptLibrary, lite_properties};
use engine_terrain::TerrainDesc;
use snapshot::{Revision, Snapshot};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use terrain::Terrains;

const LITE_PROPERTIES_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub(crate) struct ProjectBuild {
    pub(crate) snapshot: Snapshot,
    pub(crate) _prepared_lit: Option<Arc<TempDir>>,
    pub(crate) project_dir: PathBuf,
    pub(crate) bootstrap_path: PathBuf,
    pub(crate) settings: ProjectSettings,
    pub(crate) prefabs: PrefabCatalogFile,
    pub(crate) files: BTreeMap<VirtualPath, PathBuf>,
    pub(crate) assignments: BTreeMap<VirtualPath, String>,
    pub(crate) archives: Vec<String>,
    pub(crate) steam_audio_library: Option<PathBuf>,
    #[cfg(windows)]
    pub(crate) icon: Option<VirtualPath>,
    pub(crate) heavy_scripts: Vec<HeavyScriptUse>,
    pub(crate) skipped_character_assets: BTreeSet<VirtualPath>,
    /// Keeps staged ready models alive until `build_project_archives` has consumed them.
    pub(crate) _prepared_model_temp: Option<Arc<TempDir>>,
    /// Keeps staged ready audio files alive until `build_project_archives` has consumed them.
    pub(crate) _prepared_audio_temp: Option<Arc<TempDir>>,
    /// Keeps generated terrain far data alive until `build_project_archives` has consumed it.
    pub(crate) _terrain_far_temp: Option<Arc<TempDir>>,
    pub(crate) model_preparation_mode: ModelPreparationMode,
    /// Предупреждения о точности позиций сцен и префабов, по одному на файл.
    pub(crate) precision_warnings: Vec<String>,
}

/// Heavy-скрипт объекта сцены или префаба.
#[derive(Clone, Debug)]
pub(crate) struct HeavyScriptUse {
    /// Владелец для сообщений: «сцена /…» или «префаб /…».
    pub(crate) owner: String,
    pub(crate) object: String,
    pub(crate) name: String,
    pub(crate) params: BTreeMap<String, ParamValue>,
    /// Objects and declared assets visible to this script instance.
    pub(crate) references: Arc<ScriptReferenceContext>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ScriptReferenceContext {
    pub(crate) objects: Vec<SceneObject>,
    pub(crate) assets: BTreeSet<VirtualPath>,
}

/// Владелец ассета: включённая сцена или тяжёлый префаб из `prefabs.rveprefabs`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Owner {
    Scene(usize),
    HeavyPrefab(VirtualPath),
}

#[derive(Default)]
struct AssetUsage {
    /// Сцены, которые используют ассет; для правила архива по умолчанию важно число сцен.
    scenes: BTreeSet<usize>,
    /// Явные архивы из записей `[[assets]]` и списка тяжёлых префабов вместе с владельцем.
    explicit_archives: Vec<(Owner, String)>,
}

impl AssetUsage {
    fn add_owner(&mut self, owner: &Owner) {
        if let Owner::Scene(index) = owner {
            self.scenes.insert(*index);
        }
    }
}

/// Ресурсы, по которым проверяется файл ассета.
struct AssetSources<'a> {
    handle: &'a ResourceHandle,
    assets: &'a Assets,
    assets_dir: &'a Path,
}

struct AssetWalk<'trace, 'preparers> {
    trace: Option<&'trace mut BuildTrace>,
    preparers: &'preparers mut AssetPreparers,
}

struct AssetPreparers {
    lit: crate::lit::Cooker,
    models: ModelPreparer,
    audio: AudioPreparer,
    acoustics: AcousticPreparer,
    navigation: NavigationPreparer,
    terrains: Terrains,
    snapshot: Snapshot,
    mesh_parts: BTreeMap<VirtualPath, usize>,
}

#[derive(Clone)]
struct EnabledScene {
    path: VirtualPath,
    stem: String,
}

/// Filter only the owner's file list. The original scene and prefab declarations
/// are needed to validate the documents before applying instance overrides.
#[derive(Default)]
struct CharacterModels(BTreeSet<VirtualPath>);

impl CharacterModels {
    fn collect(
        &mut self,
        objects: &[SceneObject],
        schemas: &BTreeMap<VirtualPath, Option<ParamSchema>>,
        library: Option<&ScriptLibrary>,
    ) {
        for object in objects {
            if let Some(mesh) = &object.mesh_renderer {
                self.0.insert(mesh.model.clone());
            }
            if let Some(animator) = &object.animator {
                self.0.extend(animator.clips.iter().cloned());
            }
            if let Some(lod) = &object.lod_group {
                self.0.extend(
                    lod.levels
                        .iter()
                        .filter_map(|l| VirtualPath::parse(&l.model).ok()),
                );
            }
            for script in &object.lite_scripts {
                self.script(&script.params, schemas[&script.path].as_ref());
            }
            for script in &object.heavy_scripts {
                self.script(
                    &script.params,
                    library.and_then(|lib| lib.schema(&script.name)),
                );
            }
        }
    }

    fn script(&mut self, params: &BTreeMap<String, ParamValue>, schema: Option<&ParamSchema>) {
        for value in params.values() {
            self.param(value);
        }
        self.defaults(params, schema);
    }

    fn defaults(&mut self, params: &BTreeMap<String, ParamValue>, schema: Option<&ParamSchema>) {
        if let Some(schema) = schema {
            for spec in schema.specs() {
                if !params.contains_key(&spec.name) {
                    self.param(&spec.default);
                }
            }
        }
    }

    fn param(&mut self, value: &ParamValue) {
        match value {
            ParamValue::Asset(path) => {
                self.0.insert(path.clone());
            }
            ParamValue::String(path) => self.0.extend(VirtualPath::parse(path)),
            ParamValue::Array(items) => {
                for item in items {
                    self.param(item);
                }
            }
            _ => {}
        }
    }

    fn unused(&self, assets: &[SceneAsset]) -> BTreeSet<VirtualPath> {
        let mut unused = assets
            .iter()
            .filter(|a| a.auto_character && a.archive.is_none() && !self.0.contains(&a.path))
            .map(|a| a.path.clone())
            .collect::<BTreeSet<_>>();
        // A fast spawn template may explicitly declare the same path as the scene.
        if !unused.is_empty() {
            for asset in assets
                .iter()
                .filter(|a| !a.auto_character || a.archive.is_some())
            {
                unused.remove(&asset.path);
            }
        }
        unused
    }
}

impl ProjectBuild {
    /// Rust defaults are available only after the project's library has been compiled.
    /// Repeat preparation only if a default actually restores a skipped file.
    pub(crate) fn include_heavy_defaults(
        &mut self,
        library: &ScriptLibrary,
        with_server: bool,
        server_only: bool,
    ) -> Result<(), BuildError> {
        if self.skipped_character_assets.is_empty() {
            return Ok(());
        }
        let mut models = CharacterModels::default();
        for script in &self.heavy_scripts {
            models.defaults(&script.params, library.schema(&script.name));
        }
        if !models.0.is_disjoint(&self.skipped_character_assets) {
            *self = prepare_project_with_backend(
                &self.project_dir,
                None,
                ModelPreparationMode::Build,
                if server_only {
                    AcousticPreparationMode::ServerOnly
                } else {
                    AcousticPreparationMode::Build
                },
                with_server || server_only,
                Arc::new(SteamAudioBakeBackend),
                Some(library),
            )?;
        }
        Ok(())
    }
}

pub(crate) fn prepare_project(project_dir: &Path) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_trace(
        project_dir,
        None,
        ModelPreparationMode::Direct,
        AcousticPreparationMode::Direct,
        false,
    )
}

pub(crate) fn prepare_project_for_build(project_dir: &Path) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_trace(
        project_dir,
        None,
        ModelPreparationMode::Build,
        AcousticPreparationMode::Build,
        false,
    )
}

pub(crate) fn prepare_project_with_server(project_dir: &Path) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_trace(
        project_dir,
        None,
        ModelPreparationMode::Build,
        AcousticPreparationMode::Build,
        true,
    )
}

pub(crate) fn prepare_project_for_server_build(
    project_dir: &Path,
) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_trace(
        project_dir,
        None,
        ModelPreparationMode::Build,
        AcousticPreparationMode::ServerOnly,
        true,
    )
}

pub(crate) fn prepare_project_for_check(project_dir: &Path) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_trace(
        project_dir,
        None,
        ModelPreparationMode::ReadOnly,
        AcousticPreparationMode::Check,
        false,
    )
}

/// Как [`prepare_project_for_check`], но дополнительно собирает трассу ссылок и причин архивов для `explain`.
pub(crate) fn prepare_project_traced(
    project_dir: &Path,
) -> Result<(ProjectBuild, BuildTrace), BuildError> {
    let mut trace = BuildTrace::default();
    let project = prepare_project_with_trace(
        project_dir,
        Some(&mut trace),
        ModelPreparationMode::ReadOnly,
        AcousticPreparationMode::Check,
        false,
    )?;
    Ok((project, trace))
}

fn prepare_project_with_trace(
    project_dir: &Path,
    trace: Option<&mut BuildTrace>,
    model_mode: ModelPreparationMode,
    acoustic_mode: AcousticPreparationMode,
    with_server: bool,
) -> Result<ProjectBuild, BuildError> {
    let project = prepare_project_with_backend(
        project_dir,
        trace,
        model_mode,
        acoustic_mode,
        with_server,
        Arc::new(SteamAudioBakeBackend),
        None,
    )?;
    // Direct готовит только скрипты или запуск player, который предупредит при загрузке сцены.
    if model_mode != ModelPreparationMode::Direct {
        for warning in &project.precision_warnings {
            eprintln!("предупреждение: {warning}");
        }
    }
    Ok(project)
}

#[cfg(test)]
pub(crate) fn prepare_project_for_build_with_backend(
    project_dir: &Path,
    backend: Arc<dyn AcousticBakeBackend>,
) -> Result<ProjectBuild, BuildError> {
    prepare_project_with_backend(
        project_dir,
        None,
        ModelPreparationMode::Build,
        AcousticPreparationMode::Build,
        false,
        backend,
        None,
    )
}

#[cfg(test)]
pub(crate) fn prepare_project_traced_with_backend(
    project_dir: &Path,
    backend: Arc<dyn AcousticBakeBackend>,
) -> Result<(ProjectBuild, BuildTrace), BuildError> {
    let mut trace = BuildTrace::default();
    let project = prepare_project_with_backend(
        project_dir,
        Some(&mut trace),
        ModelPreparationMode::ReadOnly,
        AcousticPreparationMode::Check,
        false,
        backend,
        None,
    )?;
    Ok((project, trace))
}

fn prepare_project_with_backend(
    project_dir: &Path,
    trace: Option<&mut BuildTrace>,
    model_mode: ModelPreparationMode,
    acoustic_mode: AcousticPreparationMode,
    with_server: bool,
    acoustic_backend: Arc<dyn AcousticBakeBackend>,
    library: Option<&ScriptLibrary>,
) -> Result<ProjectBuild, BuildError> {
    let project_dir = fs::canonicalize(project_dir).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            BuildError::input(format!(
                "каталог проекта не найден: {}",
                project_dir.display()
            ))
        } else {
            BuildError::operational(format!(
                "не удалось открыть каталог проекта {}: {error}",
                project_dir.display()
            ))
        }
    })?;
    let project_dir = normalize_project_path(&project_dir)?;
    if !project_dir.is_dir() {
        return Err(BuildError::input(format!(
            "каталог проекта не является каталогом: {}",
            project_dir.display()
        )));
    }

    let settings_path = project_dir.join("project.rveproject");
    let settings_source = read_project_text(&settings_path)?;
    let settings = ProjectSettings::parse(&settings_source)
        .map_err(|error| BuildError::input(format!("ошибка project.rveproject: {error}")))?;
    let prefabs = PrefabCatalogFile::load(project_dir.join(PREFAB_CATALOG_FILE_NAME))
        .map_err(BuildError::input)?;

    let bootstrap_path = project_dir.join("bootstrap.rves");
    let bootstrap_source = read_project_text(&bootstrap_path)?;
    let bootstrap = BootstrapConfig::parse(&bootstrap_source)
        .map_err(|error| BuildError::input(format!("ошибка bootstrap.rves: {error}")))?;

    let assets_dir = project_dir.join("Assets");
    let mut resources = ResourceSystem::start(ResourceConfig {
        root: assets_dir.clone(),
        source_mode: SourceMode::Loose,
        ..ResourceConfig::default()
    })
    .map_err(|error| resource_error("не удалось открыть Assets", error))?;
    let result = prepare_with_resources(
        project_dir,
        settings,
        prefabs,
        bootstrap,
        &mut resources,
        trace,
        model_mode,
        acoustic_mode,
        with_server,
        acoustic_backend,
        library,
    );
    let shutdown = resources.shutdown().map_err(|error| {
        BuildError::operational(format!("не удалось остановить ResourceSystem: {error}"))
    });
    match (result, shutdown) {
        (Err(error), _) => Err(error),
        (Ok(project), Ok(())) => Ok(project),
        (Ok(_), Err(error)) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_with_resources(
    project_dir: PathBuf,
    settings: ProjectSettings,
    prefabs: PrefabCatalogFile,
    bootstrap: BootstrapConfig,
    resources: &mut ResourceSystem,
    mut trace: Option<&mut BuildTrace>,
    model_mode: ModelPreparationMode,
    acoustic_mode: AcousticPreparationMode,
    with_server: bool,
    acoustic_backend: Arc<dyn AcousticBakeBackend>,
    library: Option<&ScriptLibrary>,
) -> Result<ProjectBuild, BuildError> {
    let assets_dir = project_dir.join("Assets");
    let bootstrap_path = project_dir.join("bootstrap.rves");
    let handle = resources.handle();
    let assets = Assets::with_resources(handle.clone());
    let sources = AssetSources {
        handle: &handle,
        assets: &assets,
        assets_dir: &assets_dir,
    };
    let mut preparers = AssetPreparers {
        lit: crate::lit::Cooker::new(
            project_dir.clone(),
            if acoustic_mode == AcousticPreparationMode::ServerOnly {
                ModelPreparationMode::Direct
            } else {
                model_mode
            },
        ),
        models: ModelPreparer::new(&project_dir, model_mode),
        audio: AudioPreparer::new(&project_dir, model_mode),
        terrains: Terrains::default(),
        snapshot: Snapshot::default(),
        mesh_parts: BTreeMap::new(),
        acoustics: AcousticPreparer::new(
            &project_dir,
            &settings.audio,
            acoustic_mode,
            acoustic_backend,
        )?,
        navigation: NavigationPreparer::new(&project_dir, model_mode),
    };
    let graphical = acoustic_mode != AcousticPreparationMode::ServerOnly;
    let mut navigation_scenes = Vec::new();
    let mut documents = DocumentReader {
        handle: &handle,
        revisions: BTreeMap::new(),
        failure: None,
    };
    let mut enabled_scenes = Vec::new();
    let mut heavy_scripts = Vec::new();
    let mut usages = BTreeMap::<VirtualPath, AssetUsage>::new();
    let mut base_paths = BTreeSet::<VirtualPath>::new();
    let mut lite_schemas = BTreeMap::new();
    let mut skipped_character_assets = BTreeSet::new();
    let mut precision_warnings = Vec::new();

    for scene in settings.scenes.iter().filter(|scene| scene.enabled) {
        let path = VirtualPath::parse(&scene.path)
            .map_err(|error| BuildError::input(format!("некорректная сцена: {error}")))?;
        let stem = Path::new(path.as_str())
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_owned();
        let scene_index = enabled_scenes.len();
        let owner = Owner::Scene(scene_index);
        if let Some(trace) = trace.as_deref_mut() {
            trace.add_root(owner.clone(), path.clone());
        }
        let expansion = documents.expand_scene(&assets_dir, &path, |source, document| {
            if source != &path {
                // The original projector can still spawn after a scene material override.
                preparers.lit.decals(source, &document.objects);
            }
            if let Some(trace) = trace.as_deref_mut() {
                trace.record_document(&owner, source, document);
            }
        })?;
        let document = expansion.document;
        let mut models = CharacterModels::default();
        let has_auto = document.assets.iter().any(|asset| asset.auto_character);
        add_precision_warning(
            &mut precision_warnings,
            document.precision_warning().as_ref(),
        );
        preparers
            .lit
            .objects(&path, &document.objects, &document.assets);
        // Declared instances can also spawn with their original (unoverridden) slots.
        if model_mode != ModelPreparationMode::Direct || has_auto {
            for asset in document
                .assets
                .iter()
                .filter(|a| expansion.prefabs.contains(&a.path))
            {
                let template = PrefabTemplate::load(&asset.path, &mut |child: &VirtualPath| {
                    documents.text(child)
                })
                .map_err(|e| documents.error(format!("/{path}: {e}")))?;
                if template.check_spawnable().is_ok() {
                    if template.assets().iter().any(|asset| asset.auto_character) {
                        validate_template_scripts(
                            &template,
                            &asset.path,
                            &format!("сцена /{path}"),
                            &handle,
                            &mut lite_schemas,
                            &mut heavy_scripts,
                        )?;
                        models.collect(template.objects(), &lite_schemas, library);
                    }
                    preparers
                        .lit
                        .objects(&path, template.objects(), template.assets());
                }
            }
        }
        let navigation = document.navigation.is_some() && preparers.navigation.is_enabled();
        let has_terrain = document.objects.iter().any(|o| o.terrain.is_some());
        let world = (preparers.acoustics.needs_scene_snapshot() || has_terrain || navigation)
            .then(|| scene_world(&path, &document))
            .transpose()?;
        let sidecar = if preparers.acoustics.needs_scene_snapshot() {
            let world = world.as_ref().unwrap();
            preparers.acoustics.prepare_scene(
                &path,
                world,
                &settings.audio,
                |material_path| {
                    let material_path = VirtualPath::parse(material_path)
                        .map_err(|error| format!("неверный путь материала: {error}"))?;
                    require_asset_file(&assets_dir, &material_path)
                        .map_err(|error| error.to_string())?;
                    let source = read_asset_text(&sources, &material_path, "акустический материал")
                        .map_err(|error| error.to_string())?;
                    AcousticMaterialAsset::parse(format!("/{material_path}"), &source)
                        .map_err(|error| error.to_string())
                },
                &assets_dir,
            )?
        } else {
            None
        };
        if let Some(sidecar) = sidecar {
            usages.entry(sidecar.clone()).or_default().add_owner(&owner);
            if let Some(trace) = trace.as_deref_mut() {
                trace.add_dependency(&owner, &path, &sidecar, "запечённая акустика");
            }
        }
        validate_lite_params(
            &document.objects,
            &document.objects,
            &document.assets,
            &format!("сцена /{path}"),
            &handle,
            &mut lite_schemas,
        )?;
        let references = Arc::new(ScriptReferenceContext {
            objects: document.objects.clone(),
            assets: document
                .assets
                .iter()
                .map(|asset| asset.path.clone())
                .collect(),
        });
        heavy_scripts.extend(document.objects.iter().flat_map(|object| {
            object.heavy_scripts.iter().map(|script| HeavyScriptUse {
                owner: format!("сцена /{path}"),
                object: object.id.clone(),
                name: script.name.clone(),
                params: script.params.clone(),
                references: references.clone(),
            })
        }));
        let mut scene_assets = document.assets.clone();
        if has_auto {
            models.collect(&document.objects, &lite_schemas, library);
        }
        let unused_prefabs = document
            .assets
            .iter()
            .filter(|asset| extension_is(asset.path.as_str(), "rveprefab"))
            .filter(|asset| !expansion.prefabs.contains(&asset.path))
            .map(|asset| asset.path.clone())
            .collect::<Vec<_>>();
        scene_assets.extend(unused_prefab_assets(
            &mut preparers.lit,
            &mut models,
            library,
            &path,
            &unused_prefabs,
            &mut documents,
            &mut lite_schemas,
            &mut heavy_scripts,
            &mut precision_warnings,
            &owner,
            trace.as_deref_mut(),
        )?);
        let skipped = models.unused(&scene_assets);
        if let Some(trace) = trace.as_deref_mut() {
            trace.remove_unused(&owner, &skipped);
        }
        scene_assets.retain(|asset| !skipped.contains(&asset.path));
        skipped_character_assets.extend(skipped);

        base_paths.insert(path.clone());
        enabled_scenes.push(EnabledScene {
            path: path.clone(),
            stem,
        });

        // Файлы префабов, раскрытых сценой, учитываются как её ресурсы; для них не нужна
        // запись `[[assets]]`.
        for prefab in &expansion.prefabs {
            record_asset(
                &mut usages,
                &sources,
                prefab,
                &owner,
                None,
                trace.as_deref_mut(),
                &mut preparers,
            )?;
        }
        for asset in scene_assets {
            let result = record_asset(
                &mut usages,
                &sources,
                &asset.path,
                &owner,
                None,
                trace.as_deref_mut(),
                &mut preparers,
            );
            if let Some(reference) = audio_component_reference(&document, &path, &asset.path) {
                result.map_err(|error| error.context(reference))?;
            } else {
                result?;
            }
            if let Some(archive) = asset.archive
                && !preparers.acoustics.should_ignore_asset(&asset.path)
            {
                add_explicit_archive(&mut usages, &asset.path, &owner, archive);
            }
        }
        if let Some(world) = world {
            preparers.terrains.scene(
                &path,
                &world,
                graphical,
                with_server,
                &preparers.mesh_parts,
            )?;
            if navigation {
                navigation_scenes.push(scene_index);
            }
        }
    }

    // Тяжёлые префабы из списка проекта: файл и его зависимости получают явный архив записи,
    // если он задан. Иначе действуют правила сцены или `shared`.
    for entry in &prefabs.prefabs {
        let path = VirtualPath::parse(&entry.path).map_err(|error| {
            BuildError::input(format!(
                "некорректный путь тяжёлого префаба {:?}: {error}",
                entry.path
            ))
        })?;
        let owner = Owner::HeavyPrefab(path.clone());
        if let Some(trace) = trace.as_deref_mut() {
            trace.add_root(owner.clone(), path.clone());
        }
        let template = load_spawn_template(
            &path,
            &format!("префаб /{path}"),
            &mut documents,
            &mut lite_schemas,
            &mut heavy_scripts,
            &owner,
            trace.as_deref_mut(),
        )?;
        add_precision_warning(&mut precision_warnings, template.precision_warning());
        preparers
            .lit
            .objects(&path, template.objects(), template.assets());
        template.check_spawnable().map_err(|error| {
            BuildError::input(format!("тяжёлый префаб /{path} нельзя заспавнить: {error}"))
        })?;
        let mut models = CharacterModels::default();
        if template.assets().iter().any(|asset| asset.auto_character) {
            models.collect(template.objects(), &lite_schemas, library);
        }
        let skipped = models.unused(template.assets());
        if let Some(trace) = trace.as_deref_mut() {
            trace.remove_unused(&owner, &skipped);
        }
        for asset in template
            .assets()
            .iter()
            .filter(|a| !skipped.contains(&a.path))
        {
            let result = record_asset(
                &mut usages,
                &sources,
                &asset.path,
                &owner,
                entry.archive.as_deref(),
                trace.as_deref_mut(),
                &mut preparers,
            );
            if let Some(reference) = audio_template_reference(&template, &path, &asset.path) {
                result.map_err(|error| error.context(reference))?;
            } else {
                result?;
            }
            if let Some(archive) = &asset.archive
                && !preparers.acoustics.should_ignore_asset(&asset.path)
            {
                add_explicit_archive(&mut usages, &asset.path, &owner, archive.clone());
            }
        }
        skipped_character_assets.extend(skipped);
    }

    preparers.terrains.prepare(
        &sources,
        &mut preparers.snapshot,
        &mut usages,
        trace.as_deref_mut(),
        graphical,
        model_mode != ModelPreparationMode::ReadOnly,
    )?;
    // Keep only scene indices across terrain preparation. Recheck every document
    // against its first read without recording dependencies or cooking assets twice.
    for index in navigation_scenes {
        let path = &enabled_scenes[index].path;
        let owner = Owner::Scene(index);
        let world = scene_world(
            path,
            &documents
                .expand_scene(&assets_dir, path, |_, _| {})?
                .document,
        )?;
        let sidecar = prepare_navigation(path, &world, &sources, &mut preparers)?;
        usages.entry(sidecar.clone()).or_default().add_owner(&owner);
        if let Some(trace) = trace.as_deref_mut() {
            trace.add_dependency(&owner, path, &sidecar, "навигационная сетка");
        }
    }
    for (path, revision) in documents.revisions {
        preparers.snapshot.record(&path, revision)?;
    }
    preparers.snapshot.check_journals(&assets_dir)?;

    // A terrain PNG may also supply a standalone Lit slot, icon or splash image.
    let mut load_texture = |path: &VirtualPath, label: Option<&str>| {
        if preparers.snapshot.contains(path) && extension_is(path.as_str(), "png") {
            return preparers.snapshot.terrain_texture(&handle, path);
        }
        assets
            .load_texture(&format!("/{path}"))
            .map_err(|error| match label {
                Some(label) => asset_error(&format!("{label} /{path}"), error),
                None => BuildError::input(error.to_string()),
            })
    };
    let icon = bootstrap
        .app_icon
        .as_deref()
        .map(VirtualPath::parse)
        .transpose()
        .map_err(|error| BuildError::input(format!("некорректный AppIcon: {error}")))?;
    if let Some(icon_path) = &icon {
        if !extension_is(icon_path.as_str(), "png") {
            return Err(BuildError::input(format!(
                "AppIcon /{icon_path} должен иметь расширение .png"
            )));
        }
        load_texture(icon_path, Some("иконка"))?;
        require_asset_file(&assets_dir, icon_path)?;
        base_paths.insert(icon_path.clone());
    }
    if let Some(trace) = trace.as_deref_mut() {
        trace.icon = icon.clone();
    }
    // Мигратор сохранений не достижим из сцен: runtime читает его до старта скриптов, поэтому он
    // лежит в базовом архиве.
    let save_migration = settings.save.migration_path();
    if let Some(migration) = &save_migration {
        read_asset_text(&sources, migration, "мигратор сохранений")?;
        base_paths.insert(migration.clone());
    }
    if let Some(trace) = trace.as_deref_mut() {
        trace.save_migration = save_migration.clone();
    }
    // Сплешскрины показываются до первой сцены, поэтому их файлы лежат в базовом архиве.
    let mut splash = Vec::new();
    if settings.splash.is_active() {
        for item in &settings.splash.items {
            let path = VirtualPath::parse(&item.path).map_err(|error| {
                BuildError::input(format!("некорректный путь сплешскрина: {error}"))
            })?;
            if item.media() == Some(SplashMedia::Image) {
                load_texture(&path, Some("сплешскрин"))?;
            }
            require_asset_file(&assets_dir, &path)?;
            if base_paths.insert(path.clone()) {
                splash.push(path);
            }
        }
    }
    if let Some(trace) = trace.as_deref_mut() {
        trace.splash = splash.clone();
    }
    let mut base_reasons = BTreeMap::new();
    for path in splash {
        base_reasons.insert(path, ArchiveReason::Splash);
    }
    if let Some(migration) = &save_migration {
        base_reasons.insert(migration.clone(), ArchiveReason::SaveMigration);
    }
    if let Some(icon_path) = &icon {
        base_reasons.insert(icon_path.clone(), ArchiveReason::AppIcon);
    }
    for (language, table) in string_tables(&settings, &assets_dir)? {
        if let Some(trace) = trace.as_deref_mut() {
            trace.string_tables.push((language.clone(), table.clone()));
        }
        base_paths.insert(table.clone());
        base_reasons.insert(table, ArchiveReason::StringTable { language });
    }

    let mut files = usages
        .keys()
        .chain(base_paths.iter())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|path| {
            let source = if let Some(source) = preparers.models.file_for(path) {
                source.to_path_buf()
            } else if let Some(source) = preparers.audio.file_for(path) {
                source.to_path_buf()
            } else if let Some(source) = preparers.terrains.files.get(path) {
                let Some(source) = source else {
                    return Ok(None);
                };
                source.clone()
            } else if let Some(source) = preparers.acoustics.file_for(path) {
                source.to_path_buf()
            } else if let Some(source) = preparers.navigation.file_for(path) {
                source.to_path_buf()
            } else if preparers.acoustics.is_implicit_path(path)
                || preparers.navigation.is_implicit_path(path)
            {
                return Ok(None);
            } else {
                require_asset_file(&assets_dir, path)?
            };
            Ok(Some((path.clone(), source)))
        })
        .collect::<Result<Vec<_>, BuildError>>()?
        .into_iter()
        .flatten()
        .collect::<BTreeMap<_, _>>();
    let (mut assignments, mut reasons) =
        assign_archives(&enabled_scenes, &usages, &base_paths, &base_reasons)?;
    preparers.lit.finish(
        |path| load_texture(path, None),
        &mut files,
        &mut assignments,
        &mut reasons,
        trace.as_deref_mut(),
    )?;
    if let Some(trace) = trace {
        trace.reasons = reasons;
    }
    let archives = archive_order(&assignments);

    validate_heavy_scripts_configured(&settings, &heavy_scripts)?;

    let prepared_model_temp = preparers.models.into_temp_dir();
    let prepared_audio_temp = preparers.audio.into_temp_dir();
    Ok(ProjectBuild {
        _prepared_lit: preparers.lit.temp,
        project_dir,
        bootstrap_path,
        settings,
        prefabs,
        files,
        assignments,
        archives,
        steam_audio_library: preparers.acoustics.library_path().map(Path::to_path_buf),
        #[cfg(windows)]
        icon,
        heavy_scripts,
        skipped_character_assets,
        _prepared_model_temp: prepared_model_temp,
        _prepared_audio_temp: prepared_audio_temp,
        _terrain_far_temp: preparers.terrains.temp.map(Arc::new),
        snapshot: preparers.snapshot,
        model_preparation_mode: model_mode,
        precision_warnings,
    })
}

/// Один префаб могут объявить несколько сцен, поэтому повторы отбрасываются.
fn add_precision_warning(warnings: &mut Vec<String>, warning: Option<&SceneWarning>) {
    if let Some(warning) = warning.map(ToString::to_string)
        && !warnings.contains(&warning)
    {
        warnings.push(warning);
    }
}

/// `.rveprefab` из `[[assets]]` сцены, которого нет среди её экземпляров. Раскрытый документ
/// его не содержит, поэтому шаблон даёт ресурсы, lite- и heavy-скрипты для spawn. Возвращает
/// ресурсы шаблона, включая вложенные префабы.
#[allow(clippy::too_many_arguments)]
fn unused_prefab_assets(
    lit: &mut crate::lit::Cooker,
    models: &mut CharacterModels,
    library: Option<&ScriptLibrary>,
    scene: &VirtualPath,
    unused: &[VirtualPath],
    documents: &mut DocumentReader<'_>,
    schemas: &mut BTreeMap<VirtualPath, Option<ParamSchema>>,
    heavy_scripts: &mut Vec<HeavyScriptUse>,
    precision_warnings: &mut Vec<String>,
    owner: &Owner,
    mut trace: Option<&mut BuildTrace>,
) -> Result<Vec<SceneAsset>, BuildError> {
    let mut extra = Vec::new();
    for path in unused {
        let template = load_spawn_template(
            path,
            &format!("сцена /{scene}"),
            documents,
            schemas,
            heavy_scripts,
            owner,
            trace.as_deref_mut(),
        )?;
        if template.check_spawnable().is_ok() {
            add_precision_warning(precision_warnings, template.precision_warning());
            lit.objects(scene, template.objects(), template.assets());
            if template.assets().iter().any(|asset| asset.auto_character) {
                models.collect(template.objects(), schemas, library);
            }
        }
        extra.extend(template.assets().iter().cloned());
    }
    Ok(extra)
}

/// Раскрывает префаб для spawn и проверяет его lite-параметры. Heavy-скрипты получают метку
/// владельца `owner`, например «сцена /…» или «префаб /…».
fn load_spawn_template(
    path: &VirtualPath,
    owner: &str,
    documents: &mut DocumentReader<'_>,
    schemas: &mut BTreeMap<VirtualPath, Option<ParamSchema>>,
    heavy_scripts: &mut Vec<HeavyScriptUse>,
    trace_owner: &Owner,
    mut trace: Option<&mut BuildTrace>,
) -> Result<PrefabTemplate, BuildError> {
    let template =
        PrefabTemplate::load(path, &mut |child: &VirtualPath| -> Result<String, String> {
            let text = documents.text(child)?;
            if let Some(trace) = trace.as_deref_mut()
                && let Ok(document) = SceneDocument::parse_prefab(format!("/{child}"), &text)
            {
                trace.record_document(trace_owner, child, &document);
            }
            Ok(text)
        })
        .map_err(|error| documents.error(format!("ошибка префаба /{path}: {error}")))?;
    if let Some(trace) = trace {
        trace.record_template_objects(trace_owner, path, template.objects());
    }
    validate_template_scripts(
        &template,
        path,
        owner,
        documents.handle,
        schemas,
        heavy_scripts,
    )?;
    Ok(template)
}

fn validate_template_scripts(
    template: &PrefabTemplate,
    path: &VirtualPath,
    owner: &str,
    handle: &ResourceHandle,
    schemas: &mut BTreeMap<VirtualPath, Option<ParamSchema>>,
    heavy_scripts: &mut Vec<HeavyScriptUse>,
) -> Result<(), BuildError> {
    let reference_objects = template
        .objects()
        .iter()
        .cloned()
        .map(|mut object| {
            object.id = if object.id.is_empty() {
                "__template".to_owned()
            } else {
                format!("__template.{}", object.id)
            };
            object
        })
        .collect::<Vec<_>>();
    validate_lite_params(
        template.objects(),
        &reference_objects,
        template.assets(),
        &format!("префаб /{path}"),
        handle,
        schemas,
    )?;
    let references = Arc::new(ScriptReferenceContext {
        objects: reference_objects,
        assets: template
            .assets()
            .iter()
            .map(|asset| asset.path.clone())
            .collect(),
    });
    heavy_scripts.extend(template.objects().iter().flat_map(|object| {
        object.heavy_scripts.iter().map(|script| HeavyScriptUse {
            owner: owner.to_owned(),
            object: object.id.clone(),
            name: script.name.clone(),
            params: script.params.clone(),
            references: references.clone(),
        })
    }));
    Ok(())
}

/// Учитывает использование файла `path` владельцем `owner`: файл должен существовать, настройки
/// камеры проверяются, а текстуры модели становятся ресурсами того же владельца. `list_archive`
/// — явный архив записи списка тяжёлых префабов; он относится к файлу и его зависимостям.
fn record_asset(
    usages: &mut BTreeMap<VirtualPath, AssetUsage>,
    sources: &AssetSources<'_>,
    path: &VirtualPath,
    owner: &Owner,
    list_archive: Option<&str>,
    trace: Option<&mut BuildTrace>,
    preparers: &mut AssetPreparers,
) -> Result<(), BuildError> {
    let mut walk = AssetWalk { trace, preparers };
    record_asset_recursive(
        usages,
        sources,
        path,
        owner,
        list_archive,
        &mut BTreeSet::new(),
        &mut walk,
    )
}

fn audio_component_reference(
    document: &SceneDocument,
    scene: &VirtualPath,
    asset: &VirtualPath,
) -> Option<String> {
    let owner = format!("сцена /{scene}");
    for object in &document.objects {
        if let Some(reference) = audio_object_reference(
            &owner,
            &object.id,
            object.audio_source.as_ref(),
            object.audio_zone.as_ref(),
            asset,
        ) {
            return Some(reference);
        }
    }
    for instance in &document.instances {
        for override_ in &instance.overrides {
            let object = format!("{}.{}", instance.id, override_.target);
            if let Some(reference) = audio_object_reference(
                &owner,
                &object,
                override_.audio_source.as_ref(),
                override_.audio_zone.as_ref(),
                asset,
            ) {
                return Some(reference);
            }
        }
    }
    None
}

fn audio_template_reference(
    template: &PrefabTemplate,
    prefab: &VirtualPath,
    asset: &VirtualPath,
) -> Option<String> {
    let owner = format!("префаб /{prefab}");
    template.objects().iter().find_map(|object| {
        let object_id = if object.id.is_empty() {
            "корень"
        } else {
            object.id.as_str()
        };
        audio_object_reference(
            &owner,
            object_id,
            object.audio_source.as_ref(),
            object.audio_zone.as_ref(),
            asset,
        )
    })
}

fn audio_object_reference(
    owner: &str,
    object: &str,
    source: Option<&AudioSourceComponent>,
    zone: Option<&AudioZoneComponent>,
    asset: &VirtualPath,
) -> Option<String> {
    if source.is_some_and(|source| &source.clip == asset) {
        return Some(format!(
            "{owner} → объект {object:?} → audio_source → /{asset}"
        ));
    }
    if let Some(zone) = zone {
        if zone.loop_clip.as_ref() == Some(asset) {
            return Some(format!(
                "{owner} → объект {object:?} → audio_zone.loop → /{asset}"
            ));
        }
        if zone.rules.iter().any(|rule| &rule.event == asset) {
            return Some(format!(
                "{owner} → объект {object:?} → audio_zone.rules[] → /{asset}"
            ));
        }
    }
    None
}

/// Пишет зависимость `from → to` в трассу, если трассировка включена.
fn note_dependency(
    trace: Option<&mut BuildTrace>,
    owner: &Owner,
    from: &VirtualPath,
    to: &VirtualPath,
    label: &'static str,
) {
    if let Some(trace) = trace {
        trace.add_dependency(owner, from, to, label);
    }
}

fn record_usage(
    usages: &mut BTreeMap<VirtualPath, AssetUsage>,
    path: &VirtualPath,
    owner: &Owner,
    list_archive: Option<&str>,
    trace: Option<&mut BuildTrace>,
) {
    usages.entry(path.clone()).or_default().add_owner(owner);
    if let Some(archive) = list_archive {
        add_explicit_archive(usages, path, owner, archive.to_owned());
        if let Some(trace) = trace {
            trace.record_list_archive(path, owner, archive);
        }
    }
}

fn record_asset_recursive(
    usages: &mut BTreeMap<VirtualPath, AssetUsage>,
    sources: &AssetSources<'_>,
    path: &VirtualPath,
    owner: &Owner,
    list_archive: Option<&str>,
    visited: &mut BTreeSet<VirtualPath>,
    walk: &mut AssetWalk<'_, '_>,
) -> Result<(), BuildError> {
    if walk.preparers.acoustics.should_ignore_asset(path) {
        return Ok(());
    }
    record_usage(usages, path, owner, list_archive, walk.trace.as_deref_mut());
    // A later owner can force regeneration of a missing or stale far file.
    // Non-derived paths still go through require_asset_file when files are resolved.
    if !visited.insert(path.clone()) || extension_is(path.as_str(), "rvetfar") {
        return Ok(());
    }
    sources
        .handle
        .stat(format!("/{path}"))
        .and_then(|request| request.wait())
        .map_err(|error| resource_error(&format!("ресурс /{path}"), error))?;
    let asset_file = require_asset_file(sources.assets_dir, path)?;

    if extension_is(path.as_str(), "rveterrain") {
        record_terrain_dependencies(usages, sources, path, owner, list_archive, visited, walk)?;
    }

    if walk.preparers.audio.converts_audio()
        && (extension_is(path.as_str(), "wav") || extension_is(path.as_str(), "ogg"))
    {
        let asset_path = format!("/{path}");
        let size = fs::metadata(&asset_file)
            .map_err(|error| asset_file_error(path, &asset_file, error))?
            .len();
        if source_exceeds_prepared_limit(size) {
            walk.preparers.audio.keep_raw_source(path, size);
        } else {
            let bytes = sources
                .handle
                .read_all(asset_path.clone())
                .and_then(|request| request.wait())
                .map_err(|error| resource_error(&format!("аудиофайл {asset_path}"), error))?;
            walk.preparers.audio.prepare(path, &bytes)?;
        }
    }

    if extension_is(path.as_str(), "camerasettings") {
        let bytes = sources
            .handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|error| resource_error(&format!("настройки камеры /{path}"), error))?;
        let source = String::from_utf8(bytes).map_err(|error| {
            BuildError::input(format!(
                "настройки камеры /{path} должны быть UTF-8: {error}"
            ))
        })?;
        CameraSettings::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
    }

    if extension_is(path.as_str(), "postprocess") {
        let bytes = sources
            .handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|error| resource_error(&format!("постобработка /{path}"), error))?;
        let source = String::from_utf8(bytes).map_err(|error| {
            BuildError::input(format!("постобработка /{path} должна быть UTF-8: {error}"))
        })?;
        let settings = PostProcessSettings::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
        // LUT цветокоррекции — зависимость файла постобработки: тот же владелец и архив.
        if let Some(lut) = settings.color_grading.lut_path() {
            note_dependency(
                walk.trace.as_deref_mut(),
                owner,
                path,
                &lut,
                "LUT цветокоррекции",
            );
            record_asset_recursive(usages, sources, &lut, owner, list_archive, visited, walk)?;
        }
    }

    if extension_is(path.as_str(), "cube") {
        let source = read_asset_text(sources, path, "LUT")?;
        CubeLut::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
    }

    if extension_is(path.as_str(), "glsl") {
        let bytes = sources
            .handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|error| resource_error(&format!("экранный шейдер /{path}"), error))?;
        let source = String::from_utf8(bytes).map_err(|error| {
            BuildError::input(format!(
                "экранный шейдер /{path} должен быть UTF-8: {error}"
            ))
        })?;
        // Один исходник компилируется для обеих стадий, поэтому проверяются обе.
        for stage in [ScreenShaderStage::BeforePost, ScreenShaderStage::AfterPost] {
            compile_screen_shader(&source, stage)
                .map_err(|error| BuildError::input(format!("экранный шейдер /{path}: {error}")))?;
        }
    }

    if extension_is(path.as_str(), "rvephysmat") {
        let bytes = sources
            .handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|error| resource_error(&format!("физический материал /{path}"), error))?;
        let source = String::from_utf8(bytes).map_err(|error| {
            BuildError::input(format!(
                "физический материал /{path} должен быть UTF-8: {error}"
            ))
        })?;
        PhysicsMaterialSettings::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
    }

    if extension_is(path.as_str(), "rveacoustic") {
        let source = read_asset_text(sources, path, "акустический материал")?;
        AcousticMaterialAsset::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
    }

    if extension_is(path.as_str(), "rveui") {
        let bytes = sources
            .handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|error| resource_error(&format!("UI-документ /{path}"), error))?;
        let source = String::from_utf8(bytes).map_err(|error| {
            BuildError::input(format!("UI-документ /{path} должен быть UTF-8: {error}"))
        })?;
        let document = UiDocument::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(format!("UI-документ /{path}: {error}")))?;
        // Картинки и шрифты документа принадлежат тому же владельцу и архиву, что и документ.
        for asset in document.assets() {
            let dependency = VirtualPath::parse(asset.path.as_str()).map_err(|error| {
                BuildError::input(format!(
                    "UI-документ /{path} содержит неверный ассет: {error}"
                ))
            })?;
            sources
                .handle
                .stat(format!("/{dependency}"))
                .and_then(|request| request.wait())
                .map_err(|error| resource_error(&format!("UI-ассет /{dependency}"), error))?;
            require_asset_file(sources.assets_dir, &dependency)?;
            if let Some(trace) = walk.trace.as_deref_mut() {
                trace.add_dependency(owner, path, &dependency, "картинка или шрифт UI");
            }
            usages
                .entry(dependency.clone())
                .or_default()
                .add_owner(owner);
            if let Some(archive) = list_archive {
                add_explicit_archive(usages, &dependency, owner, archive.to_owned());
                if let Some(trace) = walk.trace.as_deref_mut() {
                    trace.record_list_archive(&dependency, owner, archive);
                }
            }
        }
    }

    if extension_is(path.as_str(), "rvesound") {
        let source = read_asset_text(sources, path, "звуковое событие")?;
        let event: SoundEvent = toml::from_str(&source)
            .map_err(|error| BuildError::input(format!("звуковое событие /{path}: {error}")))?;
        for dependency in event.dependencies() {
            note_dependency(
                walk.trace.as_deref_mut(),
                owner,
                path,
                dependency,
                if extension_is(dependency.as_str(), "rvemix") {
                    "снимок звукового события"
                } else {
                    "клип звукового события"
                },
            );
            record_asset_recursive(
                usages,
                sources,
                dependency,
                owner,
                list_archive,
                visited,
                walk,
            )
            .map_err(|error| {
                error.context(format!(
                    "цепочка звуковой зависимости /{path} → /{dependency}"
                ))
            })?;
        }
    }

    if extension_is(path.as_str(), "rvemat") {
        let source = read_asset_text(sources, path, "материал")?;
        let material = MaterialAsset::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
        let lit = &mut walk.preparers.lit;
        let resolved = if let Some(owner) = lit.decal_materials.get(path) {
            Some(material.resolve_decal().map_err(|error| {
                BuildError::input(format!("{owner}, decal.material /{path}: {error}"))
            })?)
        } else if material.shader.is_none() {
            Some(material.resolve(&engine_scene::ShaderSchema::lit()))
        } else {
            None
        };
        if let Some(resolved) = resolved {
            for (v, map) in resolved.textures.into_iter().zip(engine_assets::lit::SLOTS) {
                if let Some((texture, _)) = v {
                    lit.dependency(path, &texture);
                    lit.roles.entry(texture).or_default().insert(map);
                }
            }
        }
        for dependency in material.dependencies() {
            note_dependency(
                walk.trace.as_deref_mut(),
                owner,
                path,
                &dependency,
                "shader или текстура материала",
            );
            record_asset_recursive(
                usages,
                sources,
                &dependency,
                owner,
                list_archive,
                visited,
                walk,
            )?;
        }
    }

    if extension_is(path.as_str(), "rveshader") {
        let source = read_asset_text(sources, path, "шейдер")?;
        let shader = ShaderAsset::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(error.to_string()))?;
        for property in shader.properties {
            if let ShaderPropertyDefault::Texture(Some(dependency)) = property.default {
                note_dependency(
                    walk.trace.as_deref_mut(),
                    owner,
                    path,
                    &dependency,
                    "текстура шейдера по умолчанию",
                );
                record_asset_recursive(
                    usages,
                    sources,
                    &dependency,
                    owner,
                    list_archive,
                    visited,
                    walk,
                )?;
            }
        }
    }

    let tree = extension_is(path.as_str(), "rvetree");
    let gltf = extension_is(path.as_str(), "gltf") || extension_is(path.as_str(), "glb");
    if tree || gltf || extension_is(path.as_str(), "fbx") {
        let dependencies = if !tree && walk.preparers.models.converts_models() {
            if let Some(dependencies) = walk.preparers.models.dependencies_for(path) {
                dependencies
            } else {
                let asset_path = format!("/{path}");
                let source_bytes = read_model(sources, path)?;
                let prepared = walk.preparers.models.prepare(
                    sources.assets,
                    path,
                    source_bytes,
                    &mut walk.preparers.snapshot,
                )?;
                let count = walk.preparers.lit.model(sources.assets, path, &prepared)?;
                walk.preparers.mesh_parts.insert(path.clone(), count);
                let dependencies = sources
                    .assets
                    .model_dependencies_from_bytes(&asset_path, &prepared)
                    .map_err(|error| asset_error(&format!("модель /{path}"), error))?;
                walk.preparers
                    .models
                    .remember_dependencies(path, &dependencies);
                dependencies
            }
        } else {
            if tree {
                // Проверяем также бюджет геометрии и декодирование внешних текстур.
                let model = load_tree(sources, path, &mut walk.preparers.snapshot)?;
                walk.preparers
                    .mesh_parts
                    .insert(path.clone(), model.meshes.len());
            }
            sources
                .assets
                .model_dependencies(&format!("/{path}"))
                .map_err(|error| asset_error(&format!("модель /{path}"), error))?
        };
        for dependency in dependencies {
            let dependency = VirtualPath::parse(&dependency).map_err(|error| {
                BuildError::input(format!("модель /{path} вернула неверную текстуру: {error}"))
            })?;
            note_dependency(
                walk.trace.as_deref_mut(),
                owner,
                path,
                &dependency,
                if tree {
                    "текстура дерева"
                } else if gltf {
                    "текстура glTF"
                } else {
                    "текстура FBX"
                },
            );
            record_asset_recursive(
                usages,
                sources,
                &dependency,
                owner,
                list_archive,
                visited,
                walk,
            )?;
        }
    }
    Ok(())
}

fn read_model(sources: &AssetSources<'_>, path: &VirtualPath) -> Result<Vec<u8>, BuildError> {
    sources
        .handle
        .read_all(format!("/{path}"))
        .and_then(|request| request.wait())
        .map_err(|error| resource_error(&format!("модель /{path}"), error))
}

fn load_tree(
    sources: &AssetSources<'_>,
    path: &VirtualPath,
    snapshot: &mut Snapshot,
) -> Result<Model, BuildError> {
    let name = format!("/{path}");
    let (model, hashes) = sources
        .assets
        .load_model_with_hashes(&name, &std::sync::atomic::AtomicBool::new(false))
        .map_err(|e| asset_error(&format!("дерево {name}"), e))?;
    let file = require_asset_file(sources.assets_dir, path)?;
    let len = fs::metadata(&file)
        .map_err(|e| asset_file_error(path, &file, e))?
        .len();
    snapshot.record(
        path,
        Revision {
            len,
            hash: *hashes[&name].as_bytes(),
        },
    )?;
    Ok(model)
}

/// Geometry must come from the same RVEMODEL as the release. In read-only
/// mode there is no staged file, so check the conversion against its first hash.
fn prepare_navigation(
    scene_path: &VirtualPath,
    world: &World,
    sources: &AssetSources<'_>,
    preparers: &mut AssetPreparers,
) -> Result<VirtualPath, BuildError> {
    let context = format!("навигация сцены /{scene_path}");
    let mut models = Vec::new();
    for name in engine_nav_scene::collider_models(world) {
        let path =
            VirtualPath::parse(&name).map_err(|e| BuildError::input(format!("{context}: {e}")))?;
        let model = if extension_is(path.as_str(), "rvetree") {
            load_tree(sources, &path, &mut preparers.snapshot)?
        } else {
            let bytes = if let Some(file) = preparers.models.file_for(&path) {
                let bytes = fs::read(file).map_err(|e| asset_file_error(&path, file, e))?;
                preparers.snapshot.check(&path, Revision::of(&bytes))?;
                bytes
            } else {
                let bytes = read_model(sources, &path)?;
                preparers
                    .models
                    .prepare(sources.assets, &path, bytes, &mut preparers.snapshot)?
            };
            sources
                .assets
                .staged_model(&format!("/{path}"), &bytes)
                .map_err(|e| asset_error(&format!("{context}, модель /{path}"), e))?
                .ok_or_else(|| {
                    BuildError::input(format!("{context}: модель /{path} не содержит геометрии"))
                })?
        };
        models.push(model_geometry(&name, &model));
    }
    let inputs = NavInputs {
        world,
        models: &models,
        terrain: &|_| None,
    };
    let hash =
        engine_nav_scene::input_hash_with_digests(inputs, &|path| preparers.terrains.digest(path))
            .map_err(|e| BuildError::input(format!("{context}: {e}")))?;
    let (path, revision) = {
        let source = preparers
            .terrains
            .source(sources.handle, &preparers.snapshot);
        preparers
            .navigation
            .prepare(scene_path, inputs, hash, &source, sources.assets_dir)?
    };
    if let Some(revision) = revision {
        preparers.snapshot.record(&path, revision)?;
    }
    Ok(path)
}

/// Геометрия частей модели, участвующих в столкновениях, — та же, что получает физика игрока.
pub(crate) fn model_geometry(path: &str, model: &Model) -> ModelGeometry {
    ModelGeometry {
        path: path.to_owned(),
        meshes: model
            .meshes
            .iter()
            .filter(|mesh| mesh.is_solid())
            .map(|mesh| ModelMesh {
                positions: mesh
                    .vertices
                    .iter()
                    .map(|vertex| vertex.position.into())
                    .collect(),
                indices: mesh.indices.clone(),
            })
            .collect(),
    }
}

fn record_terrain_dependencies(
    usages: &mut BTreeMap<VirtualPath, AssetUsage>,
    sources: &AssetSources<'_>,
    path: &VirtualPath,
    owner: &Owner,
    list_archive: Option<&str>,
    visited: &mut BTreeSet<VirtualPath>,
    walk: &mut AssetWalk<'_, '_>,
) -> Result<(), BuildError> {
    let coverage = walk.preparers.terrains.register(
        sources,
        &mut walk.preparers.snapshot,
        path,
        owner,
        list_archive,
    )?;
    let desc = coverage.description();
    for &coord in &desc.chunks {
        let chunk_path = TerrainDesc::chunk_path(path, coord)
            .map_err(|e| BuildError::input(format!("манифест тирейна /{path}: {e}")))?;
        note_dependency(
            walk.trace.as_deref_mut(),
            owner,
            path,
            &chunk_path,
            "чанк тирейна",
        );
        record_usage(
            usages,
            &chunk_path,
            owner,
            list_archive,
            walk.trace.as_deref_mut(),
        );
    }

    for foliage in &desc.foliage_types {
        for (source, extensions) in foliage
            .texture
            .iter()
            .map(|p| (p, &["png"][..]))
            .chain(
                foliage
                    .model
                    .iter()
                    .map(|p| (p, &["fbx", "gltf", "glb", "rvetree"][..])),
            )
            .chain(foliage.materials.iter().map(|p| (p, &["rvemat"][..])))
        {
            let dependency = VirtualPath::parse(source).map_err(|error| {
                BuildError::input(format!(
                    "манифест тирейна /{path}, тип растительности {}: {error}",
                    foliage.id
                ))
            })?;
            if !extensions
                .iter()
                .any(|extension| extension_is(dependency.as_str(), extension))
            {
                return Err(BuildError::input(format!(
                    "манифест тирейна /{path}, тип растительности {}: /{dependency} должен иметь расширение .{}",
                    foliage.id,
                    extensions.join(" или .")
                )));
            }
            if !walk.preparers.models.converts_models()
                && extensions.len() > 1
                && !walk.preparers.mesh_parts.contains_key(&dependency)
            {
                let model = sources
                    .assets
                    .load_model(&format!("/{dependency}"))
                    .map_err(|e| {
                        asset_error(&format!("растительность /{path}, модель /{dependency}"), e)
                    })?;
                walk.preparers
                    .mesh_parts
                    .insert(dependency.clone(), model.meshes.len());
            }
            if foliage.kind == Some(engine_terrain::TerrainFoliageKind::Mesh)
                && extensions != ["png"]
            {
                walk.preparers.lit.dependency(path, &dependency);
            }
            if extensions == ["png"] {
                let bytes = walk
                    .preparers
                    .snapshot
                    .terrain_png(sources.handle, &dependency)
                    .map_err(|e| e.context(format!("растительность /{path}")))?;
                if foliage.kind == Some(engine_terrain::TerrainFoliageKind::Card) {
                    walk.preparers.lit.dependency(path, &dependency);
                    walk.preparers
                        .lit
                        .card(&dependency, &bytes)
                        .map_err(|e| e.context(format!("растительность /{path}")))?;
                }
                engine_assets::decode_png(&bytes).map_err(|e| {
                    BuildError::input(format!("растительность /{path}, PNG /{dependency}: {e}"))
                })?;
            }
            note_dependency(
                walk.trace.as_deref_mut(),
                owner,
                path,
                &dependency,
                "ресурс растительности тирейна",
            );
            record_asset_recursive(
                usages,
                sources,
                &dependency,
                owner,
                list_archive,
                visited,
                walk,
            )
            .map_err(|error| {
                error.context(format!(
                    "растительность /{path}, тип {} → /{dependency}",
                    foliage.id
                ))
            })?;
        }
    }

    let mut layer_paths = BTreeSet::new();
    for layer in &desc.layers {
        for texture in [
            Some(layer.albedo.as_str()),
            layer.normal.as_deref(),
            layer.height.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let texture = VirtualPath::parse(texture).map_err(|error| {
                BuildError::input(format!(
                    "манифест тирейна /{path}: путь карты слоя неверен: {error}"
                ))
            })?;
            if !extension_is(texture.as_str(), "png") {
                return Err(BuildError::input(format!(
                    "манифест тирейна /{path}: карта слоя /{texture} должна иметь расширение .png"
                )));
            }
            layer_paths.insert(texture);
        }
    }

    let mut size = [0; 2];
    for texture_path in layer_paths {
        let [width, height] = {
            let bytes = walk
                .preparers
                .snapshot
                .terrain_png(sources.handle, &texture_path)
                .map_err(|e| e.context(format!("карта слоя из манифеста /{path}")))?;
            walk.preparers.lit.layer_dimensions(&bytes).map_err(|e| {
                BuildError::input(format!(
                    "PNG карты слоя /{texture_path} из манифеста /{path}: {e}"
                ))
            })?
        };
        size = [size[0].max(width), size[1].max(height)];
        note_dependency(
            walk.trace.as_deref_mut(),
            owner,
            path,
            &texture_path,
            "PNG карты слоя тирейна",
        );
        record_asset_recursive(
            usages,
            sources,
            &texture_path,
            owner,
            list_archive,
            visited,
            walk,
        )?;
    }
    walk.preparers.terrains.maps(path, size);
    walk.preparers.lit.terrain(
        |texture| {
            walk.preparers
                .snapshot
                .terrain_texture(sources.handle, texture)
        },
        path,
        desc,
        size,
    )
}

fn read_asset_text(
    sources: &AssetSources<'_>,
    path: &VirtualPath,
    label: &str,
) -> Result<String, BuildError> {
    let bytes = sources
        .handle
        .read_all(format!("/{path}"))
        .and_then(|request| request.wait())
        .map_err(|error| resource_error(&format!("{label} /{path}"), error))?;
    String::from_utf8(bytes)
        .map_err(|error| BuildError::input(format!("{label} /{path} должен быть UTF-8: {error}")))
}

fn add_explicit_archive(
    usages: &mut BTreeMap<VirtualPath, AssetUsage>,
    path: &VirtualPath,
    owner: &Owner,
    archive: String,
) {
    usages
        .entry(path.clone())
        .or_default()
        .explicit_archives
        .push((owner.clone(), archive));
}

/// Проверяет `params` lite-скриптов объектов `owner` (сцены или префаба) по схеме
/// `properties` их классов; схемы кэшируются по пути скрипта для всех документов.
fn validate_lite_params(
    objects: &[SceneObject],
    reference_objects: &[SceneObject],
    declared_assets: &[SceneAsset],
    owner: &str,
    handle: &ResourceHandle,
    schemas: &mut BTreeMap<VirtualPath, Option<ParamSchema>>,
) -> Result<(), BuildError> {
    let assets = declared_assets
        .iter()
        .map(|asset| asset.path.clone())
        .collect::<BTreeSet<_>>();
    for object in objects {
        for script in &object.lite_scripts {
            if !schemas.contains_key(&script.path) {
                let label = format!("/{}", script.path);
                let bytes = handle
                    .read_all(label.as_str())
                    .and_then(|request| request.wait())
                    .map_err(|error| resource_error(&format!("скрипт {label}"), error))?;
                let source = String::from_utf8(bytes).map_err(|error| {
                    BuildError::input(format!("скрипт {label} должен быть UTF-8: {error}"))
                })?;
                let schema =
                    read_lite_properties_with_timeout(&label, &source, LITE_PROPERTIES_TIMEOUT)
                        .map_err(BuildError::input)?;
                schemas.insert(script.path.clone(), schema);
            }
            if let Some(schema) = &schemas[&script.path] {
                let resolved = schema.resolve(&script.params).map_err(|error| {
                    BuildError::input(format!(
                        "{owner}, объект {:?}, скрипт /{}: {error}",
                        object.id, script.path
                    ))
                })?;
                validate_script_references(schema, &resolved, reference_objects, &assets).map_err(
                    |error| {
                        BuildError::input(format!(
                            "{owner}, объект {:?}, скрипт /{}: {error}",
                            object.id, script.path
                        ))
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// Checks resolved reference parameters against the complete document that owns a script.
pub(crate) fn validate_script_references(
    schema: &ParamSchema,
    params: &BTreeMap<String, ParamValue>,
    objects: &[SceneObject],
    assets: &BTreeSet<VirtualPath>,
) -> Result<(), String> {
    fn visit(
        kind: &ParamKind,
        value: &ParamValue,
        objects: &[SceneObject],
        assets: &BTreeSet<VirtualPath>,
    ) -> Result<(), String> {
        match (kind, value) {
            (ParamKind::Object, ParamValue::Object(id)) if !id.is_empty() => {
                if !objects.iter().any(|object| object.id == *id) {
                    return Err(format!("ссылка на отсутствующий объект {id:?}"));
                }
            }
            (ParamKind::Component(component), ParamValue::Object(id)) if !id.is_empty() => {
                let object = objects
                    .iter()
                    .find(|object| object.id == *id)
                    .ok_or_else(|| format!("ссылка на отсутствующий объект {id:?}"))?;
                if !has_component(object, component) {
                    return Err(format!(
                        "объект {id:?} не содержит компонент {}",
                        component.name()
                    ));
                }
            }
            (ParamKind::Asset(_), ParamValue::Asset(path)) => {
                if !assets.contains(path) {
                    return Err(format!(
                        "ссылка на ресурс /{} отсутствует в [[assets]]",
                        path.as_str()
                    ));
                }
            }
            (ParamKind::Array(element), ParamValue::Array(values)) => {
                for value in values {
                    visit(element, value, objects, assets)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    for spec in schema.specs() {
        if let Some(value) = params.get(&spec.name) {
            visit(&spec.kind, value, objects, assets)
                .map_err(|error| format!("параметр {:?}: {error}", spec.name))?;
        }
    }
    Ok(())
}

fn has_component(object: &SceneObject, component: &ComponentKind) -> bool {
    match component {
        ComponentKind::Transform => true,
        ComponentKind::Camera => object.camera.is_some(),
        ComponentKind::MeshRenderer => object.mesh_renderer.is_some(),
        ComponentKind::LodGroup => object.lod_group.is_some(),
        ComponentKind::DirectionalLight => object.directional_light.is_some(),
        ComponentKind::PointLight => object.point_light.is_some(),
        ComponentKind::SpotLight => object.spot_light.is_some(),
        ComponentKind::Projector => object.projector.is_some(),
        ComponentKind::Environment => object.environment.is_some(),
        ComponentKind::Collider => object.collider.is_some(),
        ComponentKind::RigidBody => object.rigid_body.is_some(),
        ComponentKind::CharacterController => object.character_controller.is_some(),
        ComponentKind::PlayerController => object.player_controller.is_some(),
        ComponentKind::NpcController => object.npc_controller.is_some(),
        ComponentKind::Vision => object.vision.is_some(),
        ComponentKind::Hearing => object.hearing.is_some(),
        ComponentKind::Joint => object.joint.is_some(),
        ComponentKind::AudioSource => object.audio_source.is_some(),
        ComponentKind::AudioZone => object.audio_zone.is_some(),
        ComponentKind::AcousticShape => object.acoustic_shape.is_some(),
        ComponentKind::AcousticProbes => object.acoustic_probes.is_some(),
        ComponentKind::Spline => object.spline.is_some(),
        ComponentKind::SplineMesh => object.spline_mesh.is_some(),
        ComponentKind::TrailRenderer => object.trail_renderer.is_some(),
        ComponentKind::Animator => object.animator.is_some(),
        ComponentKind::ParticleEmitter => object.particle_emitter.is_some(),
        ComponentKind::VolumetricFog => object.volumetric_fog.is_some(),
        ComponentKind::ReflectionProbe => object.reflection_probe.is_some(),
        ComponentKind::NetworkIdentity => object.network_identity.is_some(),
        ComponentKind::NetworkTransform => object.network_transform.is_some(),
        ComponentKind::UiCanvas => object.ui_canvas.is_some(),
        ComponentKind::Script(script) => {
            object
                .lite_scripts
                .iter()
                .any(|item| item.path.as_str() == script)
                || object.heavy_scripts.iter().any(|item| item.name == *script)
        }
    }
}

fn read_lite_properties_with_timeout(
    label: &str,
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
    let result = lite_properties(label, source, &interrupt);
    drop(done);
    let _ = watchdog.join();
    if interrupt.is_interrupted() {
        Err(format!(
            "чтение properties скрипта {label} превысило deadline {} мс",
            timeout.as_millis()
        ))
    } else {
        result.map_err(|error| error.to_string())
    }
}

fn validate_heavy_scripts_configured(
    settings: &ProjectSettings,
    heavy_scripts: &[HeavyScriptUse],
) -> Result<(), BuildError> {
    if settings.heavy_scripts.is_none()
        && let Some(script) = heavy_scripts.first()
    {
        return Err(BuildError::input(format!(
            "{} ссылается на heavy-скрипт {:?}, но в project.rveproject не задан heavy_scripts",
            script.owner, script.name
        )));
    }
    Ok(())
}

/// Назначение архивов и ветка, которая выбрала архив каждого ресурса.
type Assignments = (
    BTreeMap<VirtualPath, String>,
    BTreeMap<VirtualPath, ArchiveReason>,
);

/// Назначает архивы и возвращает вместе с ними ветку, которая выбрала каждый архив.
fn assign_archives(
    scenes: &[EnabledScene],
    usages: &BTreeMap<VirtualPath, AssetUsage>,
    base_paths: &BTreeSet<VirtualPath>,
    // Причина для файлов `base`, не являющихся сценами: AppIcon и таблицы строк.
    base_reasons: &BTreeMap<VirtualPath, ArchiveReason>,
) -> Result<Assignments, BuildError> {
    let mut assignments = BTreeMap::new();
    let mut reasons = BTreeMap::new();
    for path in usages
        .keys()
        .chain(base_paths.iter())
        .collect::<BTreeSet<_>>()
    {
        let usage = usages.get(path);
        if base_paths.contains(path) {
            let base_reason = base_reasons
                .get(path)
                .cloned()
                .unwrap_or(ArchiveReason::SceneFile);
            if let Some((owner, archive)) = usage.and_then(|usage| {
                usage
                    .explicit_archives
                    .iter()
                    .find(|(_, archive)| archive != "base")
            }) {
                let reason = match base_reason {
                    ArchiveReason::AppIcon => "AppIcon всегда должен находиться в base",
                    ArchiveReason::SaveMigration => {
                        "мигратор сохранений всегда должен находиться в base"
                    }
                    ArchiveReason::Splash => "сплешскрин всегда должен находиться в base",
                    ArchiveReason::StringTable { .. } => {
                        "таблица строк всегда должна находиться в base"
                    }
                    _ => "файл включённой сцены всегда должен находиться в base",
                };
                return Err(BuildError::input(format!(
                    "{reason}: /{path} явно назначен в архив {archive:?} ({})",
                    owner_label(owner, scenes)
                )));
            }
            assignments.insert((*path).clone(), "base".to_owned());
            reasons.insert((*path).clone(), base_reason);
            continue;
        }

        let usage = usage.expect("non-base paths are present in the usage map");
        // Запись сцены — решение автора: любой конфликт с ней, в том числе с записью тяжёлого
        // префаба, остаётся ошибкой. Записи только тяжёлых префабов (файл префаба и его
        // зависимости) при расхождении дают `shared`.
        if let Some(first) = usage
            .explicit_archives
            .iter()
            .find(|(owner, _)| matches!(owner, Owner::Scene(_)))
        {
            if let Some(second) = usage
                .explicit_archives
                .iter()
                .find(|(_, archive)| archive != &first.1)
            {
                return Err(BuildError::input(format!(
                    "ассет /{path} назначен в разные архивы {:?} ({}) и {:?} ({})",
                    first.1,
                    owner_label(&first.0, scenes),
                    second.1,
                    owner_label(&second.0, scenes)
                )));
            }
            assignments.insert((*path).clone(), first.1.clone());
            reasons.insert(
                (*path).clone(),
                ArchiveReason::Explicit {
                    owner: first.0.clone(),
                    archive: first.1.clone(),
                },
            );
            continue;
        }
        if let Some(first) = usage.explicit_archives.first() {
            let (archive, reason) = if usage
                .explicit_archives
                .iter()
                .all(|(_, archive)| archive == &first.1)
            {
                (
                    first.1.clone(),
                    ArchiveReason::Explicit {
                        owner: first.0.clone(),
                        archive: first.1.clone(),
                    },
                )
            } else {
                (
                    "shared".to_owned(),
                    ArchiveReason::ConflictingExplicit {
                        assignments: usage.explicit_archives.clone(),
                    },
                )
            };
            assignments.insert((*path).clone(), archive);
            reasons.insert((*path).clone(), reason);
            continue;
        }

        let (archive, reason) = if usage.scenes.len() == 1 {
            let scene_index = *usage.scenes.first().unwrap();
            let archive = format!("scene-{}", scenes[scene_index].stem);
            validate_scene_archive_name(&archive, &scenes[scene_index].path)?;
            let scene = scenes[scene_index].path.clone();
            (archive, ArchiveReason::SingleScene { scene })
        } else {
            let reason = if usage.scenes.is_empty() {
                ArchiveReason::NoScene
            } else {
                ArchiveReason::SharedScenes {
                    scenes: usage
                        .scenes
                        .iter()
                        .map(|index| scenes[*index].path.clone())
                        .collect(),
                }
            };
            ("shared".to_owned(), reason)
        };
        assignments.insert((*path).clone(), archive);
        reasons.insert((*path).clone(), reason);
    }
    validate_archive_names(assignments.values())?;
    Ok((assignments, reasons))
}

/// Метка владельца для сообщений об ошибках: «сцена /…» или «тяжёлый префаб /…».
fn owner_label(owner: &Owner, scenes: &[EnabledScene]) -> String {
    match owner {
        Owner::Scene(index) => format!("сцена /{}", scenes[*index].path),
        Owner::HeavyPrefab(path) => format!("тяжёлый префаб /{path}"),
    }
}

fn validate_scene_archive_name(archive: &str, scene: &VirtualPath) -> Result<(), BuildError> {
    if !valid_archive_name(archive) {
        return Err(BuildError::input(format!(
            "имя архива {archive:?}, полученное из имени сцены /{}, недопустимо; используйте ASCII-буквы, цифры, _ или - и длину до 64 символов",
            scene
        )));
    }
    Ok(())
}

fn validate_archive_names<'a>(names: impl Iterator<Item = &'a String>) -> Result<(), BuildError> {
    let mut folded_names = BTreeMap::<String, String>::new();
    for name in names {
        if name != "base" && name != "shared" && !valid_archive_name(name) {
            return Err(BuildError::input(format!(
                "недопустимое имя архива {name:?}; допустимы 1–64 ASCII-букв, цифр, _ и -"
            )));
        }
        let folded = name.to_ascii_lowercase();
        if let Some(previous) = folded_names.get(&folded)
            && previous != name
        {
            return Err(BuildError::input(format!(
                "имена архивов {previous:?} и {name:?} различаются только регистром"
            )));
        }
        folded_names.insert(folded, name.clone());
    }
    Ok(())
}

fn archive_order(assignments: &BTreeMap<VirtualPath, String>) -> Vec<String> {
    let mut names = assignments.values().cloned().collect::<BTreeSet<_>>();
    names.remove("base");
    let has_shared = names.remove("shared");
    let mut archives = vec!["base".to_owned()];
    if has_shared {
        archives.push("shared".to_owned());
    }
    archives.extend(names);
    archives
}

fn valid_archive_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        && !is_reserved_windows_name(name)
}

fn is_reserved_windows_name(name: &str) -> bool {
    let device = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            device.strip_prefix(prefix).is_some_and(|number| {
                number.len() == 1 && (b'1'..=b'9').contains(&number.as_bytes()[0])
            })
        })
}

/// Таблицы строк `[localization]`: путь каждого языка проверяется как обычный файл Assets и
/// разбирается тем же парсером, что и в игре.
fn string_tables(
    settings: &ProjectSettings,
    assets_dir: &Path,
) -> Result<Vec<(String, VirtualPath)>, BuildError> {
    let Some(localization) = &settings.localization else {
        return Ok(Vec::new());
    };
    let mut tables = Vec::with_capacity(localization.tables.len());
    for (language, path) in &localization.tables {
        let path = VirtualPath::parse(path).map_err(|error| {
            BuildError::input(format!("таблица строк языка {language:?}: {error}"))
        })?;
        let file = require_asset_file(assets_dir, &path)?;
        let text = read_project_text(&file)?;
        StringTable::parse(&format!("/{path}"), &text)
            .map_err(|error| BuildError::input(format!("таблица строк: {error}")))?;
        tables.push((language.clone(), path));
    }
    Ok(tables)
}

fn read_project_text(path: &Path) -> Result<String, BuildError> {
    let bytes = fs::read(path).map_err(|error| project_file_error(path, error))?;
    String::from_utf8(bytes).map_err(|error| {
        BuildError::input(format!(
            "файл {} должен быть UTF-8: {error}",
            path.display()
        ))
    })
}

fn project_file_error(path: &Path, error: std::io::Error) -> BuildError {
    if error.kind() == std::io::ErrorKind::NotFound {
        BuildError::input(format!("обязательный файл не найден: {}", path.display()))
    } else {
        BuildError::operational(format!("не удалось прочитать {}: {error}", path.display()))
    }
}

/// Ошибка файла ресурса: отсутствующий файл называет виртуальный путь, а не только путь ФС.
fn asset_file_error(path: &VirtualPath, source: &Path, error: std::io::Error) -> BuildError {
    if error.kind() == std::io::ErrorKind::NotFound {
        BuildError::input(format!("ресурс /{path} не найден ({})", source.display()))
    } else {
        project_file_error(source, error)
    }
}

pub(super) fn require_asset_file(root: &Path, path: &VirtualPath) -> Result<PathBuf, BuildError> {
    let source = root.join(path.as_str());
    let metadata =
        fs::symlink_metadata(&source).map_err(|error| asset_file_error(path, &source, error))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(BuildError::input(format!(
            "ресурс /{path} должен быть обычным файлом без symlink"
        )));
    }
    let canonical_root = fs::canonicalize(root).map_err(|error| project_file_error(root, error))?;
    let canonical_root = normalize_project_path(&canonical_root)?;
    let canonical_source =
        fs::canonicalize(&source).map_err(|error| asset_file_error(path, &source, error))?;
    let canonical_source = normalize_project_path(&canonical_source)?;
    if !canonical_source.starts_with(&canonical_root) {
        return Err(BuildError::input(format!(
            "ресурс /{path} выходит за пределы Assets"
        )));
    }
    Ok(canonical_source)
}

fn normalize_project_path(path: &Path) -> Result<PathBuf, BuildError> {
    strip_windows_verbatim_prefix(path).map_err(|error| {
        BuildError::input(format!(
            "неподдерживаемая форма Windows-пути {}: {error}",
            path.display()
        ))
    })
}

fn resource_error(context: &str, error: ResourceError) -> BuildError {
    resource_error_ref(context, &error)
}

fn resource_error_ref(context: &str, error: &ResourceError) -> BuildError {
    let missing = matches!(
        &error,
        ResourceError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound
    );
    if missing || error.kind() == ResourceErrorKind::NotFound {
        BuildError::input(format!("{context}: ресурс не найден ({error})"))
    } else if error.kind() == ResourceErrorKind::Io {
        BuildError::operational(format!("{context}: {error}"))
    } else {
        BuildError::input(format!("{context}: {error}"))
    }
}

pub(crate) fn asset_error(context: &str, error: AssetError) -> BuildError {
    match error {
        AssetError::Io { error, .. } => {
            if let Some(resource) = error
                .get_ref()
                .and_then(|source| source.downcast_ref::<ResourceError>())
            {
                resource_error_ref(context, resource)
            } else if error.kind() == std::io::ErrorKind::NotFound {
                BuildError::input(format!("{context}: {error}"))
            } else {
                BuildError::operational(format!("{context}: {error}"))
            }
        }
        error => BuildError::input(format!("{context}: {error}")),
    }
}

fn extension_is(path: &str, extension: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|found| found.eq_ignore_ascii_case(extension))
}

#[cfg(test)]
mod tests {
    use super::{
        ArchiveReason, AssetUsage, EnabledScene, HeavyScriptUse, Owner, ScriptReferenceContext,
        assign_archives, validate_heavy_scripts_configured,
    };
    use engine_files::VirtualPath;
    use engine_project::ProjectSettings;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    #[test]
    fn heavy_scene_reference_requires_a_scripts_library_setting() {
        let settings = ProjectSettings::parse(
            "id = \"demo\"\nname = \"Demo\"\nversion = \"1\"\n[[scenes]]\npath = \"scenes/main.rvescene\"\n",
        )
        .unwrap();
        let error = validate_heavy_scripts_configured(
            &settings,
            &[HeavyScriptUse {
                owner: "сцена /scenes/main.rvescene".to_owned(),
                object: "mesh".to_owned(),
                name: "Bobber".to_owned(),
                params: BTreeMap::new(),
                references: Arc::new(ScriptReferenceContext::default()),
            }],
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("/scenes/main.rvescene"));
        assert!(error.to_string().contains("Bobber"));
        assert!(error.to_string().contains("heavy_scripts"));
    }

    fn scenes() -> Vec<EnabledScene> {
        vec![
            EnabledScene {
                path: path("/scenes/main.rvescene"),
                stem: "main".to_owned(),
            },
            EnabledScene {
                path: path("/scenes/second.rvescene"),
                stem: "second".to_owned(),
            },
        ]
    }

    #[test]
    fn explicit_assignment_wins_and_default_uses_scene_membership() {
        let mut usages = BTreeMap::new();
        usages.insert(
            path("/models/one.fbx"),
            AssetUsage {
                scenes: BTreeSet::from([0]),
                explicit_archives: Vec::new(),
            },
        );
        usages.insert(
            path("/models/shared.fbx"),
            AssetUsage {
                scenes: BTreeSet::from([0, 1]),
                explicit_archives: Vec::new(),
            },
        );
        usages.insert(
            path("/models/props.fbx"),
            AssetUsage {
                scenes: BTreeSet::from([1]),
                explicit_archives: vec![(Owner::Scene(1), "props".to_owned())],
            },
        );
        let (assignments, _) =
            assign_archives(&scenes(), &usages, &BTreeSet::new(), &BTreeMap::new()).unwrap();
        assert_eq!(assignments[&path("/models/one.fbx")], "scene-main");
        assert_eq!(assignments[&path("/models/shared.fbx")], "shared");
        assert_eq!(assignments[&path("/models/props.fbx")], "props");
    }

    #[test]
    fn rejects_conflicting_explicit_assignments_with_both_scenes() {
        let asset = path("/textures/shared.png");
        let usages = BTreeMap::from([(
            asset,
            AssetUsage {
                scenes: BTreeSet::from([0, 1]),
                explicit_archives: vec![
                    (Owner::Scene(0), "first".to_owned()),
                    (Owner::Scene(1), "second".to_owned()),
                ],
            },
        )]);
        let error =
            assign_archives(&scenes(), &usages, &BTreeSet::new(), &BTreeMap::new()).unwrap_err();
        assert!(error.to_string().contains("/scenes/main.rvescene"));
        assert!(error.to_string().contains("/scenes/second.rvescene"));
    }

    #[test]
    fn rejects_archive_names_that_collide_without_case_sensitivity() {
        let usages = BTreeMap::from([
            (
                path("/models/one.fbx"),
                AssetUsage {
                    scenes: BTreeSet::from([0]),
                    explicit_archives: vec![(Owner::Scene(0), "Props".to_owned())],
                },
            ),
            (
                path("/models/two.fbx"),
                AssetUsage {
                    scenes: BTreeSet::from([1]),
                    explicit_archives: vec![(Owner::Scene(1), "props".to_owned())],
                },
            ),
        ]);
        let error =
            assign_archives(&scenes(), &usages, &BTreeSet::new(), &BTreeMap::new()).unwrap_err();
        assert!(error.to_string().contains("Props"));
        assert!(error.to_string().contains("props"));
    }

    #[test]
    fn keeps_app_icon_in_base_and_rejects_an_explicit_other_archive() {
        let icon = path("/icons/app.png");
        let usages = BTreeMap::from([(
            icon.clone(),
            AssetUsage {
                scenes: BTreeSet::from([0]),
                explicit_archives: vec![(Owner::Scene(0), "props".to_owned())],
            },
        )]);
        let error = assign_archives(
            &scenes(),
            &usages,
            &BTreeSet::from([icon.clone()]),
            &BTreeMap::from([(icon.clone(), ArchiveReason::AppIcon)]),
        )
        .unwrap_err();
        assert!(error.to_string().contains("AppIcon"));
        assert!(error.to_string().contains("/scenes/main.rvescene"));
    }

    #[test]
    fn rejects_a_default_archive_name_derived_from_an_invalid_scene_stem() {
        let scene = EnabledScene {
            path: path("/scenes/bad scene.rvescene"),
            stem: "bad scene".to_owned(),
        };
        let usages = BTreeMap::from([(
            path("/scripts/one.lua"),
            AssetUsage {
                scenes: BTreeSet::from([0]),
                explicit_archives: Vec::new(),
            },
        )]);
        let error =
            assign_archives(&[scene], &usages, &BTreeSet::new(), &BTreeMap::new()).unwrap_err();
        assert!(error.to_string().contains("scene-bad scene"));
        assert!(error.to_string().contains("имени сцены"));
    }
}

#[cfg(test)]
mod lite_params_tests {
    use super::{prepare_project, read_lite_properties_with_timeout};
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use engine_scene::{ComponentKind, SceneObject, UiCanvasComponent};
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, Instant};

    const SCRIPT: &str =
        "return { properties = { speed = { type = \"float\", default = 30, min = 0 } } }\n";

    #[test]
    fn character_component_references_distinguish_roles_and_senses() {
        let player = SceneObject {
            player_controller: Some(Default::default()),
            hearing: Some(Default::default()),
            ..Default::default()
        };
        let npc = SceneObject {
            npc_controller: Some(Default::default()),
            vision: Some(Default::default()),
            ..Default::default()
        };
        for (name, present, absent) in [
            ("player_controller", &player, &npc),
            ("npc_controller", &npc, &player),
            ("hearing", &player, &npc),
            ("vision", &npc, &player),
        ] {
            let kind = ComponentKind::parse(name).unwrap();
            assert!(super::has_component(present, &kind));
            assert!(!super::has_component(absent, &kind));
        }
    }

    #[test]
    fn ui_canvas_is_available_to_component_reference_parameters() {
        let object = SceneObject {
            ui_canvas: Some(UiCanvasComponent {
                document: VirtualPath::parse("/ui/hud.rveui").unwrap(),
                visible: true,
                layer: None,
            }),
            ..SceneObject::default()
        };
        assert!(super::has_component(&object, &ComponentKind::UiCanvas));
        assert!(!super::has_component(&object, &ComponentKind::AudioZone));

        let mut with_zone = object;
        with_zone.audio_zone = Some(engine_scene::AudioZoneComponent::default());
        assert!(super::has_component(&with_zone, &ComponentKind::AudioZone));
    }

    fn project(root: &Path, params: &str) {
        let assets = root.join("Assets");
        fs::create_dir_all(assets.join("scripts")).unwrap();
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        fs::write(assets.join("scripts/rotate.lua"), SCRIPT).unwrap();
        fs::write(
            assets.join("main.rvescene"),
            format!(
                "[[assets]]\npath = \"/scripts/rotate.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects.lite_scripts]]\npath = \"/scripts/rotate.lua\"\nparams = {params}\n"
            ),
        )
        .unwrap();
    }

    fn reference_project(
        root: &Path,
        target: &str,
        target_has_camera: bool,
        model: &str,
        declare_model: bool,
    ) {
        let assets = root.join("Assets");
        fs::create_dir_all(assets.join("scripts")).unwrap();
        fs::create_dir_all(assets.join("scripts")).unwrap();
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        fs::write(
            assets.join("scripts/rotate.lua"),
            r#"return { properties = {
                target = { type = "component", component = "camera" },
                model = { type = "asset", asset = "script" },
            } }"#,
        )
        .unwrap();
        fs::write(assets.join("scripts/extra.lua"), "return {}\n").unwrap();
        let target_camera = if target_has_camera {
            "[objects.camera]\n"
        } else {
            ""
        };
        let model_asset = if declare_model {
            "[[assets]]\npath = \"/scripts/extra.lua\"\n"
        } else {
            ""
        };
        fs::write(
            assets.join("main.rvescene"),
            format!(
                "[[assets]]\npath = \"/scripts/rotate.lua\"\n{model_asset}[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects.lite_scripts]]\npath = \"/scripts/rotate.lua\"\nparams = {{ target = {{ object = {target:?} }}, model = {{ asset = {model:?} }} }}\n[[objects]]\nid = \"target\"\n{target_camera}"
            ),
        )
        .unwrap();
    }

    #[test]
    fn lite_params_are_checked_against_the_script_schema() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-params").unwrap();
        project(root.path(), "{ speed = 90 }");
        prepare_project(root.path()).unwrap();
        for params in ["{ speed = -1.0 }", "{ speed = \"fast\" }", "{ spin = 1 }"] {
            project(root.path(), params);
            let error = prepare_project(root.path()).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{params}: {error}");
            assert!(error.to_string().contains("\"camera\""), "{error}");
            assert!(error.to_string().contains("/scripts/rotate.lua"), "{error}");
        }
    }

    #[test]
    fn save_migration_is_packed_even_though_no_scene_references_it() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-save").unwrap();
        project(root.path(), "{ speed = 90 }");
        let settings = root.path().join("project.rveproject");
        let mut contents = fs::read_to_string(&settings).unwrap();
        contents.push_str("[save]\nversion = 2\nmigration = \"/scripts/save_migration.lua\"\n");
        fs::write(&settings, contents).unwrap();

        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{error}");
        assert!(
            error.to_string().contains("/scripts/save_migration.lua"),
            "{error}"
        );

        fs::write(
            root.path().join("Assets/scripts/save_migration.lua"),
            "return { migrate = function(_, values) return values end }\n",
        )
        .unwrap();
        let build = prepare_project(root.path()).unwrap();
        let migration = VirtualPath::parse("/scripts/save_migration.lua").unwrap();
        assert!(build.files.contains_key(&migration));
        assert_eq!(build.assignments[&migration], "base");
    }

    #[test]
    fn splash_files_are_packed_into_base_only_while_splash_screens_are_active() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-splash").unwrap();
        project(root.path(), "{ speed = 90 }");
        let settings = root.path().join("project.rveproject");
        let mut contents = fs::read_to_string(&settings).unwrap();
        contents.push_str(
            "[splash]\nenabled = false\n\n[[splash.items]]\npath = \"/splash/logo.png\"\n\n[[splash.items]]\npath = \"/splash/intro.mp4\"\n",
        );
        fs::write(&settings, &contents).unwrap();
        let logo = VirtualPath::parse("/splash/logo.png").unwrap();
        let intro = VirtualPath::parse("/splash/intro.mp4").unwrap();

        let build = prepare_project(root.path()).unwrap();
        assert!(!build.files.contains_key(&logo));

        fs::write(
            &settings,
            contents.replace("enabled = false", "enabled = true"),
        )
        .unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{error}");
        assert!(error.to_string().contains("/splash/logo.png"), "{error}");

        let splash = root.path().join("Assets/splash");
        fs::create_dir_all(&splash).unwrap();
        fs::write(splash.join("logo.png"), b"not a png").unwrap();
        fs::write(splash.join("intro.mp4"), b"video").unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert!(
            error.to_string().contains("сплешскрин /splash/logo.png"),
            "{error}"
        );

        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[255; 4]).unwrap();
        writer.finish().unwrap();
        fs::write(splash.join("logo.png"), png).unwrap();
        let build = prepare_project(root.path()).unwrap();
        for path in [&logo, &intro] {
            assert!(build.files.contains_key(path), "{path}");
            assert_eq!(build.assignments[path], "base");
        }
    }

    #[test]
    fn lite_reference_params_require_targets_components_and_declared_assets() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-refs").unwrap();
        reference_project(root.path(), "target", true, "/scripts/extra.lua", true);
        prepare_project(root.path()).unwrap();

        for (target, has_camera, model, declare_model, expected) in [
            ("missing", true, "/scripts/extra.lua", true, "missing"),
            ("target", false, "/scripts/extra.lua", true, "camera"),
            ("target", true, "/scripts/missing.lua", false, "[[assets]]"),
        ] {
            reference_project(root.path(), target, has_camera, model, declare_model);
            let error = prepare_project(root.path()).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{error}");
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn malformed_properties_are_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-params").unwrap();
        project(root.path(), "{}");
        fs::write(
            root.path().join("Assets/scripts/rotate.lua"),
            "return { properties = { speed = { type = \"double\" } } }\n",
        )
        .unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("rotate.lua"), "{error}");
    }

    #[test]
    fn unbounded_lite_properties_are_interrupted_at_the_deadline() {
        let started = Instant::now();
        let error = read_lite_properties_with_timeout(
            "loop.lua",
            "while true do end",
            Duration::from_millis(20),
        )
        .unwrap_err();

        assert!(error.contains("deadline"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

fn scene_world(path: &VirtualPath, document: &SceneDocument) -> Result<World, BuildError> {
    World::from_document(document)
        .map_err(|error| BuildError::input(format!("ошибка мира сцены /{path}: {error}")))
}

struct DocumentReader<'a> {
    handle: &'a ResourceHandle,
    revisions: BTreeMap<VirtualPath, Revision>,
    failure: Option<BuildError>,
}

impl DocumentReader<'_> {
    fn expand_scene(
        &mut self,
        assets_dir: &Path,
        path: &VirtualPath,
        mut observe: impl FnMut(&VirtualPath, &SceneDocument),
    ) -> Result<Expansion, BuildError> {
        require_asset_file(assets_dir, path)?;
        let source = self
            .text(path)
            .map_err(|e| self.error(format!("сцена /{path}: {e}")))?;
        let document = SceneDocument::parse(format!("/{path}"), &source)
            .map_err(|error| BuildError::input(format!("ошибка сцены /{path}: {error}")))?;
        observe(path, &document);
        expand(&document, &mut |prefab: &VirtualPath| {
            let loaded = self.load(prefab)?;
            observe(prefab, &loaded);
            Ok(loaded)
        })
        .map_err(|error| self.error(format!("ошибка сцены /{path}: {error}")))
    }

    fn error(&mut self, message: String) -> BuildError {
        self.failure.take().map_or_else(
            || BuildError::input(message.clone()),
            |error| error.context(&message),
        )
    }

    fn load(&mut self, path: &VirtualPath) -> Result<SceneDocument, SceneError> {
        let label = format!("/{path}");
        let text = self.text(path).map_err(|message| SceneError {
            source: label.clone(),
            object_id: None,
            message,
        })?;
        SceneDocument::parse_prefab(label, &text)
    }

    fn text(&mut self, path: &VirtualPath) -> Result<String, String> {
        let label = format!("/{path}");
        let bytes = self
            .handle
            .read_all(label.as_str())
            .and_then(|r| r.wait())
            .map_err(|error| {
                self.failure = Some(resource_error(&label, error));
                format!("не удалось прочитать {label}")
            })?;
        let revision = Revision::of(&bytes);
        self.revisions
            .entry(path.clone())
            .or_insert(revision)
            .check(path, revision)
            .map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|utf8| format!("файл должен быть UTF-8: {utf8}"))
    }
}

#[cfg(test)]
mod prefab_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn project(root: &Path) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n[[scenes]]\npath = \"/scenes/second.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        // Общий префаб с вложенным; второй используется только main.
        write(
            root,
            "prefabs/lamp.rveprefab",
            "[[assets]]\npath = \"/prefabs/bulb.rveprefab\"\n[[assets]]\npath = \"/scripts/rotate.lua\"\n[[objects]]\nid = \"post\"\n[[objects.lite_scripts]]\npath = \"/scripts/rotate.lua\"\n[[instances]]\nid = \"bulb\"\nparent = \"post\"\nprefab = \"/prefabs/bulb.rveprefab\"\n",
        );
        write(
            root,
            "prefabs/bulb.rveprefab",
            "[[objects]]\nid = \"glass\"\n",
        );
        write(
            root,
            "prefabs/sign.rveprefab",
            "[[objects]]\nid = \"board\"\n",
        );
        write(
            root,
            "scripts/rotate.lua",
            "return { properties = { speed = { type = \"float\", default = 1 } } }\n",
        );
        let lamp = "[[instances]]\nid = \"lamp\"\nprefab = \"/prefabs/lamp.rveprefab\"\n";
        write(
            root,
            "scenes/main.rvescene",
            &format!(
                "[[assets]]\npath = \"/prefabs/lamp.rveprefab\"\n[[assets]]\npath = \"/prefabs/sign.rveprefab\"\n{CAMERA}{lamp}[[instances]]\nid = \"sign\"\nprefab = \"/prefabs/sign.rveprefab\"\n"
            ),
        );
        write(
            root,
            "scenes/second.rvescene",
            &format!("[[assets]]\npath = \"/prefabs/lamp.rveprefab\"\n{CAMERA}{lamp}"),
        );
    }

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    #[test]
    fn physics_materials_are_validated_and_packed_with_their_scene() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-physics-material").unwrap();
        fs::write(
            root.path().join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.path().join("bootstrap.rves"), "").unwrap();
        write(
            root.path(),
            "scenes/main.rvescene",
            &format!(
                "[[assets]]\npath = \"/materials/ice.rvephysmat\"\n{CAMERA}[[objects]]\nid = \"ball\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\nmaterial = \"/materials/ice.rvephysmat\"\n"
            ),
        );
        write(
            root.path(),
            "materials/ice.rvephysmat",
            "static_friction = 0.05\n",
        );
        let build = prepare_project(root.path()).unwrap();
        assert!(build.files.contains_key(&path("/materials/ice.rvephysmat")));

        write(
            root.path(),
            "materials/ice.rvephysmat",
            "static_friction = -1.0\n",
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert!(error.to_string().contains("static_friction"), "{error}");
    }

    #[test]
    fn prefabs_and_their_resources_are_packed_by_scene_membership() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab").unwrap();
        project(root.path());
        let build = prepare_project(root.path()).unwrap();
        let archive = |value: &str| build.assignments[&path(value)].as_str();
        assert_eq!(archive("/prefabs/lamp.rveprefab"), "shared");
        assert_eq!(archive("/prefabs/bulb.rveprefab"), "shared");
        assert_eq!(archive("/scripts/rotate.lua"), "shared");
        assert_eq!(archive("/prefabs/sign.rveprefab"), "scene-main");
        assert!(build.files.contains_key(&path("/prefabs/bulb.rveprefab")));
    }

    #[test]
    fn navigation_reloads_one_scene_at_a_time_with_shared_nested_prefabs() {
        let dir = TempDir::create(&std::env::temp_dir(), "rve-build-nav-prefabs").unwrap();
        let root = dir.path();
        project(root);
        let lamp = path("/prefabs/lamp.rveprefab");
        let bulb = path("/prefabs/bulb.rveprefab");
        write(
            root,
            bulb.as_str(),
            "[[objects]]\nid='floor'\n[objects.collider]\nshape='box'\nhalf_extents=[4.0,0.5,4.0]\n",
        );
        for name in ["main", "second"] {
            let file = root.join(format!("Assets/scenes/{name}.rvescene"));
            let text = fs::read_to_string(&file).unwrap();
            fs::write(file, format!("[navigation]\n{text}")).unwrap();
        }

        let (check, trace) = super::prepare_project_traced(root).unwrap();
        assert!(!root.join(".rve").exists());
        assert_eq!(trace.roots.len(), 2);
        assert_eq!(check.assignments[&bulb], "shared");
        let build = super::prepare_project_for_build(root).unwrap();
        assert_eq!(check.assignments, build.assignments);
        for (index, name) in ["main", "second"].into_iter().enumerate() {
            let owner = super::Owner::Scene(index);
            let scene = path(&format!("/scenes/{name}.rvescene"));
            let nav = path(&format!("/scenes/{name}.rvenav"));
            assert_eq!(trace.roots[index], (owner.clone(), scene.clone()));
            for (from, to) in [(&scene, &lamp), (&lamp, &bulb), (&scene, &nav)] {
                assert!(
                    trace
                        .edges_from(&owner, from)
                        .iter()
                        .any(|edge| &edge.to == to)
                );
            }
            assert_eq!(check.assignments[&nav], format!("scene-{name}"));
            assert!(!check.files.contains_key(&nav));
            let bytes = fs::read(&build.files[&nav]).unwrap();
            let mesh = engine_nav_scene::load(&bytes, None).unwrap();
            assert!(
                mesh.find_path([-2.0, 0.5, 0.0].into(), [2.0, 0.5, 0.0].into())
                    .is_ok()
            );
        }
    }

    #[test]
    fn script_params_inside_prefabs_are_checked() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab").unwrap();
        project(root.path());
        let lamp = "[[instances]]\nid = \"lamp\"\nprefab = \"/prefabs/lamp.rveprefab\"\n[[instances.overrides]]\ntarget = \"post\"\nlite_params = [{ path = \"/scripts/rotate.lua\", params = { spin = 1 } }]\n";
        write(
            root.path(),
            "scenes/second.rvescene",
            &format!("[[assets]]\npath = \"/prefabs/lamp.rveprefab\"\n{CAMERA}{lamp}"),
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("lamp"), "{error}");
    }

    #[test]
    fn a_missing_prefab_is_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab").unwrap();
        project(root.path());
        fs::remove_file(root.path().join("Assets/prefabs/bulb.rveprefab")).unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("bulb.rveprefab"), "{error}");
    }
}

#[cfg(test)]
mod unused_prefab_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
    const SPARK_SCRIPT: &str =
        "return { properties = { speed = { type = \"float\", default = 1 } } }\n";

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Сцена объявляет `spark` в `[[assets]]` без экземпляров. `spark` тянет скрипт и вложенный
    /// `glow`; `unused` в сцене не упомянут. `max_line` добавляется в запись префаба сцены.
    fn project(root: &Path, speed: &str, max_line: &str) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        write(root, "scripts/spark.lua", SPARK_SCRIPT);
        write(
            root,
            "prefabs/glow.rveprefab",
            "[[objects]]\nid = \"light\"\n",
        );
        write(
            root,
            "prefabs/spark.rveprefab",
            &format!(
                "[[assets]]\npath = \"/scripts/spark.lua\"\n[[assets]]\npath = \"/prefabs/glow.rveprefab\"\n[[objects]]\nid = \"spark\"\n[[objects.lite_scripts]]\npath = \"/scripts/spark.lua\"\nparams = {speed}\n[[instances]]\nid = \"glow\"\nparent = \"spark\"\nprefab = \"/prefabs/glow.rveprefab\"\n"
            ),
        );
        write(
            root,
            "prefabs/unused.rveprefab",
            "[[objects]]\nid = \"junk\"\n",
        );
        write(
            root,
            "scenes/main.rvescene",
            &format!("[[assets]]\npath = \"/prefabs/spark.rveprefab\"\n{max_line}{CAMERA}"),
        );
    }

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    #[test]
    fn fast_prefab_without_instance_is_packed_with_its_dependencies() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-unused").unwrap();
        project(root.path(), "{ speed = 2 }", "");
        let build = prepare_project(root.path()).unwrap();
        let archive = |value: &str| build.assignments.get(&path(value)).map(String::as_str);
        assert_eq!(archive("/prefabs/spark.rveprefab"), Some("scene-main"));
        assert_eq!(archive("/scripts/spark.lua"), Some("scene-main"));
        assert_eq!(archive("/prefabs/glow.rveprefab"), Some("scene-main"));
        assert!(build.files.contains_key(&path("/scripts/spark.lua")));
    }

    #[test]
    fn prefab_files_that_no_scene_declares_are_not_packed() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-unused").unwrap();
        project(root.path(), "{ speed = 2 }", "");
        let build = prepare_project(root.path()).unwrap();
        assert!(
            !build
                .assignments
                .contains_key(&path("/prefabs/unused.rveprefab"))
        );
        assert!(!build.files.contains_key(&path("/prefabs/unused.rveprefab")));
    }

    #[test]
    fn invalid_lite_params_inside_an_unused_fast_prefab_are_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-unused").unwrap();
        project(root.path(), "{ speed = \"fast\" }", "");
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("/prefabs/spark.rveprefab"),
            "{error}"
        );
        assert!(error.to_string().contains("/scripts/spark.lua"), "{error}");
    }

    #[test]
    fn max_instances_stays_in_the_packed_scene_and_must_be_positive() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-unused").unwrap();
        project(root.path(), "{ speed = 2 }", "max_instances = 100\n");
        let build = prepare_project(root.path()).unwrap();
        let source = fs::read(root.path().join("Assets/scenes/main.rvescene")).unwrap();
        assert_eq!(
            fs::read(&build.files[&path("/scenes/main.rvescene")]).unwrap(),
            source
        );

        project(root.path(), "{ speed = 2 }", "max_instances = 0\n");
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("max_instances"), "{error}");
    }
}

#[cfg(test)]
mod heavy_prefab_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    const SPIN_SCRIPT: &str =
        "return { properties = { speed = { type = \"float\", default = 1 } } }\n";
    const TOWER_BODY: &str = "[[assets]]\npath = \"/scripts/spin.lua\"\n[[assets]]\npath = \"/textures/tower.png\"\n[[objects]]\nid = \"tower\"\n[[objects.lite_scripts]]\npath = \"/scripts/spin.lua\"\nparams = { speed = 2 }\n";
    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    /// Проект с одной сценой, в которой есть `scene_assets`, и префабом `/prefabs/tower.rveprefab`.
    /// `list` — содержимое `prefabs.rveprefabs`; `None` означает отсутствие файла.
    fn project(root: &Path, scene_assets: &str, list: Option<&str>) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        if let Some(list) = list {
            fs::write(root.join("prefabs.rveprefabs"), list).unwrap();
        }
        write(
            root,
            "scenes/main.rvescene",
            &format!("{scene_assets}[[objects]]\nid = \"camera\"\n[objects.camera]\n"),
        );
        write(root, "scripts/spin.lua", SPIN_SCRIPT);
        write(root, "textures/tower.png", "texture");
        write(root, "prefabs/tower.rveprefab", TOWER_BODY);
    }

    fn script_reference_project(root: &Path, target: &str) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        write(
            root,
            "scenes/main.rvescene",
            &format!("[[assets]]\npath = \"/prefabs/spawn.rveprefab\"\n{CAMERA}"),
        );
        write(
            root,
            "scripts/ref.lua",
            "return { properties = { target = { type = \"object\" } } }\n",
        );
        write(
            root,
            "prefabs/spawn.rveprefab",
            &format!(
                "[[assets]]\npath = \"/scripts/ref.lua\"\n[[objects]]\nid = \"root\"\n[[objects.lite_scripts]]\npath = \"/scripts/ref.lua\"\nparams = {{ target = {{ object = {target:?} }} }}\n[[objects]]\nid = \"child\"\nparent = \"root\"\n"
            ),
        );
    }

    #[test]
    fn spawn_prefab_script_references_use_template_object_ids() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab-refs").unwrap();
        script_reference_project(root.path(), "child");
        prepare_project(root.path()).unwrap();

        script_reference_project(root.path(), "ghost");
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{error}");
        assert!(error.to_string().contains("ghost"), "{error}");
        assert!(error.to_string().contains("пределы префаба"), "{error}");
    }

    #[test]
    fn fast_and_heavy_decal_prefabs_validate_and_pack_material_dependencies() {
        for heavy in [false, true] {
            let root = TempDir::create(&std::env::temp_dir(), "rve-build-decal").unwrap();
            let prefab = "path = '/prefabs/stamp.rveprefab'\n";
            let scene = if heavy {
                String::new()
            } else {
                format!("[[assets]]\n{prefab}")
            };
            let list = format!("[[prefabs]]\n{prefab}archive = 'stamps'\nmax_instances = 3\n");
            project(root.path(), &scene, heavy.then_some(list.as_str()));
            write(
                root.path(),
                "prefabs/stamp.rveprefab",
                r#"
[[assets]]
path = "/stamp.rvemat"
[[objects]]
id = "projector"
[objects.decal]
size = [1.0, 1.0, 1.0]
material = "/stamp.rvemat"
"#,
            );
            write(root.path(), "stamp.rvemat", "shader = '/custom.rveshader'");
            let error = prepare_project(root.path()).unwrap_err();
            assert_eq!(error.exit_code(), 2);
            assert!(error.to_string().contains("decal.material"), "{error}");
            write(
                root.path(),
                "stamp.rvemat",
                "[properties]\nbase_color_texture='/stamp.png'",
            );
            let missing = prepare_project(root.path()).unwrap_err();
            assert!(missing.to_string().contains("stamp.png"), "{missing}");
            write(root.path(), "stamp.png", "packed texture bytes");
            let build = prepare_project(root.path()).unwrap();
            let archive = if heavy { "stamps" } else { "scene-main" };
            for asset in ["/stamp.rvemat", "/stamp.png"] {
                assert_eq!(build.assignments[&path(asset)], archive);
            }
        }
    }

    #[test]
    fn heavy_prefab_is_packed_with_its_archive_and_dependencies() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some(
                "[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\nmax_instances = 3\n",
            ),
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(build.prefabs.prefabs.len(), 1);
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "towers"
        );
        assert_eq!(build.assignments[&path("/textures/tower.png")], "towers");
        assert_eq!(build.assignments[&path("/scripts/spin.lua")], "towers");
        assert!(build.files.contains_key(&path("/prefabs/tower.rveprefab")));
    }

    #[test]
    fn heavy_prefab_without_archive_goes_to_shared() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\n"),
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "shared"
        );
        assert_eq!(build.assignments[&path("/textures/tower.png")], "shared");
        assert_eq!(build.assignments[&path("/scripts/spin.lua")], "shared");
    }

    #[test]
    fn dependency_used_by_a_scene_follows_the_scene_rule_without_a_list_archive() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "[[assets]]\npath = \"/textures/tower.png\"\n",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\n"),
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(
            build.assignments[&path("/textures/tower.png")],
            "scene-main"
        );
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "shared"
        );
    }

    #[test]
    fn list_archive_wins_over_the_scene_rule_for_dependencies() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "[[assets]]\npath = \"/textures/tower.png\"\n",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\n"),
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(build.assignments[&path("/textures/tower.png")], "towers");
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "towers"
        );
    }

    #[test]
    fn list_archive_conflicting_with_a_scene_record_is_an_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "[[assets]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"scene-main\"\n",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\n"),
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let message = error.to_string();
        assert!(message.contains("\"towers\""), "{message}");
        assert!(message.contains("\"scene-main\""), "{message}");
        assert!(
            message.contains("тяжёлый префаб /prefabs/tower.rveprefab"),
            "{message}"
        );
        assert!(message.contains("/scenes/main.rvescene"), "{message}");
    }

    #[test]
    fn dependency_of_two_heavy_prefabs_with_different_archives_goes_to_shared() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some(
                "[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\n\
                 [[prefabs]]\npath = \"/prefabs/lamp.rveprefab\"\narchive = \"lamps\"\n",
            ),
        );
        write(
            root.path(),
            "prefabs/lamp.rveprefab",
            "[[assets]]\npath = \"/textures/tower.png\"\n[[objects]]\nid = \"lamp\"\n",
        );
        let build = prepare_project(root.path()).unwrap();
        // Общая текстура получает разные явные архивы от двух тяжёлых префабов: она в shared.
        assert_eq!(build.assignments[&path("/textures/tower.png")], "shared");
        // Файлы префабов и собственные зависимости остаются в своих архивах.
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "towers"
        );
        assert_eq!(build.assignments[&path("/prefabs/lamp.rveprefab")], "lamps");
        assert_eq!(build.assignments[&path("/scripts/spin.lua")], "towers");
        assert!(build.archives.iter().any(|archive| archive == "shared"));
    }

    #[test]
    fn heavy_prefab_that_cannot_be_spawned_fails_the_build() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\n"),
        );
        write(
            root.path(),
            "prefabs/tower.rveprefab",
            "[[objects]]\nid = \"tower\"\n[objects.camera]\n",
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("/prefabs/tower.rveprefab"),
            "{error}"
        );
    }

    #[test]
    fn heavy_prefab_lite_params_are_checked_against_the_script_schema() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\n"),
        );
        write(
            root.path(),
            "prefabs/tower.rveprefab",
            &TOWER_BODY.replace("speed = 2", "speed = \"fast\""),
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("/prefabs/tower.rveprefab"),
            "{error}"
        );
        assert!(error.to_string().contains("/scripts/spin.lua"), "{error}");
    }

    #[test]
    fn nested_prefab_files_of_a_heavy_prefab_take_its_list_archive() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\n"),
        );
        write(
            root.path(),
            "prefabs/tower.rveprefab",
            "[[assets]]\npath = \"/prefabs/glow.rveprefab\"\n[[objects]]\nid = \"tower\"\n[[instances]]\nid = \"glow\"\nparent = \"tower\"\nprefab = \"/prefabs/glow.rveprefab\"\n",
        );
        write(
            root.path(),
            "prefabs/glow.rveprefab",
            "[[objects]]\nid = \"light\"\n",
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(
            build.assignments[&path("/prefabs/glow.rveprefab")],
            "towers"
        );
    }

    #[test]
    fn missing_heavy_prefab_file_is_an_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/missing.rveprefab\"\n"),
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert!(error.to_string().contains("missing"), "{error}");
    }

    #[test]
    fn invalid_prefab_list_is_an_input_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/scenes/main.rvescene\"\n"),
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains(".rveprefab"), "{error}");
    }

    #[test]
    fn heavy_prefab_audio_dependency_error_names_its_object() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-heavy-audio-chain").unwrap();
        project(
            root.path(),
            "",
            Some("[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\n"),
        );
        write(
            root.path(),
            "prefabs/tower.rveprefab",
            "[[assets]]\npath = \"/audio/event.rvesound\"\n[[objects]]\nid = \"tower\"\n[objects.audio_source]\nclip = \"/audio/event.rvesound\"\n",
        );
        write(
            root.path(),
            "audio/event.rvesound",
            "root = { clip = { path = \"/audio/missing.ogg\" } }\n",
        );

        let error = prepare_project(root.path()).unwrap_err();

        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains(
                "префаб /prefabs/tower.rveprefab → объект \"корень\" → audio_source → /audio/event.rvesound"
            ),
            "{error}"
        );
    }
}

#[cfg(test)]
mod demo_game_tests {
    use super::prepare_project_for_check;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    #[test]
    fn demo_game_packs_scene_switch_targets_and_lists_their_script_assets() {
        let demo = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo-game");
        let build = prepare_project_for_check(Path::new(demo)).unwrap();
        assert!(build._terrain_far_temp.is_none());
        assert!(build._prepared_lit.is_none());

        for (resource, archive) in [
            ("/terrain/hills.layers/grass.png", "shared"),
            ("/models/bush.fbx", "scene-terrain"),
        ] {
            assert!(build.files.contains_key(&path(resource)), "{resource}");
            assert_eq!(build.assignments[&path(resource)], archive);
        }
        // Быстрые префабы объявлены только в physics.rvescene, поэтому живут в её архиве.
        for prefab in [
            "/prefabs/bullet.rveprefab",
            "/prefabs/bullet_hole.rveprefab",
        ] {
            assert_eq!(
                build.assignments[&path(prefab)],
                "scene-physics",
                "{prefab}"
            );
            assert!(build.files.contains_key(&path(prefab)), "{prefab}");
        }
        assert_eq!(
            build.assignments[&path("/scripts/bullet.lua")],
            "scene-physics"
        );
        assert_eq!(
            build.assignments[&path("/scripts/shooter.lua")],
            "scene-physics"
        );

        let satellite = path("/prefabs/satellite.rveprefab");
        assert_eq!(build.assignments[&satellite], "shared");
        assert!(build.files.contains_key(&satellite));
        let assets = Path::new(demo).join("Assets");
        let second = fs::read_to_string(assets.join("scenes/second.rvescene")).unwrap();
        assert!(second.contains("prefab = \"/prefabs/satellite.rveprefab\""));
        let physics = fs::read_to_string(assets.join("scenes/physics.rvescene")).unwrap();
        assert!(physics.contains("id = \"scene-tour-guide\""));
        assert!(physics.contains("keep_on_load = true"));
        assert!(build.heavy_scripts.iter().any(|script| {
            script.name == "SceneReferenceProbe"
                && script.object == "scene-tour-guide"
                && script.owner.contains("physics.rvescene")
        }));
        assert!(build.files.contains_key(&path("/scripts/scene_probe.lua")));

        // Тяжёлый префаб из prefabs.rveprefabs разобран, упакован и не привязан к сцене.
        assert_eq!(build.prefabs.prefabs.len(), 1);
        assert_eq!(build.prefabs.prefabs[0].path, "/prefabs/tower.rveprefab");
        assert_eq!(build.prefabs.prefabs[0].archive, None);
        assert_eq!(
            build.assignments[&path("/prefabs/tower.rveprefab")],
            "shared"
        );
        assert!(build.files.contains_key(&path("/prefabs/tower.rveprefab")));
    }
}

#[cfg(test)]
mod ui_document_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
    const HUD: &str = "[[assets]]\npath = \"/ui/icon.png\"\n[[assets]]\npath = \"/ui/font.ttf\"\n\
        [[elements]]\nid = \"icon\"\nimage = { path = \"/ui/icon.png\" }\n";

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn project(root: &Path, scene: &str, prefabs: Option<&str>) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        if let Some(list) = prefabs {
            fs::write(root.join("prefabs.rveprefabs"), list).unwrap();
        }
        write(root, "scenes/main.rvescene", scene);
        write(root, "ui/hud.rveui", HUD);
        write(root, "ui/icon.png", "png");
        write(root, "ui/font.ttf", "font");
    }

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    #[test]
    fn scene_ui_document_packs_its_images_and_fonts_with_the_scene() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-ui").unwrap();
        let scene = format!(
            "[[assets]]\npath = \"/ui/hud.rveui\"\n{CAMERA}[[objects]]\nid = \"hud\"\n\
             [objects.ui_canvas]\ndocument = \"/ui/hud.rveui\"\n"
        );
        project(root.path(), &scene, None);
        let build = prepare_project(root.path()).unwrap();
        let archive = |value: &str| build.assignments[&path(value)].clone();
        assert!(build.files.contains_key(&path("/ui/icon.png")));
        assert!(build.files.contains_key(&path("/ui/font.ttf")));
        assert_eq!(archive("/ui/icon.png"), archive("/ui/hud.rveui"));
        assert_eq!(archive("/ui/font.ttf"), archive("/ui/hud.rveui"));
    }

    #[test]
    fn heavy_prefab_ui_assets_follow_the_prefab_archive() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-ui").unwrap();
        project(
            root.path(),
            CAMERA,
            Some(
                "[[prefabs]]\npath = \"/prefabs/hud.rveprefab\"\narchive = \"towers\"\nmax_instances = 3\n",
            ),
        );
        write(
            root.path(),
            "prefabs/hud.rveprefab",
            "[[assets]]\npath = \"/ui/hud.rveui\"\n[[objects]]\nid = \"hud\"\n\
             [objects.ui_canvas]\ndocument = \"/ui/hud.rveui\"\n",
        );
        let build = prepare_project(root.path()).unwrap();
        assert_eq!(build.assignments[&path("/ui/icon.png")], "towers");
        assert_eq!(build.assignments[&path("/ui/font.ttf")], "towers");
    }

    #[test]
    fn missing_ui_asset_is_a_build_error_with_its_path() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-ui").unwrap();
        let scene = format!(
            "[[assets]]\npath = \"/ui/hud.rveui\"\n{CAMERA}[[objects]]\nid = \"hud\"\n\
             [objects.ui_canvas]\ndocument = \"/ui/hud.rveui\"\n"
        );
        project(root.path(), &scene, None);
        fs::remove_file(root.path().join("Assets/ui/icon.png")).unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("icon.png"), "{error}");
    }

    #[test]
    fn invalid_ui_document_is_a_build_error_with_its_path() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-ui").unwrap();
        let scene = format!(
            "[[assets]]\npath = \"/ui/hud.rveui\"\n{CAMERA}[[objects]]\nid = \"hud\"\n\
             [objects.ui_canvas]\ndocument = \"/ui/hud.rveui\"\n"
        );
        project(root.path(), &scene, None);
        write(
            root.path(),
            "ui/hud.rveui",
            "[[elements]]\nid = \"icon\"\nunknown = 1\n",
        );
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("hud.rveui"), "{error}");
    }
}

#[cfg(test)]
mod material_asset_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;
    use std::path::Path;

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn project(root: &Path, material: &str) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        write(
            root,
            "scenes/main.rvescene",
            &format!(
                "[[assets]]\npath = \"/materials/main.rvemat\"\n{material}[[objects]]\nid = \"camera\"\n[objects.camera]\n"
            ),
        );
    }

    const MATERIAL: &str = "shader = \"/shaders/surface.rveshader\"\n[properties]\ntint = [0.8, 0.7, 0.6]\nalbedo = \"/textures/checker.png\"\n";
    const SOUND_EVENT: &str = "mix = \"/mixes/room.rvemix\"\nroot = { layer = { children = [{ clip = { path = \"/audio/soft.wav\" } }, { random = { weights = [1.0], children = [{ clip = { path = \"/audio/step.ogg\" } }] } }] } }\n";
    const SHADER: &str = "[shader]\nlighting = \"lit\"\n[[properties]]\nname = \"tint\"\ntype = \"color\"\ndefault = [1.0, 1.0, 1.0]\n[[properties]]\nname = \"albedo\"\ntype = \"texture\"\ndefault = \"/textures/fallback.png\"\ncolor_space = \"srgb\"\n---\nvoid surface(inout Surface s) { s.albedo = sample_albedo(s.uv).rgb * tint; }\n";

    #[test]
    fn material_packs_its_shader_and_texture_as_scene_dependencies() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-material").unwrap();
        project(root.path(), "");
        write(root.path(), "materials/main.rvemat", MATERIAL);
        write(root.path(), "shaders/surface.rveshader", SHADER);
        write(root.path(), "textures/checker.png", "packed texture bytes");
        write(
            root.path(),
            "textures/fallback.png",
            "fallback texture bytes",
        );

        let build = prepare_project(root.path()).unwrap();
        for asset in [
            "/materials/main.rvemat",
            "/shaders/surface.rveshader",
            "/textures/checker.png",
            "/textures/fallback.png",
        ] {
            assert!(build.files.contains_key(&path(asset)), "{asset}");
            assert_eq!(build.assignments[&path(asset)], "scene-main", "{asset}");
        }
    }

    #[test]
    fn missing_material_shader_is_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-material").unwrap();
        project(root.path(), "");
        write(root.path(), "materials/main.rvemat", MATERIAL);
        write(root.path(), "textures/checker.png", "packed texture bytes");

        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("shaders/surface.rveshader"),
            "{error}"
        );
    }

    #[test]
    fn sound_event_packs_its_nested_clips_and_mix_with_its_scene() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-sound-event").unwrap();
        project(root.path(), "");
        let scene = "[[assets]]\npath = \"/audio/step.rvesound\"\n";
        write(
            root.path(),
            "scenes/main.rvescene",
            &format!("{scene}[[objects]]\nid = \"camera\"\n[objects.camera]\n"),
        );
        write(root.path(), "audio/step.rvesound", SOUND_EVENT);
        write(root.path(), "audio/soft.wav", "soft clip");
        write(root.path(), "audio/step.ogg", "step clip");
        write(root.path(), "mixes/room.rvemix", "mix bytes");

        let build = prepare_project(root.path()).unwrap();
        for asset in [
            "/audio/step.rvesound",
            "/audio/soft.wav",
            "/audio/step.ogg",
            "/mixes/room.rvemix",
        ] {
            assert!(build.files.contains_key(&path(asset)), "{asset}");
            assert_eq!(build.assignments[&path(asset)], "scene-main", "{asset}");
        }
    }

    #[test]
    fn missing_sound_event_dependency_reports_the_reference_chain() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-sound-missing").unwrap();
        project(root.path(), "");
        write(
            root.path(),
            "scenes/main.rvescene",
            "[[assets]]\npath = \"/audio/step.rvesound\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/step.rvesound\"\n",
        );
        write(
            root.path(),
            "audio/step.rvesound",
            "root = { clip = { path = \"/audio/missing.ogg\" } }\n",
        );

        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let message = error.to_string();
        assert!(
            message.contains(
                "сцена /scenes/main.rvescene → объект \"speaker\" → audio_source → /audio/step.rvesound"
            ),
            "{message}"
        );
        assert!(
            message
                .contains("цепочка звуковой зависимости /audio/step.rvesound → /audio/missing.ogg"),
            "{message}"
        );
        assert!(message.contains("missing.ogg"), "{message}");
    }

    #[test]
    fn audio_zone_packs_its_loop_and_scattered_event_dependencies() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-audio-zone").unwrap();
        project(root.path(), "");
        write(
            root.path(),
            "scenes/main.rvescene",
            "[[assets]]\npath = \"/audio/wind.wav\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"forest\"\n[objects.audio_zone]\nloop = \"/audio/wind.wav\"\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 2.0, burst = 1, height = 0.0 }]\n",
        );
        write(root.path(), "audio/wind.wav", "wind clip");
        write(root.path(), "audio/birds.rvesound", SOUND_EVENT);
        write(root.path(), "audio/soft.wav", "soft clip");
        write(root.path(), "audio/step.ogg", "step clip");
        write(root.path(), "mixes/room.rvemix", "mix bytes");

        let build = prepare_project(root.path()).unwrap();
        for asset in [
            "/audio/wind.wav",
            "/audio/birds.rvesound",
            "/audio/soft.wav",
            "/audio/step.ogg",
            "/mixes/room.rvemix",
        ] {
            assert!(build.files.contains_key(&path(asset)), "{asset}");
            assert_eq!(build.assignments[&path(asset)], "scene-main", "{asset}");
        }
    }

    #[test]
    fn missing_audio_zone_loop_is_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-audio-zone-missing").unwrap();
        project(root.path(), "");
        write(
            root.path(),
            "scenes/main.rvescene",
            "[[assets]]\npath = \"/audio/missing.wav\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"forest\"\n[objects.audio_zone]\nloop = \"/audio/missing.wav\"\n",
        );

        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("audio/missing.wav"), "{error}");
    }

    #[test]
    fn audio_dependency_from_a_prefab_override_names_its_object() {
        let root =
            TempDir::create(&std::env::temp_dir(), "rve-build-audio-override-chain").unwrap();
        project(root.path(), "");
        write(
            root.path(),
            "prefabs/zone.rveprefab",
            "[[objects]]\nid = \"zone\"\n[objects.audio_zone]\n",
        );
        write(
            root.path(),
            "audio/event.rvesound",
            "root = { clip = { path = \"/audio/missing.ogg\" } }\n",
        );
        write(
            root.path(),
            "scenes/main.rvescene",
            "[[assets]]\npath = \"/prefabs/zone.rveprefab\"\n[[assets]]\npath = \"/audio/event.rvesound\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[instances]]\nid = \"room\"\nprefab = \"/prefabs/zone.rveprefab\"\n[[instances.overrides]]\ntarget = \"zone\"\naudio_zone = { rules = [{ event = \"/audio/event.rvesound\", per_minute = 2.0, burst = 1, height = 0.0 }] }\n",
        );

        let error = prepare_project(root.path()).unwrap_err();

        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains(
                "сцена /scenes/main.rvescene → объект \"room\" → audio_zone.rules[] → /audio/event.rvesound"
            ),
            "{error}"
        );
    }

    #[test]
    fn invalid_material_is_a_project_error() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-material").unwrap();
        project(root.path(), "");
        write(root.path(), "materials/main.rvemat", "shader = [\n");

        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("materials/main.rvemat"),
            "{error}"
        );
    }
}

#[cfg(test)]
mod pad_preset_asset_tests {
    use super::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use std::fs;

    /// Пресет геймпада попадает в релиз как обычный ресурс, объявленный в `[[assets]]` сцены;
    /// строковый путь в скрипте без такого объявления в архив не попадает.
    #[test]
    fn pad_preset_declared_in_scene_assets_is_packed_with_the_scene() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-pad-preset").unwrap();
        fs::write(
            root.path().join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.path().join("bootstrap.rves"), "").unwrap();
        let assets = root.path().join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("pads")).unwrap();
        fs::write(
            assets.join("scenes/main.rvescene"),
            "[[assets]]\npath = \"/pads/hit.rvepadpreset\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        fs::write(assets.join("pads/hit.rvepadpreset"), "name = \"Hit\"\n").unwrap();
        fs::write(
            assets.join("pads/unused.rvepadpreset"),
            "name = \"Unused\"\n",
        )
        .unwrap();

        let build = prepare_project(root.path()).unwrap();
        let hit = VirtualPath::parse("/pads/hit.rvepadpreset").unwrap();
        assert!(build.files.contains_key(&hit));
        assert_eq!(build.assignments[&hit], "scene-main");
        let unused = VirtualPath::parse("/pads/unused.rvepadpreset").unwrap();
        assert!(!build.files.contains_key(&unused));
    }
}
