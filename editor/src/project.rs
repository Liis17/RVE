//! Открытый проект: настройки, ресурсы в режиме loose и окно по `bootstrap.rves`.

use crate::assets_fs::AssetsDir;
use crate::scene_edit::PrefabLoader;
use engine_assets::Assets;
use engine_files::VirtualPath;
use engine_project::{BootstrapConfig, ProjectSettings};
use engine_resources::{ResourceConfig, ResourceHandle, ResourceStats, ResourceSystem, SourceMode};
use engine_scene::world::ObjectHandle;
use engine_scene::{
    CameraSettings, MaterialAsset, PhysicsMaterialSettings, PostProcessSettings, SceneDocument,
    SceneError, ShaderAsset, SoundEvent, World, resolve_post_process,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Проект игры, открытый в редакторе по той же раскладке, что и dev-запуск player.
pub struct OpenProject {
    /// Абсолютный путь каталога проекта.
    pub root: PathBuf,
    pub settings: ProjectSettings,
    /// `FogQuality` из `bootstrap.rves`: общее качество тумана в редакторе и Play.
    pub fog_quality: engine_scene::FogQuality,
    pub assets_dir: AssetsDir,
    pub assets: Assets,
    prefabs: Rc<PrefabCache>,
    camera_settings: RefCell<HashMap<String, CameraSettings>>,
    sound_events: RefCell<HashMap<String, Result<SoundEvent, String>>>,
    /// Последние валидные `.postprocess`: при ошибке превью сохраняется прежняя постобработка.
    post_process: RefCell<HashMap<String, PostProcessSettings>>,
    resources: ResourceSystem,
}

pub(crate) struct CreatedTerrainAsset {
    pub(crate) path: String,
    pub(crate) terrain: engine_terrain::Terrain,
    pub(crate) expected_writes: HashMap<String, Option<crate::terrain_edit::WriteFingerprint>>,
}

/// Разобранные префабы проекта по пути; изменённый документ заменяется после успешного разбора.
struct PrefabCache {
    handle: ResourceHandle,
    documents: RefCell<HashMap<VirtualPath, SceneDocument>>,
}

impl PrefabCache {
    fn load(&self, path: &VirtualPath) -> Result<SceneDocument, SceneError> {
        if let Some(document) = self.documents.borrow().get(path) {
            return Ok(document.clone());
        }
        let document = self.read(path)?;
        self.documents
            .borrow_mut()
            .insert(path.clone(), document.clone());
        Ok(document)
    }

    fn read(&self, path: &VirtualPath) -> Result<SceneDocument, SceneError> {
        let label = format!("/{}", path.as_str());
        let error = |message: String| SceneError {
            source: label.clone(),
            object_id: None,
            message,
        };
        let bytes = self
            .handle
            .read_all(label.as_str())
            .map_err(|resource| error(resource.to_string()))?
            .wait()
            .map_err(|resource| error(resource.to_string()))?;
        let text = String::from_utf8(bytes)
            .map_err(|utf8| error(format!("файл должен быть UTF-8: {utf8}")))?;
        SceneDocument::parse_prefab(label, &text)
    }

    fn reload(
        &self,
        paths: &HashSet<VirtualPath>,
    ) -> (HashMap<VirtualPath, SceneDocument>, Vec<String>) {
        let mut documents = self.documents.borrow_mut();
        let mut previous = HashMap::new();
        let mut errors = Vec::new();
        for path in paths {
            let Some(cached) = documents.get(path).cloned() else {
                continue;
            };
            match self.read(path) {
                Ok(document) => {
                    previous.insert(path.clone(), cached);
                    documents.insert(path.clone(), document);
                }
                Err(error) => errors.push(error.to_string()),
            }
        }
        (previous, errors)
    }

    fn restore(&self, previous: HashMap<VirtualPath, SceneDocument>) {
        self.documents.borrow_mut().extend(previous);
    }
}

impl OpenProject {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let dir = std::path::absolute(dir)
            .map(|dir| without_dot_components(&dir))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let settings = ProjectSettings::load(dir.join("project.rveproject"))?;
        let root = dir.join("Assets");
        if !root.is_dir() {
            return Err(format!("{}: каталог ресурсов не найден", root.display()));
        }
        let resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            ..ResourceConfig::default()
        })
        .map_err(|error| format!("{}: {error}", root.display()))?;
        let assets = Assets::with_resources(resources.handle());
        let prefabs = Rc::new(PrefabCache {
            handle: resources.handle(),
            documents: RefCell::default(),
        });
        // Ошибки bootstrap показывает Project Settings; сцену можно открыть и с ними.
        let fog_quality = Self::bootstrap(&dir).unwrap_or_default().fog_quality;
        Ok(Self {
            root: dir,
            settings,
            fog_quality: scene_fog_quality(fog_quality.unwrap_or_default()),
            assets_dir: AssetsDir::new(root),
            assets,
            prefabs,
            camera_settings: RefCell::default(),
            sound_events: RefCell::default(),
            post_process: RefCell::default(),
            resources,
        })
    }

    /// Снимок статистики запросов ресурсов проекта для вкладки Profiler.
    pub fn resource_stats(&self) -> ResourceStats {
        self.resources.handle().stats()
    }

    /// Ресурсы проекта для звуковой подсистемы Play.
    pub fn resource_handle(&self) -> ResourceHandle {
        self.resources.handle()
    }

    /// Читает текстовый ресурс, например исходник Lua или файл сцены.
    pub fn read_text(&self, path: &str) -> Result<String, String> {
        read_resource_text(&self.resources.handle(), path)
    }

    /// Разбирает и кэширует звуковое событие для полей Inspector.
    pub fn sound_event(&self, path: &str) -> Result<Option<SoundEvent>, String> {
        if !Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rvesound"))
        {
            return Ok(None);
        }
        if let Some(cached) = self.sound_events.borrow().get(path) {
            return cached.clone().map(Some);
        }
        let parsed = self.read_text(path).and_then(|source| {
            toml::from_str::<SoundEvent>(&source)
                .map_err(|error| format!("{path}: некорректное звуковое событие: {error}"))
        });
        self.sound_events
            .borrow_mut()
            .insert(path.to_owned(), parsed.clone());
        parsed.map(Some)
    }

    /// Сбрасывает разборы событий после изменений в Assets.
    pub fn clear_sound_event_cache(&self) {
        self.sound_events.borrow_mut().clear();
    }

    /// Writes an edited `.camerasettings` asset without creating an unassigned file.
    pub fn save_camera_settings(
        &self,
        path: &VirtualPath,
        settings: &CameraSettings,
    ) -> Result<(), String> {
        if !path
            .as_str()
            .to_ascii_lowercase()
            .ends_with(".camerasettings")
        {
            return Err(format!("{path}: ожидается ресурс .camerasettings"));
        }
        settings.validate().map_err(|error| error.to_string())?;
        let file = self
            .assets_dir
            .resolve(path.as_str())
            .map_err(|error| format!("{path}: {error}"))?;
        if !file.is_file() {
            return Err(format!("{path}: файл настроек камеры не найден"));
        }
        let source = settings.to_toml().map_err(|error| error.to_string())?;
        crate::scene_edit::write_atomic(&file, source.as_bytes())?;
        self.camera_settings
            .borrow_mut()
            .insert(path.as_str().to_owned(), *settings);
        Ok(())
    }

    /// Последние валидные настройки `.postprocess`, загруженные редактором.
    pub fn cached_post_process(&self, path: &str) -> Option<PostProcessSettings> {
        self.post_process.borrow().get(path).cloned()
    }

    /// Сохраняет `.postprocess` без создания неназначенного файла.
    pub fn save_post_process(
        &self,
        path: &VirtualPath,
        settings: &PostProcessSettings,
    ) -> Result<(), String> {
        if !path.as_str().to_ascii_lowercase().ends_with(".postprocess") {
            return Err(format!("{path}: ожидается ресурс .postprocess"));
        }
        settings.validate().map_err(|error| error.to_string())?;
        let file = self
            .assets_dir
            .resolve(path.as_str())
            .map_err(|error| format!("{path}: {error}"))?;
        if !file.is_file() {
            return Err(format!("{path}: файл постобработки не найден"));
        }
        let source = settings.to_toml().map_err(|error| error.to_string())?;
        crate::scene_edit::write_atomic(&file, source.as_bytes())?;
        self.post_process
            .borrow_mut()
            .insert(path.as_str().to_owned(), settings.clone());
        Ok(())
    }

    /// Сохраняет правки `.rvephysmat`; файл, которого нет в проекте, не создаётся.
    pub fn save_physics_material(
        &self,
        path: &VirtualPath,
        settings: &PhysicsMaterialSettings,
    ) -> Result<(), String> {
        if !path.as_str().to_ascii_lowercase().ends_with(".rvephysmat") {
            return Err(format!("{path}: ожидается ресурс .rvephysmat"));
        }
        settings.validate().map_err(|error| error.to_string())?;
        let file = self
            .assets_dir
            .resolve(path.as_str())
            .map_err(|error| format!("{path}: {error}"))?;
        if !file.is_file() {
            return Err(format!("{path}: файл физического материала не найден"));
        }
        let source = settings.to_toml().map_err(|error| error.to_string())?;
        crate::scene_edit::write_atomic(&file, source.as_bytes())
    }

    /// Создаёт `.rvephysmat` со значениями по умолчанию в папке `folder`; возвращает его путь.
    pub fn create_physics_material(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = if name.to_ascii_lowercase().ends_with(".rvephysmat") {
            name.to_owned()
        } else {
            format!("{name}.rvephysmat")
        };
        let source = PhysicsMaterialSettings::default()
            .to_toml()
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| format!("{name}: {error}"))
    }

    /// Saves a validated `.rveacoustic` asset without creating a missing file.
    pub fn save_acoustic_material(&self, path: &VirtualPath, source: &str) -> Result<(), String> {
        if !path.as_str().to_ascii_lowercase().ends_with(".rveacoustic") {
            return Err(format!("{path}: expected a .rveacoustic asset"));
        }
        engine_scene::AcousticMaterialAsset::parse(path.as_str(), source)
            .map_err(|error| error.to_string())?;
        let file = self
            .assets_dir
            .resolve(path.as_str())
            .map_err(|error| format!("{path}: {error}"))?;
        if !file.is_file() {
            return Err(format!("{path}: acoustic material was not found"));
        }
        crate::scene_edit::write_atomic(&file, source.as_bytes())
    }

    /// Creates a validated `.rveacoustic` asset from a preset or explicit coefficients.
    pub fn create_acoustic_material(
        &self,
        folder: &str,
        name: &str,
        source: &str,
    ) -> Result<String, String> {
        let name = with_extension(name, ".rveacoustic");
        engine_scene::AcousticMaterialAsset::parse(&name, source)
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, source)
            .map_err(|error| format!("{name}: {error}"))
    }

    /// Создаёт настройки камеры со значениями по умолчанию.
    pub fn create_camera_settings(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = with_extension(name, ".camerasettings");
        let source = CameraSettings::default()
            .to_toml()
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| error.to_string())
    }

    pub fn create_post_process(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = with_extension(name, ".postprocess");
        let source = PostProcessSettings::default()
            .to_toml()
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| error.to_string())
    }

    pub fn create_scene(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = with_extension(name, ".rvescene");
        let scene = crate::scene_edit::EditorScene::new_untitled()?;
        let source = scene
            .document()
            .to_toml()
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| error.to_string())
    }

    /// Creates a `.rveterrain` asset, its initial chunk, and the default layer texture.
    #[allow(dead_code)]
    pub fn create_terrain_asset(
        &self,
        folder: &str,
        name: &str,
    ) -> Result<(String, engine_terrain::Terrain), String> {
        let asset = self.create_terrain_asset_with_writes(folder, name)?;
        Ok((asset.path, asset.terrain))
    }

    pub(crate) fn create_terrain_asset_with_writes(
        &self,
        folder: &str,
        name: &str,
    ) -> Result<CreatedTerrainAsset, String> {
        let manifest_name = with_extension(name, ".rveterrain");
        let virtual_path = VirtualPath::parse(&manifest_name).map_err(|error| error.to_string())?;
        let stem = engine_terrain::TerrainDesc::manifest_stem(&virtual_path)
            .map_err(|error| error.to_string())?;
        let join = |parent: &str, child: &str| {
            if parent.is_empty() {
                child.to_owned()
            } else {
                format!("{parent}/{child}")
            }
        };
        if !self
            .assets_dir
            .resolve(folder)
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            return Err(format!("папка Assets/{folder} не найдена"));
        }
        let manifest_path = join(folder, &manifest_name);
        let chunks_path = join(folder, &format!("{stem}.chunks"));
        let layers_path = join(folder, &format!("{stem}.layers"));
        for path in [&manifest_path, &chunks_path, &layers_path] {
            if self
                .assets_dir
                .resolve(path)
                .map_err(|error| error.to_string())?
                .exists()
            {
                return Err(format!("{path} уже существует"));
            }
        }

        let path = VirtualPath::parse(&manifest_path).map_err(|error| error.to_string())?;
        let albedo_path = VirtualPath::parse(&join(folder, &format!("{stem}.layers/default.png")))
            .map_err(|error| error.to_string())?;
        let mut scene = crate::scene_edit::EditorScene::new_untitled()?;
        let id = scene.create_terrain(
            path,
            albedo_path,
            crate::terrain_edit::grey_albedo_png()?,
            [0.0; 3],
        )?;
        let terrain = scene
            .terrain_for_object(&id)
            .ok_or_else(|| "new terrain was not registered".to_owned())?
            .small()
            .ok_or("new terrain must have one chunk")?
            .clone();
        scene.terrains_mut().save_dirty(self.assets_dir.root())?;
        let expected_writes = scene.terrains_mut().take_expected_writes();
        Ok(CreatedTerrainAsset {
            path: manifest_path,
            terrain,
            expected_writes,
        })
    }

    /// Creates a default `.rvemat` without replacing an existing asset.
    pub fn create_material(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = with_extension(name, ".rvemat");
        let source = MaterialAsset::default()
            .to_toml()
            .map_err(|error| error.to_string())?;
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| format!("{name}: {error}"))
    }

    /// Creates the built-in Lit surface shader template without replacing an existing asset.
    pub fn create_shader(&self, folder: &str, name: &str) -> Result<String, String> {
        let name = with_extension(name, ".rveshader");
        let stem = Path::new(&name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("New Shader");
        let source = ShaderAsset::template(stem);
        self.assets_dir
            .create_file(folder, &name, &source)
            .map_err(|error| format!("{name}: {error}"))
    }

    /// Atomically saves an existing material asset.
    pub fn save_material(
        &self,
        path: &VirtualPath,
        material: &MaterialAsset,
    ) -> Result<(), String> {
        if !path.as_str().to_ascii_lowercase().ends_with(".rvemat") {
            return Err(format!("{path}: ожидается ресурс .rvemat"));
        }
        let file = self
            .assets_dir
            .resolve(path.as_str())
            .map_err(|error| format!("{path}: {error}"))?;
        if !file.is_file() {
            return Err(format!("{path}: файл материала не найден"));
        }
        let source = material.to_toml().map_err(|error| error.to_string())?;
        crate::scene_edit::write_atomic(&file, source.as_bytes())
    }

    /// Загрузчик префабов проекта для [`crate::scene_edit::EditorScene`].
    pub fn prefab_loader(&self) -> PrefabLoader {
        let cache = Rc::clone(&self.prefabs);
        Rc::new(move |path| cache.load(path))
    }

    /// Забывает разобранные префабы: следующее раскрытие прочитает файлы заново.
    pub fn clear_prefabs(&self) {
        self.prefabs.documents.borrow_mut().clear();
    }

    /// Перечитывает изменённые префабы, уже находящиеся в кэше.
    pub fn reload_prefabs(
        &self,
        paths: &HashSet<VirtualPath>,
    ) -> (HashMap<VirtualPath, SceneDocument>, Vec<String>) {
        self.prefabs.reload(paths)
    }

    /// Возвращает пути документов, уже загруженных в кэш префабов.
    pub fn cached_prefab_paths(&self) -> HashSet<VirtualPath> {
        self.prefabs.documents.borrow().keys().cloned().collect()
    }

    /// Возвращает прежние документы, если раскрытие сцены после обновления не удалось.
    pub fn restore_prefabs(&self, previous: HashMap<VirtualPath, SceneDocument>) {
        self.prefabs.restore(previous);
    }

    /// Загружает `.rvephysmat` коллайдеров мира для Play. Ошибка чтения или разбора прерывает
    /// запуск, как и ошибка `.camerasettings`.
    pub fn apply_physics_materials(&self, world: &mut World) -> Result<(), String> {
        world
            .resolve_physics_materials(&mut |path: &VirtualPath| self.read_text(path.as_str()))
            .map_err(|error| error.to_string())
    }

    /// Загружает общие `.camerasettings` и `.postprocess` файлы и назначает их камерам мира.
    ///
    /// Постобработка каждой камеры разрешается по тем же правилам, что и в runtime: файл побеждает,
    /// без него действует устаревший блок `[color]`.
    pub fn apply_camera_settings(&self, world: &mut World) -> Result<(), String> {
        let cameras = camera_paths(world);
        let mut settings_by_path = BTreeMap::new();
        for path in cameras.iter().filter_map(|camera| camera.settings.as_ref()) {
            if !settings_by_path.contains_key(path) {
                let source = self.read_text(path)?;
                let settings =
                    CameraSettings::parse(path, &source).map_err(|error| error.to_string())?;
                settings_by_path.insert(path.clone(), settings);
            }
        }
        let mut post_by_path = BTreeMap::new();
        for path in cameras
            .iter()
            .filter_map(|camera| camera.post_process.as_ref())
        {
            if !post_by_path.contains_key(path) {
                let source = self.read_text(path)?;
                let settings =
                    PostProcessSettings::parse(path, &source).map_err(|error| error.to_string())?;
                post_by_path.insert(path.clone(), settings);
            }
        }
        for camera in &cameras {
            if let Some(path) = &camera.settings {
                world
                    .set_camera_asset_settings(camera.handle, settings_by_path[path])
                    .map_err(|error| error.to_string())?;
            }
        }
        for camera in &cameras {
            let settings = world
                .camera_settings(camera.handle)
                .copied()
                .unwrap_or_default();
            let post = camera.post_process.as_ref().map(|path| &post_by_path[path]);
            world
                .set_post_process(camera.handle, resolve_post_process(&settings, post))
                .map_err(|error| error.to_string())?;
        }
        self.camera_settings.borrow_mut().extend(settings_by_path);
        self.post_process.borrow_mut().extend(post_by_path);
        Ok(())
    }

    /// Применяет последние валидные настройки камер и постобработки для мира редактора.
    ///
    /// Ошибка разбора файла возвращается в списке, а камера сохраняет прежние значения.
    pub fn apply_camera_settings_preview(&self, world: &mut World) -> Vec<String> {
        let cameras = camera_paths(world);
        let mut settings_by_path = BTreeMap::new();
        let mut post_by_path = BTreeMap::new();
        let mut errors = Vec::new();
        for path in cameras.iter().filter_map(|camera| camera.settings.as_ref()) {
            if settings_by_path.contains_key(path) {
                continue;
            }
            let settings = self.read_text(path).and_then(|source| {
                CameraSettings::parse(path, &source).map_err(|error| error.to_string())
            });
            match settings {
                Ok(settings) => {
                    settings_by_path.insert(path.clone(), settings);
                    self.camera_settings
                        .borrow_mut()
                        .insert(path.clone(), settings);
                }
                Err(error) => {
                    errors.push(error);
                    if let Some(settings) = self.camera_settings.borrow().get(path).copied() {
                        settings_by_path.insert(path.clone(), settings);
                    }
                }
            }
        }
        for path in cameras
            .iter()
            .filter_map(|camera| camera.post_process.as_ref())
        {
            if post_by_path.contains_key(path) {
                continue;
            }
            let settings = self.read_text(path).and_then(|source| {
                PostProcessSettings::parse(path, &source).map_err(|error| error.to_string())
            });
            match settings {
                Ok(settings) => {
                    post_by_path.insert(path.clone(), settings.clone());
                    self.post_process
                        .borrow_mut()
                        .insert(path.clone(), settings);
                }
                Err(error) => {
                    errors.push(error);
                    if let Some(settings) = self.post_process.borrow().get(path).cloned() {
                        post_by_path.insert(path.clone(), settings);
                    }
                }
            }
        }
        for camera in &cameras {
            if let Some(path) = &camera.settings
                && let Some(settings) = settings_by_path.get(path)
                && let Err(error) = world.set_camera_asset_settings(camera.handle, *settings)
            {
                errors.push(error.to_string());
            }
            let settings = world
                .camera_settings(camera.handle)
                .copied()
                .unwrap_or_default();
            let post = camera
                .post_process
                .as_ref()
                .and_then(|path| post_by_path.get(path));
            let _ = world.set_post_process(camera.handle, resolve_post_process(&settings, post));
        }
        errors
    }

    /// Настройки окна проекта; отсутствующий файл не является ошибкой.
    pub fn bootstrap(dir: &Path) -> Result<BootstrapConfig, String> {
        let path = dir.join("bootstrap.rves");
        if path.is_file() {
            BootstrapConfig::load(path)
        } else {
            Ok(BootstrapConfig::default())
        }
    }
}

/// Общее качество тумана сцены из настройки `bootstrap.rves`.
pub(crate) fn scene_fog_quality(
    quality: engine_project::BootstrapFogQuality,
) -> engine_scene::FogQuality {
    use engine_project::BootstrapFogQuality as Bootstrap;
    use engine_scene::FogQuality;
    match quality {
        Bootstrap::Off => FogQuality::Off,
        Bootstrap::Low => FogQuality::Low,
        Bootstrap::Medium => FogQuality::Medium,
        Bootstrap::High => FogQuality::High,
    }
}

pub(crate) fn acoustic_material_preset_name(
    preset: engine_scene::AcousticMaterialPreset,
) -> &'static str {
    use engine_scene::AcousticMaterialPreset as Preset;
    match preset {
        Preset::Generic => "generic",
        Preset::Brick => "brick",
        Preset::Concrete => "concrete",
        Preset::Ceramic => "ceramic",
        Preset::Gravel => "gravel",
        Preset::Carpet => "carpet",
        Preset::Glass => "glass",
        Preset::Plaster => "plaster",
        Preset::Wood => "wood",
        Preset::Metal => "metal",
        Preset::Rock => "rock",
    }
}

pub(crate) fn acoustic_material_preset_label(
    preset: engine_scene::AcousticMaterialPreset,
) -> &'static str {
    use engine_scene::AcousticMaterialPreset as Preset;
    match preset {
        Preset::Generic => "Generic",
        Preset::Brick => "Brick",
        Preset::Concrete => "Concrete",
        Preset::Ceramic => "Ceramic",
        Preset::Gravel => "Gravel",
        Preset::Carpet => "Carpet",
        Preset::Glass => "Glass",
        Preset::Plaster => "Plaster",
        Preset::Wood => "Wood",
        Preset::Metal => "Metal",
        Preset::Rock => "Rock",
    }
}

/// Читает текстовый ресурс через `handle`. Пригодно из фоновых потоков: `ResourceHandle` клонируется.
pub fn read_resource_text(handle: &ResourceHandle, path: &str) -> Result<String, String> {
    let bytes = handle
        .read_all(path)
        .map_err(|error| format!("{path}: {error}"))?
        .wait()
        .map_err(|error| format!("{path}: {error}"))?;
    String::from_utf8(bytes).map_err(|error| format!("{path}: файл должен быть UTF-8: {error}"))
}

/// Пути файлов одной камеры мира.
struct CameraPaths {
    handle: ObjectHandle,
    settings: Option<String>,
    post_process: Option<String>,
}

fn camera_paths(world: &World) -> Vec<CameraPaths> {
    world
        .objects()
        .iter()
        .filter_map(|object| {
            let camera = object.camera.as_ref()?;
            Some(CameraPaths {
                handle: object.handle,
                settings: camera
                    .settings
                    .as_ref()
                    .map(|path| path.as_str().to_owned()),
                post_process: camera
                    .post_process
                    .as_ref()
                    .map(|path| path.as_str().to_owned()),
            })
        })
        .collect()
}

/// Убирает `.` и `..` из абсолютного пути без обращения к диску: один проект,
/// открытый по разным относительным путям, получает один путь в недавних проектах.
fn without_dot_components(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    normalized
}

fn with_extension(name: &str, extension: &str) -> String {
    if name.to_ascii_lowercase().ends_with(extension) {
        name.to_owned()
    } else {
        format!("{name}{extension}")
    }
}

impl Drop for OpenProject {
    fn drop(&mut self) {
        if let Err(error) = self.resources.shutdown() {
            eprintln!("не удалось остановить систему ресурсов: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::EditorScene;
    use engine_scene::{SceneDocument, World};
    use glam::Vec3;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempProject(PathBuf);

    impl TempProject {
        fn new(settings: Option<&str>, assets: bool) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rve-editor-project-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            if let Some(settings) = settings {
                fs::write(path.join("project.rveproject"), settings).unwrap();
            }
            if assets {
                fs::create_dir_all(path.join("Assets")).unwrap();
            }
            Self(path)
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SETTINGS: &str = "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/main.rvescene\"\n";

    #[test]
    fn open_reads_settings_and_sees_files_added_later() {
        let temp = TempProject::new(Some(SETTINGS), true);
        let project = OpenProject::open(&temp.0).unwrap();
        assert_eq!(project.settings.name, "Game");
        fs::write(temp.0.join("Assets/new.lua"), "return {}").unwrap();
        assert_eq!(project.read_text("new.lua").unwrap(), "return {}");
        assert!(project.read_text("missing.lua").is_err());
    }

    #[test]
    fn project_root_has_no_dot_components() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/./demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        let expected = std::path::absolute(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game"
        ))
        .unwrap();
        assert!(project.root.is_absolute());
        assert!(project.root.components().all(|component| !matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )));
        assert_eq!(project.root, without_dot_components(&expected));
        assert!(project.root.ends_with("examples/demo-game"));
    }

    #[test]
    fn open_requires_settings_and_assets_directory() {
        let without_settings = TempProject::new(None, true);
        assert!(OpenProject::open(&without_settings.0).is_err());
        let without_assets = TempProject::new(Some(SETTINGS), false);
        assert!(
            OpenProject::open(&without_assets.0)
                .err()
                .unwrap()
                .contains("Assets")
        );
    }

    #[test]
    fn missing_bootstrap_uses_defaults_and_invalid_one_is_an_error() {
        let temp = TempProject::new(Some(SETTINGS), true);
        assert_eq!(
            OpenProject::bootstrap(&temp.0).unwrap(),
            BootstrapConfig::default()
        );
        fs::write(temp.0.join("bootstrap.rves"), "WindowSizeX=abc\n").unwrap();
        assert!(OpenProject::bootstrap(&temp.0).is_err());
    }

    #[test]
    fn demo_models_are_large_enough_to_see_from_the_scene_cameras() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        for model in ["draft-cube", "props-cube", "shared-cube"] {
            let path = format!("models/{model}.fbx");
            let (min, max) = project.assets.load_model(&path).unwrap().bounds().unwrap();
            assert_eq!(max[0] - min[0], 2.0, "{path}");
        }
    }

    #[test]
    fn demo_model_normals_point_out_of_the_cube() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        for model in ["draft-cube", "props-cube", "shared-cube"] {
            let path = format!("models/{model}.fbx");
            let model = project.assets.load_model(&path).unwrap();
            for vertex in model.meshes.iter().flat_map(|mesh| &mesh.vertices) {
                let outward: f32 = vertex
                    .position
                    .iter()
                    .zip(vertex.normal)
                    .map(|(p, n)| p * n)
                    .sum();
                assert!(outward > 0.0, "{path}: {vertex:?}");
            }
        }
    }

    #[test]
    fn demo_scenes_stand_on_the_floor_under_a_sun_shining_from_above() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        for scene in ["main", "second"] {
            let path = format!("{dir}/Assets/scenes/{scene}.rvescene");
            let text = std::fs::read_to_string(&path).unwrap();
            let document = SceneDocument::parse(path.as_str(), &text).unwrap();
            let loader = project.prefab_loader();
            let expanded = engine_scene::expand(&document, &mut |path| loader(path))
                .unwrap()
                .document;
            let mut world = World::from_document(&expanded).unwrap();
            let (frame, _) = world.build_frame();
            assert!(frame.light.direction[1] < 0.0, "{path}");
            assert!(!frame.meshes.is_empty(), "{path}");
            for instance in &frame.meshes {
                let object = world.object(instance.object).unwrap();
                let model = object.mesh_renderer.as_ref().unwrap().model.as_str();
                let model = project
                    .assets
                    .load_model(model.trim_start_matches('/'))
                    .unwrap();
                let (min, _) = model.bounds().unwrap();
                let lowest = instance.model.transform_point3(Vec3::from_array(min)).y;
                assert!(lowest >= -1e-5, "{path}: {lowest}");
            }
        }
    }

    #[test]
    fn demo_project_opens_and_lists_its_start_scene() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        let start = project.settings.starting_scene().unwrap();
        assert!(project.read_text(start).unwrap().contains("[[objects]]"));
    }

    #[test]
    fn all_demo_scenes_load_their_camera_settings_assets() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        for (scene, expected_fov) in [("main", 55.0), ("second", 55.0), ("draft", 60.0)] {
            let path = format!("scenes/{scene}.rvescene");
            let source = project.read_text(&path).unwrap();
            let document = SceneDocument::parse(&path, &source).unwrap();
            let loader = project.prefab_loader();
            let expanded = engine_scene::expand(&document, &mut |prefab| loader(prefab))
                .unwrap()
                .document;
            let mut world = World::from_document(&expanded).unwrap();
            project.apply_camera_settings(&mut world).unwrap();
            let camera = world.camera_settings(world.active_camera()).unwrap();
            assert_eq!(camera.projection.fov_deg, expected_fov, "{path}");
            assert_eq!(camera.projection.near, 0.1, "{path}");
            assert_eq!(camera.projection.far, 100.0, "{path}");
        }
    }

    #[test]
    fn demo_main_scene_applies_its_postprocess_asset() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/demo-game");
        let project = OpenProject::open(Path::new(dir)).unwrap();
        let path = "scenes/main.rvescene";
        let source = project.read_text(path).unwrap();
        let document = SceneDocument::parse(path, &source).unwrap();
        let loader = project.prefab_loader();
        let expanded = engine_scene::expand(&document, &mut |prefab| loader(prefab))
            .unwrap()
            .document;
        let mut world = World::from_document(&expanded).unwrap();
        project.apply_camera_settings(&mut world).unwrap();
        let post = world.post_process(world.active_camera()).unwrap();
        assert!(post.bloom.enabled);
        assert!(post.ambient_occlusion.enabled);
    }

    #[test]
    fn camera_settings_asset_is_loaded_into_the_editor_world() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/cameras")).unwrap();
        fs::write(
            temp.0.join("Assets/cameras/main.camerasettings"),
            "[projection]\nfov_deg = 42.0\nnear = 0.25\nfar = 250.0\n",
        )
        .unwrap();
        let source = "[[assets]]\npath = \"/cameras/main.camerasettings\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nsettings = \"/cameras/main.camerasettings\"\n";
        let document = SceneDocument::parse("scene.rvescene", source).unwrap();
        let mut world = World::from_document(&document).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        project.apply_camera_settings(&mut world).unwrap();
        let camera = world.handle("camera").unwrap();
        assert_eq!(
            world.camera_settings(camera).unwrap().projection.fov_deg,
            42.0
        );
        assert_eq!(world.camera_settings(camera).unwrap().projection.near, 0.25);
    }

    #[test]
    fn prefab_reload_replaces_valid_documents_and_keeps_the_previous_on_error() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/prefabs")).unwrap();
        let file = temp.0.join("Assets/prefabs/item.rveprefab");
        fs::write(&file, "[[objects]]\nid = \"old\"\n").unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let loader = project.prefab_loader();
        let path = VirtualPath::parse("prefabs/item.rveprefab").unwrap();
        assert_eq!(loader(&path).unwrap().objects[0].id, "old");

        fs::write(&file, "[[objects]]\nid = \"new\"\n").unwrap();
        let paths = HashSet::from([path.clone()]);
        let (previous, errors) = project.reload_prefabs(&paths);
        assert!(errors.is_empty());
        assert_eq!(previous[&path].objects[0].id, "old");
        assert_eq!(loader(&path).unwrap().objects[0].id, "new");

        fs::write(&file, "not a prefab").unwrap();
        let (previous, errors) = project.reload_prefabs(&paths);
        assert!(previous.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(loader(&path).unwrap().objects[0].id, "new");
    }

    #[test]
    fn prefab_cache_rolls_back_when_scene_expansion_fails() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/prefabs")).unwrap();
        let file = temp.0.join("Assets/prefabs/item.rveprefab");
        fs::write(&file, "[[objects]]\nid = \"old\"\n").unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let path = VirtualPath::parse("prefabs/item.rveprefab").unwrap();
        let source = "[[assets]]\npath = \"/prefabs/item.rveprefab\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n\n[[objects]]\nid = \"root\"\n[[instances]]\nid = \"item\"\nparent = \"root\"\nprefab = \"/prefabs/item.rveprefab\"\n";
        let mut scene = EditorScene::parse(
            VirtualPath::parse("main.rvescene").unwrap(),
            source,
            project.prefab_loader(),
        )
        .unwrap();

        fs::write(
            &file,
            "[[assets]]\npath = \"/prefabs/missing.rveprefab\"\n[[objects]]\nid = \"new\"\n[[instances]]\nid = \"missing\"\nparent = \"new\"\nprefab = \"/prefabs/missing.rveprefab\"\n",
        )
        .unwrap();
        let paths = HashSet::from([path.clone()]);
        let (previous, errors) = project.reload_prefabs(&paths);
        assert!(errors.is_empty());
        assert!(scene.reload_prefabs().is_err());
        project.restore_prefabs(previous);
        let restored = project.prefab_loader()(&path).unwrap();
        assert_eq!(restored.objects[0].id, "old");
        assert_eq!(scene.view().objects.len(), 3);
    }

    #[test]
    fn physics_material_asset_is_created_loaded_and_saved_with_validation() {
        let temp = TempProject::new(Some(SETTINGS), true);
        let project = OpenProject::open(&temp.0).unwrap();
        let created = project.create_physics_material("", "ice").unwrap();
        assert_eq!(created, "ice.rvephysmat");
        assert!(project.create_physics_material("", "ice").is_err());

        let path = VirtualPath::parse("ice.rvephysmat").unwrap();
        let mut settings = PhysicsMaterialSettings {
            static_friction: 0.05,
            friction_combine: engine_scene::CombineMode::Multiply,
            ..PhysicsMaterialSettings::default()
        };
        project.save_physics_material(&path, &settings).unwrap();
        let saved = PhysicsMaterialSettings::parse(
            path.to_string(),
            &fs::read_to_string(temp.0.join("Assets/ice.rvephysmat")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved, settings);

        settings.bounciness = 2.0;
        assert!(project.save_physics_material(&path, &settings).is_err());
        let missing = VirtualPath::parse("missing.rvephysmat").unwrap();
        assert!(
            project
                .save_physics_material(&missing, &PhysicsMaterialSettings::default())
                .is_err()
        );
    }

    #[test]
    fn edited_height_map_survives_saving_and_reopening_a_project() {
        let temp = TempProject::new(Some(SETTINGS), true);
        let project = OpenProject::open(&temp.0).unwrap();
        let name = project.create_material("", "wall").unwrap();
        let path = VirtualPath::parse(&name).unwrap();
        let mut draft = MaterialAsset::parse(&name, &project.read_text(&name).unwrap()).unwrap();
        draft.properties.insert(
            "height_texture".to_owned(),
            toml::Value::String("/textures/wall_disp_4k.png".to_owned()),
        );
        draft
            .properties
            .insert("height_scale".to_owned(), toml::Value::Float(0.075));
        project.save_material(&path, &draft).unwrap();
        drop(project);

        let reopened = OpenProject::open(&temp.0).unwrap();
        let saved = MaterialAsset::parse(&name, &reopened.read_text(&name).unwrap()).unwrap();
        assert_eq!(saved, draft);
        let resolved = saved.resolve(&engine_scene::ShaderSchema::lit());
        assert_eq!(
            resolved.textures[7].as_ref().unwrap().0.as_str(),
            "textures/wall_disp_4k.png"
        );
        assert_eq!(resolved.lit.unwrap().height_scale, 0.075);
    }

    #[test]
    fn material_and_shader_assets_are_created_without_overwriting() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/materials")).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let material_path = project.create_material("materials", "stone").unwrap();
        assert_eq!(material_path, "materials/stone.rvemat");
        assert!(project.create_material("materials", "stone").is_err());
        let material_source =
            fs::read_to_string(temp.0.join("Assets").join(&material_path)).unwrap();
        MaterialAsset::parse(&material_path, &material_source).unwrap();

        let shader_path = project.create_shader("materials", "stone").unwrap();
        assert_eq!(shader_path, "materials/stone.rveshader");
        assert!(project.create_shader("materials", "stone").is_err());
        let shader_source = fs::read_to_string(temp.0.join("Assets").join(&shader_path)).unwrap();
        ShaderAsset::parse(&shader_path, &shader_source).unwrap();
    }

    #[test]
    fn terrain_asset_creation_writes_manifest_chunk_and_grey_grid_without_overwriting() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/Terrains")).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let (path, terrain) = project.create_terrain_asset("Terrains", "Island").unwrap();
        assert_eq!(path, "Terrains/Island.rveterrain");
        assert_eq!(
            terrain.desc().chunks,
            [engine_terrain::ChunkCoord::new(0, 0)]
        );
        let manifest = fs::read_to_string(temp.0.join("Assets").join(&path)).unwrap();
        let desc = engine_terrain::TerrainDesc::from_toml(&manifest).unwrap();
        assert_eq!(desc.layers[0].albedo, "/Terrains/Island.layers/default.png");
        let chunk_path = temp.0.join("Assets/Terrains/Island.chunks/c_0_0.rvetchunk");
        let chunk = engine_terrain::TerrainChunk::decode(
            &fs::read(chunk_path).unwrap(),
            engine_terrain::ChunkCoord::new(0, 0),
        )
        .unwrap();
        assert_eq!(chunk.coord(), engine_terrain::ChunkCoord::new(0, 0));
        let image = engine_assets::decode_png(
            &fs::read(temp.0.join("Assets/Terrains/Island.layers/default.png")).unwrap(),
        )
        .unwrap();
        assert_eq!((image.width, image.height), (256, 256));
        let pixel = |x: usize, y: usize| &image.rgba[(y * image.width as usize + x) * 4..][..4];
        assert_eq!(pixel(0, 1), &[96, 96, 96, 255]);
        assert_eq!(pixel(1, 1), &[128, 128, 128, 255]);
        assert_eq!(pixel(32, 1), &[96, 96, 96, 255]);

        let (uppercase_path, _) = project
            .create_terrain_asset("Terrains", "Upper-Island.RVETERRAIN")
            .unwrap();
        assert_eq!(uppercase_path, "Terrains/Upper-Island.RVETERRAIN");
        assert!(
            temp.0
                .join("Assets/Terrains/Upper-Island.chunks/c_0_0.rvetchunk")
                .is_file()
        );

        assert!(project.create_terrain_asset("Terrains", "Island").is_err());
        assert_eq!(
            fs::read_to_string(temp.0.join("Assets").join(&path)).unwrap(),
            manifest
        );
    }

    #[test]
    fn failed_settings_save_keeps_the_previous_file() {
        let temp = TempProject::new(Some(SETTINGS), true);
        let project = OpenProject::open(&temp.0).unwrap();
        let camera = project.create_camera_settings("", "Camera").unwrap();
        let post = project.create_post_process("", "Look").unwrap();
        let physics = project.create_physics_material("", "Ice").unwrap();
        let acoustic_source = "preset = \"brick\"\n";
        let acoustic = project
            .create_acoustic_material("", "Wall", acoustic_source)
            .unwrap();

        let save = |path: &str| {
            let path = VirtualPath::parse(path).unwrap();
            match path.as_str().rsplit_once('.').unwrap().1 {
                "camerasettings" => project.save_camera_settings(&path, &CameraSettings::default()),
                "postprocess" => project.save_post_process(&path, &PostProcessSettings::default()),
                "rvephysmat" => {
                    project.save_physics_material(&path, &PhysicsMaterialSettings::default())
                }
                _ => project.save_acoustic_material(&path, acoustic_source),
            }
        };
        for path in [&camera, &post, &physics, &acoustic] {
            let file = temp.0.join("Assets").join(path);
            let mut previous = fs::read_to_string(&file).unwrap();
            previous.push_str("# user comment\n");
            fs::write(&file, &previous).unwrap();
            // Каталог на месте временного файла не даёт начать запись.
            let blocker = temp.0.join("Assets").join(format!("{path}.rve-tmp"));
            fs::create_dir(&blocker).unwrap();
            assert!(save(path).is_err(), "{path}");
            assert_eq!(fs::read_to_string(&file).unwrap(), previous);

            fs::remove_dir(&blocker).unwrap();
            save(path).unwrap();
            assert_ne!(fs::read_to_string(&file).unwrap(), previous);
            assert!(!blocker.exists());
        }
    }

    #[test]
    fn camera_post_process_and_scene_assets_use_valid_defaults_without_overwrite() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/settings")).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let camera = project
            .create_camera_settings("settings", "Camera")
            .unwrap();
        let post = project
            .create_post_process("settings", "Look.POSTPROCESS")
            .unwrap();
        let scene = project.create_scene("settings", "Level").unwrap();
        assert_eq!(camera, "settings/Camera.camerasettings");
        assert_eq!(post, "settings/Look.POSTPROCESS");
        assert_eq!(scene, "settings/Level.rvescene");
        let read = |path: &str| fs::read_to_string(temp.0.join("Assets").join(path)).unwrap();
        assert_eq!(
            CameraSettings::parse(&camera, &read(&camera)).unwrap(),
            CameraSettings::default()
        );
        assert_eq!(
            PostProcessSettings::parse(&post, &read(&post)).unwrap(),
            PostProcessSettings::default()
        );
        let document = SceneDocument::parse(&scene, &read(&scene)).unwrap();
        assert!(
            document
                .objects
                .iter()
                .any(|object| object.camera.is_some())
        );
        assert!(
            project
                .create_camera_settings("settings", "Camera")
                .is_err()
        );
        assert!(
            project
                .create_post_process("settings", "Look.POSTPROCESS")
                .is_err()
        );
        assert!(project.create_scene("settings", "Level").is_err());
        assert!(project.create_scene("missing", "Level").is_err());
    }

    #[test]
    fn collider_physics_material_is_loaded_into_the_editor_world() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/materials")).unwrap();
        fs::write(
            temp.0.join("Assets/materials/ice.rvephysmat"),
            "static_friction = 0.05\nbounciness = 0.9\n",
        )
        .unwrap();
        let source = "[[assets]]\npath = \"/materials/ice.rvephysmat\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"ball\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\nmaterial = \"/materials/ice.rvephysmat\"\n";
        let document = SceneDocument::parse("scene.rvescene", source).unwrap();
        let mut world = World::from_document(&document).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        project.apply_physics_materials(&mut world).unwrap();

        let collider = world
            .object_by_id("ball")
            .unwrap()
            .collider
            .as_ref()
            .unwrap();
        assert_eq!(collider.resolved_material.unwrap().static_friction, 0.05);
    }

    #[test]
    fn camera_settings_asset_edits_are_validated_and_saved() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/cameras")).unwrap();
        fs::write(
            temp.0.join("Assets/cameras/main.camerasettings"),
            "[projection]\nfov_deg = 42.0\n",
        )
        .unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let path = VirtualPath::parse("cameras/main.camerasettings").unwrap();
        let mut settings = CameraSettings::default();
        settings.render.anti_aliasing = engine_scene::AntiAliasing::Taa;
        project.save_camera_settings(&path, &settings).unwrap();
        let saved = CameraSettings::parse(
            path.to_string(),
            &fs::read_to_string(temp.0.join("Assets/cameras/main.camerasettings")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.render.anti_aliasing, engine_scene::AntiAliasing::Taa);

        let missing = VirtualPath::parse("cameras/missing.camerasettings").unwrap();
        assert!(project.save_camera_settings(&missing, &settings).is_err());
    }

    #[test]
    fn acoustic_material_assets_create_from_presets_and_save_only_valid_values() {
        let temp = TempProject::new(Some(SETTINGS), true);
        fs::create_dir_all(temp.0.join("Assets/materials")).unwrap();
        let project = OpenProject::open(&temp.0).unwrap();
        let created = project
            .create_acoustic_material("materials", "Brick", "preset = \"brick\"\n")
            .unwrap();
        assert_eq!(created, "materials/Brick.rveacoustic");
        let path = VirtualPath::parse(&created).unwrap();
        let preset_source = project.read_text(&created).unwrap();
        assert_eq!(
            engine_scene::AcousticMaterialAsset::parse(&created, &preset_source).unwrap(),
            engine_scene::AcousticMaterialPreset::Brick.properties()
        );

        let explicit =
            "absorption = [0.2, 0.3, 0.4]\nscattering = 0.1\ntransmission = [0.01, 0.02, 0.03]\n";
        project.save_acoustic_material(&path, explicit).unwrap();
        assert_eq!(project.read_text(&created).unwrap(), explicit);
        assert!(
            project
                .save_acoustic_material(&path, "absorption = [-1.0, 0.0, 0.0]")
                .is_err()
        );
        assert_eq!(project.read_text(&created).unwrap(), explicit);
        assert!(
            project
                .create_acoustic_material("materials", "Brick", "preset = \"brick\"\n")
                .is_err()
        );
        let explicit_path = project
            .create_acoustic_material("materials", "Custom", explicit)
            .unwrap();
        assert_eq!(explicit_path, "materials/Custom.rveacoustic");
        assert_eq!(project.read_text(&explicit_path).unwrap(), explicit);
    }
}
