//! Play-режим: копия мира сцены и скрипты на главном потоке редактора.

mod terrain;
use crate::play_network::{PlayNetwork, PlayNetworkPlan};
use crate::profile::PlayStep;
use crate::project::read_resource_text;
use crate::scene_edit::EditorScene;
use engine_animation::{AnimationBridge, AnimationEvent};
use engine_assets::{Assets, Model, ModelAnimation};
use engine_audio::{AudioBridge, AudioConfig, AudioEngine, AudioHandle};
use engine_console::{CommandCatalog, CommandLine};
use engine_files::VirtualPath;
use engine_gui::paint::{UiImageData, UiPaint};
use engine_input::{GamepadBackend, GamepadSnapshot, GamepadTuning, PadGate, PresetCache};
use engine_network::SpawnedRoot;
use engine_physics::{
    BodyChange, BodyHandle, ModelGeometry, ModelMesh as PhysicsModelMesh, PhysicsClient,
    PhysicsCommand, PhysicsInitialization, PhysicsReceive, PhysicsSceneDesc, PhysicsSceneSync,
    PhysicsServer, PhysicsServerError, ShapeCache,
};
use engine_project::{
    GamepadSettings, InputSettings, LocalizationSettings, PhysicsSettings, PrefabCatalogFile,
};
use engine_resources::ResourceHandle;
use engine_scene::document::mesh_collider_model;
use engine_scene::prefab::PREFAB_EXTENSION;
use engine_scene::{
    AudioRequest, MIX_SNAPSHOT_EXTENSION, NetMode, ObjectHandle, PrefabTemplate, SceneDocument,
    SoundEventCatalog, VoiceId, World, activity_audio_requests, precision_warnings,
};
use engine_scene_render::ParticleCommandQueue;
use engine_script::{
    CommandError, GamepadRequest, PrefabCatalog, PrefabKind, PrefabRequest, PrefabSpec, PreparedUi,
    ScriptCursor, ScriptEvent, ScriptFrameTime, ScriptHost, ScriptInput, ScriptInterruptHandle,
    ScriptLibrary, ScriptLoadOptions, ScriptTime, SpawnedObject, UiInputBridge, UiRegistry, UiTick,
    WorldChanges,
};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::btree_map::Entry;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Дольше этого вызов скрипта считается зависшим и прерывается, чтобы UI ожил.
const SCRIPT_TIME_LIMIT: Duration = Duration::from_secs(5);

/// Прерывает скрипты, если отмеченный участок выполняется дольше предела.
///
/// Lua прерывается всегда. Rust-скрипт останавливается на ближайшем вызове API движка или
/// проверке `Context::is_interrupted`; цикл без них по-прежнему останавливает редактор.
struct Watchdog {
    shared: Arc<WatchdogShared>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct WatchdogState {
    deadline: Option<Instant>,
    stop: bool,
}

#[derive(Default)]
struct WatchdogShared {
    state: Mutex<WatchdogState>,
    changed: Condvar,
}

impl Watchdog {
    fn start(interrupt: ScriptInterruptHandle, limit: Duration) -> std::io::Result<Self> {
        Self::start_with(move || interrupt.interrupt(), limit)
    }

    fn start_with(fire: impl Fn() + Send + 'static, limit: Duration) -> std::io::Result<Self> {
        let shared = Arc::new(WatchdogShared::default());
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("rve-editor-watchdog".to_owned())
            .spawn(move || watch(&thread_shared, &fire, limit))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    fn set_deadline(&self, deadline: Option<Instant>) {
        lock(&self.shared.state).deadline = deadline;
        self.shared.changed.notify_all();
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        lock(&self.shared.state).stop = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Пока участок не закрыт, срок после срабатывания взводится снова: Rust-вызов прерывается
/// однократно, и следующий зависший Rust-вызов того же участка тоже должен быть прерван.
fn watch(shared: &WatchdogShared, fire: &dyn Fn(), limit: Duration) {
    let mut state = lock(&shared.state);
    while !state.stop {
        state = match state.deadline {
            None => shared
                .changed
                .wait(state)
                .unwrap_or_else(|error| error.into_inner()),
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    fire();
                    state.deadline = Some(now + limit);
                    continue;
                }
                shared
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|error| error.into_inner())
                    .0
            }
        };
    }
}

/// Скелеты и клипы готовятся до регистрации шаблона. GPU-модели загружает viewport.
#[derive(Default)]
struct PrefabAnimations {
    models: BTreeMap<String, Arc<Model>>,
    clips: BTreeMap<String, Arc<Vec<ModelAnimation>>>,
}

impl PrefabAnimations {
    fn load(
        template: &PrefabTemplate,
        assets: &Assets,
        stop: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let mut data = Self::default();
        for object in template.objects() {
            let (Some(animator), Some(mesh)) = (&object.animator, &object.mesh_renderer) else {
                continue;
            };
            if stop() {
                return Err(HEAVY_LOAD_INTERRUPTED.to_owned());
            }
            let path = mesh.model.as_str();
            if let Entry::Vacant(entry) = data.models.entry(path.to_owned()) {
                let model = assets
                    .load_model(&format!("/{path}"))
                    .map_err(|error| error.to_string())?;
                entry.insert(Arc::new(Model {
                    skeleton: model.skeleton,
                    animations: model.animations,
                    meshes: Vec::new(),
                    textures: Vec::new(),
                    lods: Vec::new(),
                }));
            }
            for path in &animator.clips {
                if stop() {
                    return Err(HEAVY_LOAD_INTERRUPTED.to_owned());
                }
                if let Entry::Vacant(entry) = data.clips.entry(path.as_str().to_owned()) {
                    entry.insert(crate::viewport::animation::load_clip_file(
                        assets,
                        path.as_str(),
                    )?);
                }
            }
        }
        Ok(data)
    }
}

fn sync_spawned_animation(
    world: &World,
    bridge: &mut AnimationBridge,
    prefabs: &BTreeMap<String, PrefabAnimations>,
) {
    bridge.sync_spawned(
        world,
        |path| {
            prefabs
                .values()
                .find_map(|a| a.models.get(path.as_str()))
                .cloned()
                .ok_or_else(|| format!("модель {} не загружена", path.as_str()))
        },
        |path| {
            prefabs
                .values()
                .find_map(|a| a.clips.get(path.as_str()))
                .cloned()
                .ok_or_else(|| format!("клип {} не загружен", path.as_str()))
        },
    );
}

/// Префабы Play: быстрые — шаблоны из `[[assets]]` сцены, тяжёлые — записи списка проекта.
/// Быстрые строятся сразу, как в `rve-runtime`; тяжёлые лишь попадают в каталог и грузятся
/// фоновым потоком по заявке хоста.
#[derive(Default)]
pub struct PlayPrefabs {
    /// Owned only when this Play world uses a different document from the
    /// editor. Keep the exact registry supplied to physics and scripts.
    pub(crate) render_scene: Option<Box<EditorScene>>,
    animations: BTreeMap<String, PrefabAnimations>,
    terrain_shapes: ShapeCache,
    terrain_streams: terrain::Streams,
    script_terrains: std::collections::HashMap<String, engine_script::TerrainSnapshot>,
    templates: BTreeMap<String, Arc<PrefabTemplate>>,
    catalog: PrefabCatalog,
    /// Исходники lite-скриптов шаблонов; без них `register_prefab` не скомпилирует класс.
    sources: BTreeMap<String, String>,
    /// Ресурсы проекта для фоновой загрузки тяжёлых префабов; без них они не грузятся.
    resources: Option<ResourceHandle>,
    /// Документ тяжёлого префаба из списка объявляет heavy-скрипт: Play нужна библиотека.
    heavy_prefabs_use_scripts: bool,
    ui: PreparedUi,
    /// Включённые сцены проекта: только они принимаются `rve.scene.load` в Play.
    enabled_scenes: Vec<String>,
}

impl PlayPrefabs {
    /// Freeze the same CPU terrain data the editor currently renders.
    pub fn prepare_terrain_physics(
        &mut self,
        world: &World,
        terrains: &crate::terrain_edit::EditorTerrains,
    ) -> Result<(), String> {
        let mut shapes = ShapeCache::default();
        let mut streams = terrain::Streams::default();
        let mut registered = BTreeSet::new();
        let mut snapshots = std::collections::HashMap::new();
        for object in world.objects() {
            let Some(component) = &object.terrain else {
                continue;
            };
            let path = component.terrain.as_str();
            let Some(terrain) = terrains.by_path(path) else {
                if component.collides {
                    return Err(format!("terrain {path:?} is not loaded in the editor"));
                }
                continue;
            };
            if let Some(pages) = terrain.pages() {
                streams.register(path, pages, component.collides);
                if component.collides && registered.insert(path) {
                    shapes.insert_regional_terrain(path, pages.desc());
                }
            } else {
                let t = terrain.data().full().unwrap();
                snapshots
                    .entry(path.to_owned())
                    .or_insert_with(|| engine_script::TerrainSnapshot::Full(t.clone()));
                if component.collides && registered.insert(path) {
                    shapes.insert_terrain(path, t).map_err(|e| e.to_string())?;
                }
            }
        }
        self.terrain_streams = streams;
        self.terrain_shapes = shapes;
        self.script_terrains = snapshots;
        Ok(())
    }

    /// Хэш сцены с тем же рельефом, который получит физика Play. Считается так же, как в
    /// `rve-player` и `rve-server`; физические материалы мира уже должны быть разрешены.
    pub fn network_scene_hash(
        &self,
        document: &SceneDocument,
        world: &World,
    ) -> Result<[u8; 32], String> {
        let terrain =
            engine_physics::terrain_digest_with(world, &self.terrain_shapes, |path, c| {
                self.terrain_streams.shape(path, c)
            })
            .map_err(|error| error.to_string())?;
        Ok(engine_network::replication::scene_hash_with_terrain(
            engine_network::replication::scene_hash(document),
            terrain,
        ))
    }

    fn load_sound_events(&self, world: &World) -> Result<SoundEventCatalog, String> {
        let paths = world
            .asset_paths()
            .iter()
            .chain(
                self.templates
                    .values()
                    .flat_map(|template| template.assets().iter().map(|asset| &asset.path)),
            )
            .filter(|path| {
                Path::new(path.as_str())
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("rvesound"))
            })
            .collect::<BTreeSet<_>>();
        if paths.is_empty() {
            return Ok(SoundEventCatalog::default());
        }
        let resources = self
            .resources
            .as_ref()
            .ok_or_else(|| "ресурсы проекта недоступны для звуковых событий".to_owned())?;
        let mut catalog = SoundEventCatalog::default();
        for path in paths {
            let label = format!("/{}", path.as_str());
            let source = read_resource_text(resources, &label)?;
            catalog.parse_and_insert(path.as_str(), &source)?;
        }
        let mut mix_paths = world
            .asset_paths()
            .iter()
            .chain(
                self.templates
                    .values()
                    .flat_map(|template| template.assets().iter().map(|asset| &asset.path)),
            )
            .filter(|path| {
                Path::new(path.as_str())
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case(MIX_SNAPSHOT_EXTENSION))
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        for (_, event) in catalog.iter() {
            mix_paths.extend(
                event
                    .dependencies()
                    .into_iter()
                    .filter(|path| {
                        Path::new(path.as_str())
                            .extension()
                            .is_some_and(|extension| {
                                extension.eq_ignore_ascii_case(MIX_SNAPSHOT_EXTENSION)
                            })
                    })
                    .cloned(),
            );
        }
        for path in mix_paths {
            let label = format!("/{}", path.as_str());
            match read_resource_text(resources, &label) {
                Ok(source) => {
                    if let Err(error) = catalog.parse_mix_and_insert(path.as_str(), &source) {
                        catalog.insert_mix_failure(path.as_str(), error);
                    }
                }
                Err(error) => {
                    catalog.insert_mix_failure(path.as_str(), error);
                }
            }
        }
        Ok(catalog)
    }

    /// Загружает `.rveui` из `[[assets]]` сцены и быстрых префабов до загрузки скриптов, как
    /// runtime: `rve.ui.open` открывает и документы, которых нет ни в одном `ui_canvas`.
    pub fn prepare_ui(&mut self, world: &World, assets: &Assets) -> Result<(), String> {
        let paths = world
            .asset_paths()
            .iter()
            .chain(
                self.templates
                    .values()
                    .flat_map(|template| template.assets().iter().map(|asset| &asset.path)),
            )
            .filter(|path| engine_script::is_ui_document(path))
            .collect::<BTreeSet<_>>();
        let Some(resources) = self.resources.as_ref() else {
            if paths.is_empty() {
                return Ok(());
            }
            return Err("ресурсы проекта недоступны для UI Canvas".to_owned());
        };
        self.ui = engine_script::load_ui(&ProjectUiAssets { resources, assets }, paths)?;
        Ok(())
    }

    /// Загружает таблицы строк проекта для Play; вызывать после [`Self::prepare_ui`].
    /// Без `[localization]` ключи UI показываются как есть.
    pub fn prepare_localization(
        &mut self,
        settings: Option<&LocalizationSettings>,
        assets: &Assets,
    ) -> Result<(), String> {
        let Some(settings) = settings else {
            return Ok(());
        };
        let resources = self
            .resources
            .as_ref()
            .ok_or_else(|| "ресурсы проекта недоступны для таблиц строк".to_owned())?;
        self.ui.localization = Some(engine_script::load_localization(
            &ProjectUiAssets { resources, assets },
            settings,
        )?);
        Ok(())
    }

    pub fn ui_images(&self) -> &BTreeMap<String, Arc<UiImageData>> {
        &self.ui.images
    }

    /// Раскрывает каждый `.rveprefab` из `[[assets]]` документа. Префаб, который не читается,
    /// не разбирается или не может быть заспавнен, пропускается: его путь не попадает в
    /// каталог, и `spawn` по нему ошибку не даст. Причина возвращается предупреждением для лога
    /// Play. Префаб с камерой или светом, который используется экземпляром сцены, предупреждения
    /// не даёт. `instanced` — файлы, раскрытые экземплярами документа.
    ///
    /// Записи `heavy` без пути из `[[assets]]` сцены попадают в каталог как тяжёлые. Путь,
    /// который сцена объявила быстрым, остаётся быстрым, даже если он есть в списке проекта.
    /// Документ тяжёлой записи читается только для проверки heavy-скриптов; ассеты и Lua не
    /// открываются. Ошибку чтения здесь не сообщаем: загрузка префаба выведет её позже.
    pub fn load(
        document: &SceneDocument,
        read_text: &mut dyn FnMut(&str) -> Result<String, String>,
        instanced: &[VirtualPath],
        heavy: &PrefabCatalogFile,
    ) -> (Self, Vec<String>) {
        let mut prefabs = Self::default();
        let mut warnings = Vec::new();
        for asset in document
            .assets
            .iter()
            .filter(|asset| is_prefab_path(asset.path.as_str()))
        {
            let path = asset.path.as_str();
            let loaded = PrefabTemplate::load(&asset.path, &mut |child: &VirtualPath| {
                read_text(&format!("/{}", child.as_str()))
            })
            .and_then(|mut template| {
                template.resolve_physics_materials(&mut |child: &VirtualPath| {
                    read_text(&format!("/{}", child.as_str()))
                })?;
                Ok(template)
            });
            let template = match loaded {
                Ok(template) => template,
                Err(error) => {
                    warnings.push(format!("префаб /{path} пропущен: {error}"));
                    continue;
                }
            };
            if let Err(error) = template.check_spawnable() {
                if !instanced.contains(&asset.path) {
                    warnings.push(format!("префаб /{path} пропущен: {error}"));
                }
                continue;
            }
            let sources = match lite_sources(&template, read_text) {
                Ok(sources) => sources,
                Err(error) => {
                    warnings.push(format!("префаб /{path} пропущен: {error}"));
                    continue;
                }
            };
            prefabs.sources.extend(sources);
            prefabs.catalog.insert(
                path,
                PrefabSpec {
                    kind: PrefabKind::Fast,
                    max_instances: asset.max_instances,
                },
            );
            prefabs
                .templates
                .insert(path.to_owned(), Arc::new(template));
        }
        for entry in &heavy.prefabs {
            let Ok(path) = VirtualPath::parse(&entry.path) else {
                warnings.push(format!("префаб {:?} в списке проекта пропущен", entry.path));
                continue;
            };
            let fast_in_scene = document
                .assets
                .iter()
                .any(|asset| asset.path == path && is_prefab_path(asset.path.as_str()));
            if fast_in_scene {
                continue;
            }
            if let Ok(template) = PrefabTemplate::load(&path, &mut |child: &VirtualPath| {
                read_text(&format!("/{}", child.as_str()))
            }) && template
                .objects()
                .iter()
                .any(|object| !object.heavy_scripts.is_empty())
            {
                prefabs.heavy_prefabs_use_scripts = true;
            }
            prefabs.catalog.insert(
                path.as_str(),
                PrefabSpec {
                    kind: PrefabKind::Heavy,
                    max_instances: entry.max_instances,
                },
            );
        }
        let templates = prefabs
            .templates
            .iter()
            .map(|(path, template)| (path.as_str(), template.as_ref()));
        warnings.extend(
            precision_warnings(document, templates, instanced)
                .iter()
                .map(ToString::to_string),
        );
        (prefabs, warnings)
    }

    /// Задаёт ресурсы проекта для загрузки префабов.
    pub fn with_resources(mut self, resources: ResourceHandle) -> Self {
        self.resources = Some(resources);
        self
    }

    /// Выполняется до регистрации быстрых префабов при старте и смене сцены.
    fn prepare_animations(&mut self, assets: Option<&Assets>) -> Result<(), String> {
        for (path, template) in &self.templates {
            if !template
                .objects()
                .iter()
                .any(|object| object.animator.is_some())
            {
                continue;
            }
            let assets =
                assets.ok_or_else(|| format!("префаб /{path}: ресурсы проекта недоступны"))?;
            let animation = PrefabAnimations::load(template, assets, &|| false)
                .map_err(|error| format!("префаб /{path}: {error}"))?;
            self.animations.insert(path.clone(), animation);
        }
        Ok(())
    }

    /// Задаёт включённые сцены проекта для `rve.scene.load`.
    pub fn with_enabled_scenes(mut self, scenes: Vec<String>) -> Self {
        self.enabled_scenes = scenes;
        self
    }

    /// Нужна ли Play библиотека Rust-скриптов: её требуют heavy-скрипты шаблонов быстрых
    /// префабов и документов тяжёлых префабов списка.
    pub fn has_heavy_scripts(&self) -> bool {
        self.heavy_prefabs_use_scripts
            || self.templates.values().any(|template| {
                template
                    .objects()
                    .iter()
                    .any(|object| !object.heavy_scripts.is_empty())
            })
    }
}

struct ProjectUiAssets<'a> {
    resources: &'a ResourceHandle,
    assets: &'a Assets,
}

impl engine_script::UiAssetSource for ProjectUiAssets<'_> {
    fn read_text(&self, label: &str) -> Result<String, String> {
        read_resource_text(self.resources, label)
    }

    fn read_bytes(&self, label: &str) -> Result<Vec<u8>, String> {
        self.resources
            .read_all(label)
            .map_err(|error| format!("{label}: {error}"))?
            .wait()
            .map_err(|error| format!("{label}: {error}"))
    }

    fn read_image(&self, label: &str) -> Result<UiImageData, String> {
        let path =
            VirtualPath::parse(label.trim_start_matches('/')).map_err(|error| error.to_string())?;
        let texture = self
            .assets
            .load_texture(path.as_str())
            .map_err(|error| format!("{label}: {error}"))?;
        Ok(UiImageData::premultiplied(
            [texture.width, texture.height],
            texture.rgba,
        ))
    }
}

fn is_prefab_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension == PREFAB_EXTENSION)
}

/// Исходники lite-скриптов шаблона. Ошибка чтения любого из них делает префаб непригодным.
fn lite_sources(
    template: &PrefabTemplate,
    read_text: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut sources = BTreeMap::new();
    for script in template
        .objects()
        .iter()
        .flat_map(|object| &object.lite_scripts)
    {
        let path = script.path.as_str();
        if !sources.contains_key(path) {
            sources.insert(path.to_owned(), read_text(path)?);
        }
    }
    Ok(sources)
}

/// Тело корня spawn-объекта; `None`, если у корня нет коллайдера и тело не создавалось.
fn root_body(sync: &PhysicsSceneSync, root: ObjectHandle) -> Option<BodyHandle> {
    sync.bindings()
        .iter()
        .rev()
        .find(|binding| binding.object == root)
        .map(|binding| binding.body)
}

/// Геометрия модели для мешевого коллайдера: позиции и индексы мешей.
pub(crate) fn collider_geometry(assets: &Assets, path: &str) -> Result<ModelGeometry, String> {
    let model = assets
        .load_model(path)
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(geometry_from_model(path, &model))
}

pub(crate) fn geometry_from_model(path: &str, model: &engine_assets::Model) -> ModelGeometry {
    ModelGeometry {
        path: path.to_owned(),
        meshes: model
            .meshes
            .iter()
            .filter(|mesh| mesh.is_solid())
            .map(|mesh| PhysicsModelMesh {
                positions: mesh
                    .vertices
                    .iter()
                    .map(|vertex| glam::Vec3::from_array(vertex.position))
                    .collect(),
                indices: mesh.indices.clone(),
            })
            .collect(),
    }
}

/// Имя потока, который готовит тяжёлый префаб для Play.
const HEAVY_LOAD_THREAD: &str = "rve-editor-prefab-load";
const HEAVY_LOAD_INTERRUPTED: &str = "загрузка префаба прервана";

/// Тяжёлый префаб, подготовленный фоновым потоком: шаблон, Lua-исходники и геометрия физики.
/// GPU здесь не нужен: модели редактор подгружает лениво, как и объекты сцены.
struct HeavyPrefab {
    animation: PrefabAnimations,
    template: Arc<PrefabTemplate>,
    sources: BTreeMap<String, String>,
    geometry: Vec<ModelGeometry>,
    ui: PreparedUi,
}

/// Ответ фонового потока. `load_id` отличает ответ текущей загрузки от устаревшей.
struct HeavyReply {
    path: String,
    load_id: u64,
    result: Result<HeavyPrefab, String>,
}

/// Фоновая загрузка тяжёлых префабов Play: по потоку на загрузку, ответы в общий канал.
///
/// Потоки не join-ятся. При остановке сессии флаг `stop` сообщает им, что результат не нужен,
/// а ответы уходят в канал без получателя. Поток, который сейчас читает файл, завершится сам.
struct HeavyLoads {
    resources: Option<ResourceHandle>,
    next_load_id: u64,
    /// Загрузки, ответ на которые ещё ждётся: путь → `load_id`.
    pending: BTreeMap<String, u64>,
    /// Загруженные префабы: путь → модели, на которые он ссылается в физике.
    loaded: BTreeMap<String, Vec<String>>,
    reply_tx: flume::Sender<HeavyReply>,
    replies: flume::Receiver<HeavyReply>,
    stop: Arc<AtomicBool>,
}

impl HeavyLoads {
    fn new(resources: Option<ResourceHandle>) -> Self {
        let (reply_tx, replies) = flume::unbounded();
        Self {
            resources,
            next_load_id: 0,
            pending: BTreeMap::new(),
            loaded: BTreeMap::new(),
            reply_tx,
            replies,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Запускает загрузку `path`. Ошибка означает, что поток не создан, и префаб неудачен.
    fn start(&mut self, path: &str) -> Result<(), String> {
        let resources = self
            .resources
            .clone()
            .ok_or_else(|| format!("{path}: ресурсы проекта недоступны для тяжёлого префаба"))?;
        self.next_load_id += 1;
        let load_id = self.next_load_id;
        let owned = path.to_owned();
        let stop = Arc::clone(&self.stop);
        let replies = self.reply_tx.clone();
        std::thread::Builder::new()
            .name(HEAVY_LOAD_THREAD.to_owned())
            .spawn(move || {
                let result = load_heavy_prefab(&resources, &owned, &stop);
                // Канал закрыт, если сессия уже остановлена: тогда ответ никому не нужен.
                let _ = replies.send(HeavyReply {
                    path: owned,
                    load_id,
                    result,
                });
            })
            .map_err(|error| format!("{path}: не удалось запустить поток загрузки: {error}"))?;
        self.pending.insert(path.to_owned(), load_id);
        Ok(())
    }

    /// Ждёт ли загрузка `path` ответа с номером `load_id`.
    fn is_current(&self, path: &str, load_id: u64) -> bool {
        self.pending.get(path) == Some(&load_id)
    }

    fn try_reply(&self) -> Option<HeavyReply> {
        self.replies.try_recv().ok()
    }

    /// Загрузка получила ответ, поэтому больше не ждётся.
    fn finish(&mut self, path: &str) {
        self.pending.remove(path);
    }

    /// Префаб загружен и зарегистрирован. `models` — пути геометрии, которую он добавил в физику.
    fn mark_loaded(&mut self, path: &str, models: Vec<String>) {
        self.loaded.insert(path.to_owned(), models);
    }

    /// Забывает префаб при выгрузке и возвращает его модели. Загрузка в полёте тоже снимается,
    /// поэтому её ответ станет устаревшим.
    fn forget(&mut self, path: &str) -> Vec<String> {
        self.pending.remove(path);
        self.loaded.remove(path).unwrap_or_default()
    }
}

impl Drop for HeavyLoads {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Готовит тяжёлый префаб в фоновом потоке тем же путём, что и `PlayPrefabs::load`, но читает
/// ресурсы проекта. Прерывание проверяется между шагами: без него поток дочитал бы все файлы
/// после остановки сессии.
fn load_heavy_prefab(
    resources: &ResourceHandle,
    path: &str,
    stop: &AtomicBool,
) -> Result<HeavyPrefab, String> {
    let interrupted = || stop.load(Ordering::Acquire);
    let prefab_path =
        VirtualPath::parse(path).map_err(|_| format!("некорректный путь префаба {path:?}"))?;
    let mut template = PrefabTemplate::load(&prefab_path, &mut |child: &VirtualPath| {
        read_resource_text(resources, &format!("/{}", child.as_str()))
    })
    .map_err(|error| error.to_string())?;
    template
        .resolve_physics_materials(&mut |child: &VirtualPath| {
            read_resource_text(resources, &format!("/{}", child.as_str()))
        })
        .map_err(|error| error.to_string())?;
    template
        .check_spawnable()
        .map_err(|error| error.to_string())?;
    let sources = lite_sources(&template, &mut |script: &str| {
        if interrupted() {
            return Err(HEAVY_LOAD_INTERRUPTED.to_owned());
        }
        read_resource_text(resources, script)
    })?;
    let assets = Assets::with_resources(resources.clone());
    let models = template.mesh_collider_models();
    let mut geometry = Vec::with_capacity(models.len());
    for model in models {
        if interrupted() {
            return Err(HEAVY_LOAD_INTERRUPTED.to_owned());
        }
        geometry.push(collider_geometry(&assets, model)?);
    }
    let ui = engine_script::load_ui(
        &ProjectUiAssets {
            resources,
            assets: &assets,
        },
        template.assets().iter().map(|asset| &asset.path),
    )?;
    let animation = PrefabAnimations::load(&template, &assets, &interrupted)?;
    if interrupted() {
        return Err(HEAVY_LOAD_INTERRUPTED.to_owned());
    }
    Ok(HeavyPrefab {
        animation,
        template: Arc::new(template),
        sources,
        geometry,
        ui,
    })
}

/// Запущенная сцена. Документ не меняется: правки скриптов живут только в этом мире,
/// поэтому Stop возвращает редактор к исходному документу простым удалением сессии.
pub struct PlaySession {
    world: World,
    render_scene: Option<Box<EditorScene>>,
    host: ScriptHost,
    physics: Option<PlayPhysics>,
    terrain_streams: terrain::Streams,
    audio: Option<PlayAudio>,
    /// Сетевой Play: поток `rve-network` и мост. `None` — сеть не используется.
    network: Option<PlayNetwork>,
    /// Корни, созданные с прошлого шага сети. Копятся только при подключённой сети.
    spawned_roots: Vec<SpawnedRoot>,
    /// Аниматоры мира Play: запросы скриптов, время и события `animation_finished`.
    animation: AnimationBridge,
    prefab_animations: BTreeMap<String, PrefabAnimations>,
    watchdog: Watchdog,
    time_limit: Duration,
    paused: bool,
    elapsed: f64,
    unscaled_elapsed: f64,
    frame: u64,
    last_tick: Instant,
    input: ScriptInput,
    pad_gate: PadGate,
    /// Gamepad requests of the last update. They reach the pads at the next `poll_gamepads`, so
    /// the editor delivers them the same way the runtime does.
    gamepad_requests: Vec<GamepadRequest>,
    /// Pad presets the scripts of this session started, by path.
    pad_presets: PresetCache,
    /// Команды эмиттеров частиц, поставленные скриптами с прошлого забора; забирает viewport.
    particle_commands: ParticleCommandQueue,
    particle_dt: f32,
    heavy: HeavyLoads,
    last_step: PlayStep,
    /// Errors not associated with scripts wait for drain_events, such as physics rejecting a body.
    pending_events: Vec<ScriptEvent>,
    ui_input: UiInputBridge,
    ui_text_focus: Arc<AtomicBool>,
    pending_input: Option<ScriptInput>,
    ui_registry: UiRegistry,
    pending_ui_images: Vec<(String, BTreeMap<String, Arc<UiImageData>>)>,
    pending_ui_detach: Vec<String>,
}

/// Сцена, подготовленная к замене в Play. Всё, что может отказать (скрипты, геометрия коллайдеров,
/// ресурсы аниматоров), читается при подготовке, до изменения сессии.
pub struct PlayScene {
    path: String,
    world: World,
    sources: BTreeMap<String, String>,
    sound_events: SoundEventCatalog,
    prefabs: PlayPrefabs,
    model_geometry: Vec<ModelGeometry>,
    animation_models: std::collections::HashMap<String, Result<Arc<Model>, String>>,
    animation_clips: std::collections::HashMap<String, Result<Arc<Vec<ModelAnimation>>, String>>,
    navigation: Option<Arc<engine_nav::NavMap>>,
}

impl PlayScene {
    pub(crate) fn set_render_scene(&mut self, document: EditorScene) {
        self.prefabs.render_scene = Some(Box::new(document));
    }

    /// Готовит сцену `world` с путём `path`. `read_source` читает lite-скрипты.
    pub fn prepare(
        path: &str,
        world: World,
        mut prefabs: PlayPrefabs,
        mut read_source: impl FnMut(&str) -> Result<String, String>,
        assets: &Assets,
    ) -> Result<Self, String> {
        prefabs.prepare_animations(Some(assets))?;
        let sound_events = prefabs.load_sound_events(&world)?;
        let mut sources = BTreeMap::new();
        for object in world.objects() {
            for script in &object.lite_scripts {
                let script_path = script.path.as_str();
                if !sources.contains_key(script_path) {
                    sources.insert(script_path.to_owned(), read_source(script_path)?);
                }
            }
        }
        for (script_path, source) in &prefabs.sources {
            sources
                .entry(script_path.clone())
                .or_insert_with(|| source.clone());
        }
        let model_geometry = PlaySession::load_model_geometry(&world, &prefabs, assets)?;
        let mut animation_models = std::collections::HashMap::new();
        let mut animation_clips = std::collections::HashMap::new();
        for object in world.objects() {
            let (Some(animator), Some(renderer)) = (&object.animator, &object.mesh_renderer) else {
                continue;
            };
            animation_models
                .entry(renderer.model.as_str().to_owned())
                .or_insert_with(|| {
                    crate::viewport::animation::load_model_file(assets, renderer.model.as_str())
                });
            for clip in &animator.clips {
                animation_clips
                    .entry(clip.as_str().to_owned())
                    .or_insert_with(|| {
                        crate::viewport::animation::load_clip_file(assets, clip.as_str())
                    });
            }
        }
        Ok(Self {
            path: path.to_owned(),
            world,
            sources,
            sound_events,
            prefabs,
            model_geometry,
            animation_models,
            animation_clips,
            navigation: None,
        })
    }

    /// Читает навигационную сетку рядом со сценой; `Err` — предупреждение, сцена остаётся без неё.
    pub fn load_navigation(
        &mut self,
        resources: &engine_resources::ResourceHandle,
        terrains: &crate::terrain_edit::EditorTerrains,
    ) -> Result<(), String> {
        self.navigation = crate::nav_bake::load_for_play(
            resources,
            Some(&self.path),
            &self.world,
            &self.model_geometry,
            terrains,
        )?;
        Ok(())
    }
}

/// The project's `[input.gamepad]` as the gamepad backend takes it.
pub fn gamepad_tuning(settings: &GamepadSettings) -> GamepadTuning {
    GamepadTuning {
        stick_deadzone: settings.stick_deadzone,
        trigger_threshold: settings.trigger_threshold,
    }
}

/// Returns the editor's single gamepad backend, creating it on first use and keeping it for later
/// Play sessions. Tests run without devices so they never start SDL.
pub fn editor_gamepads(
    slot: &mut Option<GamepadBackend>,
    tuning: GamepadTuning,
) -> &mut GamepadBackend {
    slot.get_or_insert_with(|| {
        if cfg!(test) {
            GamepadBackend::without_devices(tuning)
        } else {
            GamepadBackend::new(tuning)
        }
    })
}

impl PlaySession {
    /// Запускает сцену. Исходники Lua читаются через `read_source`; скрипты получают `on_start`
    /// перед продвижением часов первого незапаузенного шага.
    #[cfg(test)]
    pub fn start(
        document: &SceneDocument,
        library: Option<&ScriptLibrary>,
        read_source: impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let world = World::from_document(document).map_err(|error| error.to_string())?;
        Self::start_with_world(
            document,
            world,
            library,
            &InputSettings::default(),
            read_source,
        )
    }

    /// Starts from a world whose referenced camera settings are already loaded.
    #[cfg(test)]
    pub fn start_with_world(
        document: &SceneDocument,
        world: World,
        library: Option<&ScriptLibrary>,
        input_settings: &InputSettings,
        read_source: impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        Self::start_with_world_limit(
            document,
            world,
            library,
            input_settings,
            read_source,
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            AnimationBridge::default(),
        )
    }

    /// Starts Play with project input and physics settings, the fast prefabs of the scene, CPU
    /// geometry for mesh colliders, the audio configuration (ресурсы проекта и устройство вывода)
    /// and the animation bridge built from the same world.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_world_and_physics(
        document: &SceneDocument,
        world: World,
        library: Option<&ScriptLibrary>,
        input_settings: &InputSettings,
        read_source: impl FnMut(&str) -> Result<String, String>,
        prefabs: PlayPrefabs,
        model_geometry: Vec<ModelGeometry>,
        physics_settings: &PhysicsSettings,
        audio: AudioConfig,
        animation: AnimationBridge,
    ) -> Result<Self, String> {
        Self::start_with_world_limit(
            document,
            world,
            library,
            input_settings,
            read_source,
            prefabs,
            model_geometry,
            physics_settings,
            SCRIPT_TIME_LIMIT,
            audio,
            animation,
        )
    }

    /// Loads the CPU model geometry required by convex and triangle-mesh colliders of the scene
    /// objects and of the fast prefabs: bodies of spawned objects are inserted with it later.
    pub fn load_model_geometry(
        world: &World,
        prefabs: &PlayPrefabs,
        assets: &Assets,
    ) -> Result<Vec<ModelGeometry>, String> {
        let paths = world
            .objects()
            .iter()
            .filter_map(|object| {
                mesh_collider_model(object.collider.clone(), object.mesh_renderer.as_ref())
            })
            .chain(
                prefabs
                    .templates
                    .values()
                    .flat_map(|template| template.mesh_collider_models()),
            )
            .collect::<BTreeSet<_>>();
        paths
            .into_iter()
            .map(|path| collider_geometry(assets, path))
            .collect()
    }

    #[cfg(test)]
    fn start_with_limit(
        document: &SceneDocument,
        library: Option<&ScriptLibrary>,
        read_source: impl FnMut(&str) -> Result<String, String>,
        time_limit: Duration,
    ) -> Result<Self, String> {
        let world = World::from_document(document).map_err(|error| error.to_string())?;
        Self::start_with_world_limit(
            document,
            world,
            library,
            &InputSettings::default(),
            read_source,
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            time_limit,
            AudioConfig::default(),
            AnimationBridge::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with_world_limit(
        document: &SceneDocument,
        mut world: World,
        library: Option<&ScriptLibrary>,
        input_settings: &InputSettings,
        mut read_source: impl FnMut(&str) -> Result<String, String>,
        mut prefabs: PlayPrefabs,
        model_geometry: Vec<ModelGeometry>,
        physics_settings: &PhysicsSettings,
        time_limit: Duration,
        audio: AudioConfig,
        animation: AnimationBridge,
    ) -> Result<Self, String> {
        let assets = prefabs.resources.clone().map(Assets::with_resources);
        prefabs.prepare_animations(assets.as_ref())?;
        let sound_events = prefabs.load_sound_events(&world)?;
        let PlayPrefabs {
            render_scene,
            animations: prefab_animations,
            mut terrain_shapes,
            mut terrain_streams,
            mut script_terrains,
            templates,
            catalog,
            mut sources,
            resources,
            heavy_prefabs_use_scripts: _,
            enabled_scenes,
            ui,
        } = prefabs;
        for object in world.objects() {
            for script in &object.lite_scripts {
                let path = script.path.as_str();
                if !sources.contains_key(path) {
                    sources.insert(path.to_owned(), read_source(path)?);
                }
            }
        }
        let interrupt = ScriptInterruptHandle::new();
        let watchdog = Watchdog::start(interrupt.clone(), time_limit)
            .map_err(|error| format!("не удалось запустить watchdog скриптов: {error}"))?;
        watchdog.set_deadline(Some(Instant::now() + time_limit));
        let mut host = ScriptHost::load_with_options(
            &world,
            document.source_label(),
            &sources,
            library,
            ScriptLoadOptions {
                interrupt,
                call_time_limit: None,
                input: input_settings.clone(),
                prefabs: catalog,
            },
        )
        .map_err(|error| error.to_string())?;
        host.set_enabled_scenes(&enabled_scenes)?;
        host.set_fixed_step_config(
            physics_settings.fixed_hz,
            physics_settings.max_substeps as usize,
        )?;
        let ui_text_focus = Arc::new(AtomicBool::new(false));
        let ui_input = UiInputBridge::new(Arc::clone(&ui_text_focus));
        let mut ui_registry = UiRegistry::default();
        ui_registry.register(&mut host, &ui)?;
        // Регистрация компилирует Lua шаблонов: зависший top-level chunk прерывает watchdog.
        for (path, template) in templates {
            host.register_prefab(&world, &path, template, &sources)
                .map_err(|error| error.to_string())?;
        }
        watchdog.set_deadline(None);
        host.set_cursor(ScriptCursor::from(world.active_camera_cursor()));
        let mut desc = PhysicsSceneDesc::from_world(
            &world,
            &model_geometry,
            glam::Vec3::from_array(physics_settings.gravity),
            physics_settings.fixed_hz,
            physics_settings.max_substeps as usize,
        )
        .map_err(|error| error.to_string())?;
        desc.collision_matrix = physics_settings.collision_matrix.masks;
        world.recalculate_world_matrices();
        terrain_streams.prepare(
            &world,
            &desc,
            Vec::new(),
            &mut terrain_shapes,
            &mut script_terrains,
        )?;
        host.set_terrains(script_terrains);
        let (driver, sync) = desc
            .build_with_terrains(&world, &mut terrain_shapes)
            .map_err(|error| error.to_string())?;
        let (physics, initial_snapshot) =
            PlayPhysics::start(driver, sync, model_geometry, terrain_shapes)?;
        host.set_physics_snapshot_with_sync(initial_snapshot, &physics.sync);
        host.set_audio_spatializer(match audio.spatializer {
            engine_audio::Spatializer::Hrtf => engine_scene::AudioSpatializer::Hrtf,
            engine_audio::Spatializer::Panning => engine_scene::AudioSpatializer::Panning,
        });
        let mut audio = PlayAudio::start(audio, resources.clone())?;
        // Матрицы до первого кадра не посчитаны; play_on_start берёт позиции из них.
        world.recalculate_world_matrices();
        audio.bridge.start(&world, &sound_events);
        Ok(Self {
            world,
            host,
            physics: Some(physics),
            render_scene,
            terrain_streams,
            audio: Some(audio),
            network: None,
            spawned_roots: Vec::new(),
            animation,
            prefab_animations,
            watchdog,
            time_limit,
            paused: false,
            elapsed: 0.0,
            unscaled_elapsed: 0.0,
            frame: 0,
            last_tick: Instant::now(),
            last_step: PlayStep::default(),
            pending_events: Vec::new(),
            ui_input,
            ui_text_focus,
            pending_input: None,
            ui_registry,
            pending_ui_images: Vec::new(),
            pending_ui_detach: Vec::new(),
            input: ScriptInput::default(),
            pad_gate: PadGate::default(),
            gamepad_requests: Vec::new(),
            pad_presets: PresetCache::default(),
            particle_commands: ParticleCommandQueue::default(),
            particle_dt: 0.0,
            heavy: HeavyLoads::new(resources),
        })
    }

    /// Подключает сеть к запущенной сцене. Вызывается сразу после старта и до первого шага: `on_start`
    /// выполняется на нём и должен видеть режим сети, как в runtime. Ошибка сокета не запускает Play.
    pub fn attach_network(&mut self, plan: PlayNetworkPlan) -> Result<(), String> {
        self.network = Some(PlayNetwork::start(plan, &mut self.world, &mut self.host)?);
        Ok(())
    }

    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    /// Loads the editor-isolated save file before the first Play callback.
    pub fn load_save_file(
        &mut self,
        path: &Path,
        schema: &engine_script::SaveSchema,
    ) -> Result<(), String> {
        self.host.load_save_file(path, schema)
    }

    /// Общее качество тумана до первого шага сессии.
    pub fn set_fog_quality(&mut self, quality: engine_scene::FogQuality) {
        self.host.set_fog_quality(quality);
    }

    /// Общее качество тумана: начальное или выбранное скриптами.
    pub fn fog_quality(&self) -> engine_scene::FogQuality {
        self.host.fog_quality()
    }

    pub fn render_parts(&mut self) -> (&mut World, &AnimationBridge, Option<&mut EditorScene>) {
        (
            &mut self.world,
            &self.animation,
            self.render_scene.as_deref_mut(),
        )
    }
    pub fn render_scene(&self) -> Option<&EditorScene> {
        self.render_scene.as_deref()
    }

    /// Замеры последнего выполненного шага Play.
    pub fn last_step(&self) -> PlayStep {
        self.last_step
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Курсор, установленный скриптами последним успешным вызовом или флагами камеры при старте.
    pub fn cursor(&self) -> ScriptCursor {
        self.host.cursor()
    }

    /// Пауза не накапливает время: первый кадр после неё получает обычный шаг.
    /// Звук на паузе замолкает; позиции и запуски в это время не обрабатываются.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.last_tick = Instant::now();
        if let Some(audio) = &self.audio {
            // Поток звука уже остановлен, если команда не принята; тишина тогда не нужна.
            let _ = audio.handle.set_paused(paused);
        }
    }

    /// Вводит состояние кнопок и клавиш для следующего обновления.
    pub fn input_mut(&mut self) -> &mut ScriptInput {
        &mut self.input
    }

    /// Обновляет игровой UI до скриптов и возвращает кадр ввода с удалёнными UI-событиями.
    pub fn update_ui_input(&mut self, tick: UiTick) -> ScriptInput {
        let input = self.input.take_frame();
        let masked = self
            .ui_input
            .tick(&mut self.host, input, tick, self.elapsed);
        self.pending_input = Some(masked);
        masked
    }

    pub fn ui_text_focused(&self) -> bool {
        self.ui_text_focus.load(Ordering::Acquire)
    }

    pub fn ui_paint(&mut self) -> UiPaint {
        self.host.ui_mut().paint()
    }

    pub fn drain_ui_images(&mut self) -> Vec<(String, BTreeMap<String, Arc<UiImageData>>)> {
        std::mem::take(&mut self.pending_ui_images)
    }

    pub fn drain_ui_detach(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_ui_detach)
    }

    /// Reads the gamepads for the next update and delivers the gamepad requests of the last
    /// update. Pads count only while `accepting` is true: the editor window has focus and the
    /// console is closed. Otherwise they read as released, rumble stops and is dropped, and the
    /// lights and trigger effects wait in the backend until input is accepted again.
    pub fn poll_gamepads(&mut self, gamepads: &mut GamepadBackend, accepting: bool) {
        gamepads.poll();
        let pads = gamepads.snapshot();
        self.apply_gamepads(&pads, accepting);
        gamepads.set_output_active(accepting);
        let mut rumble = Vec::new();
        for request in std::mem::take(&mut self.gamepad_requests) {
            match request {
                GamepadRequest::Rumble(request) => {
                    rumble.push((request.pad, request.strong, request.weak, request.seconds));
                }
                GamepadRequest::TriggerRumble(request) => gamepads.rumble_triggers(
                    request.pad,
                    request.strong,
                    request.weak,
                    request.seconds,
                ),
                GamepadRequest::Light { pad, color } => gamepads.set_light(pad, color),
                GamepadRequest::PlayerLights { pad, mask } => gamepads.set_player_lights(pad, mask),
                GamepadRequest::TriggerEffect {
                    pad,
                    trigger,
                    effect,
                } => gamepads.set_trigger_effect(pad, trigger, effect),
                GamepadRequest::PlayPreset { pad, path } => {
                    let resources = self.heavy.resources.as_ref();
                    let preset = self.pad_presets.load(path.as_str(), || {
                        resources
                            .ok_or_else(|| "project resources are unavailable".to_owned())?
                            .read_all(format!("/{path}"))
                            .map_err(|error| error.to_string())?
                            .wait()
                            .map_err(|error| error.to_string())
                    });
                    if let Some(preset) = preset {
                        gamepads.play_preset(pad, preset, 0.0, 1);
                    }
                }
                GamepadRequest::StopPreset { pad } => gamepads.stop_preset(pad),
            }
        }
        gamepads.rumble_frame(rumble);
    }

    fn apply_gamepads(&mut self, pads: &GamepadSnapshot, accepting: bool) {
        for (index, pad) in self.pad_gate.apply(accepting, pads).iter().enumerate() {
            self.input
                .set_pad(index, pad.connected, pad.buttons, pad.axes);
            self.input
                .set_pad_device(index, pad.kind.code(), pad.caps, pad.abi_touch());
        }
    }

    pub(crate) fn clear_input(&mut self) {
        self.input.release_all();
        self.input.clear_pointer();
    }

    pub fn command_catalog(&self) -> CommandCatalog {
        self.host.command_catalog()
    }

    /// Executes a console callback under the same watchdog used for Play updates.
    pub fn execute_command(&mut self, command: &CommandLine) -> Result<(), CommandError> {
        self.watchdog
            .set_deadline(Some(Instant::now() + self.time_limit));
        let result = self.host.execute_command(&mut self.world, command);
        self.watchdog.set_deadline(None);
        self.apply_world_changes();
        result
    }

    /// Выполняет один кадр скриптов, если сцена не на паузе.
    pub fn tick(&mut self) -> Result<(), String> {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        self.step(dt)
    }

    fn step(&mut self, dt: f32) -> Result<(), String> {
        // Регистрация готового префаба не выполняет кадр, поэтому её можно делать и на паузе.
        let replies_started = Instant::now();
        self.receive_heavy_replies();
        let prefab_replies = replies_started.elapsed();
        if self.paused {
            return Ok(());
        }
        let mut physics_wait = Duration::ZERO;
        if let Some(physics) = &mut self.physics {
            let started = Instant::now();
            physics.receive(&mut self.world, &mut self.host)?;
            physics_wait = started.elapsed();
        }
        if let Some(network) = &mut self.network {
            network.receive(&mut self.world, &mut self.host);
        }
        self.host.set_input(
            self.pending_input
                .take()
                .unwrap_or_else(|| self.input.take_frame()),
        );
        self.watchdog
            .set_deadline(Some(Instant::now() + self.time_limit));
        self.host.start(
            &mut self.world,
            ScriptTime {
                elapsed: self.elapsed,
                frame: self.frame,
            },
        );
        self.watchdog.set_deadline(None);
        let frame_time = ScriptFrameTime::advance(
            dt,
            self.host.time_scale(),
            self.elapsed,
            self.unscaled_elapsed,
            self.host.fixed_dt(),
            self.frame.saturating_add(1),
        );
        self.elapsed = frame_time.elapsed;
        self.unscaled_elapsed = frame_time.unscaled_elapsed;
        self.frame = frame_time.frame;
        self.watchdog
            .set_deadline(Some(Instant::now() + self.time_limit));
        let mut had_markers = false;
        self.host
            .update_frame_with_animation(&mut self.world, frame_time, |host, world| {
                sync_spawned_animation(world, &mut self.animation, &self.prefab_animations);
                self.animation.apply(host.drain_animation_requests());
                let events = self.animation.advance(frame_time.dt);
                let mut finished = Vec::new();
                let mut markers = Vec::new();
                for event in events {
                    match event {
                        AnimationEvent::Finished { object, motion } => {
                            finished.push((object, motion))
                        }
                        AnimationEvent::Marker {
                            object,
                            motion,
                            clip,
                            marker,
                        } => markers.push((object, motion, clip, marker)),
                    }
                }
                host.queue_animation_events(world, finished);
                host.set_animation_matches(self.animation.matches());
                had_markers = !markers.is_empty();
                markers
            });
        if had_markers && self.animation.pose_parents_changed(&self.world) {
            sync_spawned_animation(&self.world, &mut self.animation, &self.prefab_animations);
        }
        self.watchdog.set_deadline(None);
        self.gamepad_requests = self.host.take_gamepad_requests();
        if let Some(network) = &mut self.network {
            network.apply(&mut self.world, &mut self.host);
        }
        let world_started = Instant::now();
        self.apply_world_changes();
        self.tick_network();
        let world_changes = world_started.elapsed();
        let physics_started = Instant::now();
        let mut physics_step = Duration::ZERO;
        if let Some(physics) = &mut self.physics {
            let mut commands = self.host.drain_physics_commands();
            physics.insert_returned(&mut self.world);
            let synced = physics
                .sync
                .sync_world_commands(&mut self.world)
                .map_err(|error| error.to_string())?;
            // Соединения сверяются после всех вставок и удалений тел этого кадра, как в runtime.
            let client = self.host.network_mode() == NetMode::Client;
            let joints = physics.sync.sync_joints(&self.world, client);
            physics.warnings.extend(
                physics
                    .sync
                    .take_warnings()
                    .into_iter()
                    .map(|error| format!("физика: привязка не обновлена: {error}")),
            );
            commands.extend(synced);
            commands.append(&mut physics.velocities);
            self.terrain_streams
                .update(&mut self.world, &mut self.host, physics, &commands)?;
            let mut changes = std::mem::take(&mut physics.changes);
            changes.extend(joints);
            physics
                .client
                .step_with_changes(frame_time.dt, changes, commands)
                .map_err(|error| error.to_string())?;
            physics_step = physics_started.elapsed();
        }
        self.last_step = PlayStep {
            script: self.host.last_update_profile(),
            physics_wait,
            physics_step,
            world_changes,
            prefab_replies,
        };
        // Редактор не вызывает build_frame, поэтому матрицы пересчитываются здесь.
        self.world.recalculate_world_matrices();
        self.world.advance_trails(frame_time.dt);
        self.particle_commands
            .push_tick(&self.world, self.host.drain_particle_commands());
        let particle_dt = self.particle_dt + frame_time.dt;
        self.particle_dt = if particle_dt.is_finite() {
            particle_dt
        } else {
            f32::MAX
        };
        if let Some(audio) = &mut self.audio {
            audio
                .bridge
                .apply(self.host.drain_audio_requests(), &self.world);
            audio
                .bridge
                .sync_positions_at(&self.world, Duration::from_secs_f64(self.elapsed.max(0.0)));
        }
        Ok(())
    }

    /// Шаг сети после spawn и despawn. Корни передаются мосту один раз, даже без сети.
    fn tick_network(&mut self) {
        if let Some(network) = &mut self.network {
            network.tick(&mut self.world, &mut self.host, &mut self.spawned_roots);
        }
        self.spawned_roots.clear();
    }

    /// Применяет закоммиченные скриптами изменения мира: spawn, destroy и заявки тяжёлых
    /// префабов. Порядок тот же, что в `rve-runtime`: тела удаляются и вставляются до
    /// синхронизации поз, поэтому новые тела не телепортируются. Выгрузка может сразу запросить
    /// новую загрузку (отложенный spawn), поэтому заявки вычитываются, пока очередь не опустеет.
    fn apply_world_changes(&mut self) {
        let activity_requests = self.apply_activity_changes();
        if let Some(audio) = &mut self.audio
            && !activity_requests.is_empty()
        {
            audio.bridge.apply(activity_requests, &self.world);
        }
        loop {
            let WorldChanges {
                spawned,
                despawned,
                prefab_requests,
                scene_replaced,
            } = self.host.drain_world_changes();
            if spawned.is_empty()
                && despawned.is_empty()
                && prefab_requests.is_empty()
                && scene_replaced.is_none()
            {
                return;
            }
            if self.network.is_some() {
                self.spawned_roots
                    .extend(spawned.iter().map(|object| SpawnedRoot {
                        handle: object.handle,
                        prefab: object.prefab.clone(),
                    }));
            }
            let objects_changed = !spawned.is_empty() || !despawned.is_empty();
            self.apply_spawns(spawned, &despawned);
            if objects_changed {
                sync_spawned_animation(&self.world, &mut self.animation, &self.prefab_animations);
            }
            if let Some(replacement) = scene_replaced {
                self.apply_scene_added(&replacement.added);
            }
            self.apply_prefab_requests(prefab_requests);
        }
    }

    /// Переключает тела объектов с изменившейся действующей активностью, как в `rve-runtime`:
    /// тела неактивных объектов удаляются, тела активированных создаются заново. Возвращает заявки
    /// звука: источники неактивных объектов останавливаются, у показанных запускаются `play_on_start`.
    fn apply_activity_changes(&mut self) -> Vec<AudioRequest> {
        let changed = self.world.take_activity_changes();
        if changed.is_empty() {
            return Vec::new();
        }
        let (hidden, shown): (Vec<ObjectHandle>, Vec<ObjectHandle>) = changed
            .into_iter()
            .partition(|&object| self.world.active_in_hierarchy(object) != Some(true));
        if let Some(physics) = &mut self.physics {
            physics.changes.extend(physics.sync.remove_objects(&hidden));
            let unbound: Vec<ObjectHandle> = physics
                .sync
                .unbound_objects(&shown)
                .into_iter()
                .filter(|object| self.world.is_alive(*object))
                .collect();
            if !unbound.is_empty() {
                match physics.sync.insert_objects(
                    &self.world,
                    &unbound,
                    &physics.geometry,
                    &mut physics.shapes,
                ) {
                    Ok(inserted) => physics.changes.extend(inserted),
                    Err(error) => self.pending_events.push(physics_error_event(format!(
                        "физика не создала тела активированных объектов: {error}"
                    ))),
                }
            }
            physics.warnings.extend(
                physics
                    .sync
                    .take_warnings()
                    .into_iter()
                    .map(|error| error.to_string()),
            );
        }
        activity_audio_requests(&self.world, &hidden, &shown)
    }

    /// Вставляет тела spawn-объектов и удаляет тела уничтоженных. Отказ физики откатывает spawn;
    /// тело до вставки не создаётся, поэтому удалять нечего.
    fn apply_spawns(&mut self, spawned: Vec<SpawnedObject>, despawned: &[ObjectHandle]) {
        if spawned.is_empty() && despawned.is_empty() {
            return;
        }
        let mut requests: Vec<AudioRequest> = despawned
            .iter()
            .map(|&object| AudioRequest::StopSource { object, fade: 0.0 })
            .collect();
        if let Some(physics) = &mut self.physics {
            physics
                .changes
                .extend(physics.sync.remove_objects(despawned));
        }
        for spawned in &spawned {
            // Объект, созданный и удалённый в одной фазе, уже не жив: тело и звук ему не нужны.
            if !self.world.is_alive(spawned.handle) {
                continue;
            }
            if let Some(physics) = &mut self.physics {
                // Объект, который активация этого кадра уже вставила, второе тело не получает.
                let fresh = physics.sync.unbound_objects(&spawned.objects);
                let inserted = physics.sync.insert_objects(
                    &self.world,
                    &fresh,
                    &physics.geometry,
                    &mut physics.shapes,
                );
                physics.warnings.extend(
                    physics
                        .sync
                        .take_warnings()
                        .into_iter()
                        .map(|error| error.to_string()),
                );
                match inserted {
                    Ok(inserted) => {
                        physics.changes.extend(inserted);
                        if let Some(velocity) = spawned.initial_velocity
                            && let Some(body) = root_body(&physics.sync, spawned.handle)
                        {
                            physics
                                .velocities
                                .push(PhysicsCommand::SetVelocity { body, velocity });
                        }
                    }
                    Err(error) => {
                        self.host.revert_spawn(
                            &mut self.world,
                            spawned.handle,
                            &format!("физика отклонила объект {:?}: {error}", spawned.prefab),
                        );
                        continue;
                    }
                }
            }
            requests.extend(
                spawned
                    .objects
                    .iter()
                    .filter(|&&object| {
                        self.world
                            .audio_source(object)
                            .is_some_and(|audio| audio.play_on_start)
                            && self.world.active_in_hierarchy(object) == Some(true)
                    })
                    .map(|&object| AudioRequest::PlaySource {
                        object,
                        voice: VoiceId::allocate(),
                    }),
            );
        }
        if let Some(audio) = &mut self.audio {
            audio.bridge.apply(requests, &self.world);
        }
    }

    /// Навигационная сетка стартовой сцены; вызывается до первого шага.
    pub fn set_navigation(&mut self, navigation: Option<Arc<engine_nav::NavMap>>) {
        self.host.set_navigation_map(navigation);
    }

    /// Запрос `rve.scene.load`, принятый последним кадром. Его выполняет редактор через
    /// [`Self::replace_scene`] после подготовки сцены.
    pub fn take_scene_request(&mut self) -> Option<String> {
        self.host.take_scene_request()
    }

    /// Запросы окна и системных диалогов, принятые скриптами Play с прошлого чтения.
    pub fn take_platform_requests(&mut self) -> Vec<engine_script::PlatformRequest> {
        self.host.take_platform_requests()
    }

    /// Передаёт скриптам результат диалога; пустой список — диалог отменён.
    pub fn complete_file_dialog(&mut self, id: u64, paths: Vec<std::path::PathBuf>) {
        self.host.complete_file_dialog(id, paths);
    }

    /// Returns whether a successful script callback requested stopping editor Play mode.
    pub fn take_quit_request(&mut self) -> bool {
        self.host.take_quit_request()
    }

    /// Сообщает о неудачной загрузке запрошенной сцены; текущая сцена продолжает работать.
    pub fn report_scene_failure(&mut self, path: &str, message: &str) {
        self.host.report_scene_failure(path, message);
    }

    /// Заменяет несохраняемую часть сессии сценой `scene`. Документ редактора не меняется.
    /// Все отказы проверок происходят до изменения мира: при ошибке сессия остаётся прежней.
    pub fn replace_scene(&mut self, scene: PlayScene) -> Result<(), String> {
        if self.network.is_some() {
            return Err("смена сцены при активной сети пока не поддерживается".to_owned());
        }
        let PlayScene {
            path,
            mut world,
            sources,
            sound_events,
            mut prefabs,
            model_geometry,
            animation_models,
            animation_clips,
            navigation,
        } = scene;
        // Тела новой сцены должны строиться, как при старте: иначе замена отвергается до изменений.
        let mut desc =
            PhysicsSceneDesc::from_world(&world, &model_geometry, glam::Vec3::ZERO, 60, 8)
                .map_err(|error| error.to_string())?;
        world.recalculate_world_matrices();
        let mut staged_added = None;
        let staged_physics = if let Some(physics) = &self.physics {
            let mut trial = self.world.clone();
            let replacement = trial
                .replace_nonpersistent(world.clone())
                .map_err(|error| error.to_string())?;
            let mut sync = physics.sync.clone();
            let mut warnings = physics.warnings.clone();
            warnings.extend(
                sync.take_warnings()
                    .into_iter()
                    .map(|error| error.to_string()),
            );
            let mut changes = sync.remove_objects(&replacement.removed);
            desc.collision_matrix = physics.snapshot.collision_matrix();
            if !prefabs.terrain_streams.is_empty() {
                // Use the final camera/placements and the surviving physics
                // handles. The incoming world's object indices can be reused.
                trial.recalculate_world_matrices();
                let retained = physics
                    .snapshot
                    .terrain_demand_after(
                        physics.changes.iter().chain(&changes),
                        &physics.velocities,
                    )
                    .map_err(|e| e.to_string())?;
                prefabs.terrain_streams.prepare(
                    &trial,
                    &desc,
                    retained,
                    &mut prefabs.terrain_shapes,
                    &mut prefabs.script_terrains,
                )?;
            }
            let mut shapes = prefabs.terrain_shapes.clone();
            sync.start_streamed_terrains(&mut shapes);
            let mut geometry = physics.geometry.clone();
            for model in &model_geometry {
                if !geometry.iter().any(|known| known.path == model.path) {
                    geometry.push(model.clone());
                }
            }
            changes.extend(
                sync.insert_objects(&trial, &replacement.added, &geometry, &mut shapes)
                    .map_err(|error| error.to_string())?,
            );
            for warning in sync.take_warnings() {
                if matches!(
                    &warning,
                    engine_physics::PhysicsSceneSyncError::Scene(
                        engine_physics::PhysicsSceneError::TerrainBodyLimit { .. }
                    )
                ) {
                    return Err(warning.to_string());
                }
                warnings.push(warning.to_string());
            }
            staged_added = Some(replacement.added);
            Some((sync, shapes, geometry, changes, warnings))
        } else {
            prefabs.terrain_streams.prepare(
                &world,
                &desc,
                Vec::new(),
                &mut prefabs.terrain_shapes,
                &mut prefabs.script_terrains,
            )?;
            None
        };
        desc.build_with_terrains(&world, &mut prefabs.terrain_shapes.clone())
            .map_err(|error| error.to_string())?;
        // Префабы и UI проверяются до любых изменений и применяются только после замены мира.
        let scene_prefabs = self
            .host
            .check_scene_prefabs(&world, &prefabs.catalog, &prefabs.templates, &sources)
            .map_err(|error| error.to_string())?;
        let ui_registration = self.ui_registry.prepare(&prefabs.ui)?;
        let time = self.script_time();
        let replacement = self
            .host
            .replace_scene(&mut self.world, world, &sources, &path, time)?;
        // Старые скрипты уже получили on_destroy с прежней сеткой, новые ещё не запускались.
        self.host.set_navigation_map(navigation);
        self.render_scene = prefabs.render_scene;
        self.terrain_streams = prefabs.terrain_streams;
        self.host.set_terrains(prefabs.script_terrains);
        if let Some(added) = staged_added {
            debug_assert_eq!(added, replacement.added);
        }
        self.ui_registry.commit(&mut self.host, ui_registration);
        self.host.apply_scene_prefabs(scene_prefabs);
        for (path, animation) in prefabs.animations {
            self.prefab_animations.entry(path).or_insert(animation);
        }
        self.animation.replace_objects(
            &self.world,
            &replacement.removed,
            &replacement.added,
            |model| {
                animation_models
                    .get(model.as_str())
                    .cloned()
                    .unwrap_or_else(|| Err(format!("модель {} не загружена", model.as_str())))
            },
            |clip| {
                animation_clips
                    .get(clip.as_str())
                    .cloned()
                    .unwrap_or_else(|| Err(format!("клип {} не загружен", clip.as_str())))
            },
        );
        if let (Some(physics), Some((sync, shapes, geometry, changes, warnings))) =
            (&mut self.physics, staged_physics)
        {
            physics.sync = sync;
            physics.shapes = shapes;
            physics.geometry = geometry;
            physics.changes.extend(changes);
            physics.warnings = warnings;
        }
        self.pending_ui_images
            .push((format!("play:scene:{path}"), prefabs.ui.images));
        self.world.recalculate_world_matrices();
        if let Some(audio) = &mut self.audio {
            audio.bridge.scene_replaced(&self.world, &sound_events);
        }
        Ok(())
    }

    /// Звук объектов, добавленных заменой сцены. Их тела привязаны уже в `replace_scene`, удалённые
    /// обработаны в `apply_spawns`.
    fn apply_scene_added(&mut self, added: &[ObjectHandle]) {
        let requests: Vec<AudioRequest> = added
            .iter()
            .copied()
            .filter(|&object| self.world.is_alive(object))
            .filter(|&object| {
                self.world
                    .audio_source(object)
                    .is_some_and(|audio| audio.play_on_start)
                    && self.world.active_in_hierarchy(object) == Some(true)
            })
            .map(|object| AudioRequest::PlaySource {
                object,
                voice: VoiceId::allocate(),
            })
            .collect();
        if let Some(audio) = &mut self.audio {
            audio.bridge.apply(requests, &self.world);
        }
    }

    /// Выполняет заявки хоста на тяжёлые префабы. Загрузку запускает фоновый поток; выгрузка
    /// снимает геометрию физики и сообщает хосту, что ресурсы ушли.
    fn apply_prefab_requests(&mut self, requests: Vec<PrefabRequest>) {
        for request in requests {
            match request {
                PrefabRequest::Load(path) => {
                    if let Err(error) = self.heavy.start(&path) {
                        self.host.prefab_failed(&self.world, &path, &error);
                    }
                }
                PrefabRequest::Unload(path) => {
                    self.prefab_animations.remove(&path);
                    let models = self.heavy.forget(&path);
                    self.pending_ui_detach.push(format!("heavy:{path}"));
                    if let Some(physics) = &mut self.physics {
                        physics.remove_heavy_geometry(&models);
                    }
                    self.host.prefab_released(&path);
                }
            }
        }
    }

    /// Забирает готовые ответы фоновых загрузок, не дожидаясь их.
    fn receive_heavy_replies(&mut self) {
        while let Some(reply) = self.heavy.try_reply() {
            self.apply_heavy_reply(reply);
        }
    }

    /// Регистрирует загруженный префаб и добавляет его геометрию в физику. Неудачная загрузка
    /// или регистрация переводит префаб в `failed`: его ожидающие spawn получают Error. Ответ
    /// устаревшей загрузки отбрасывается.
    fn apply_heavy_reply(&mut self, reply: HeavyReply) {
        let HeavyReply {
            path,
            load_id,
            result,
        } = reply;
        if !self.heavy.is_current(&path, load_id) {
            return;
        }
        self.heavy.finish(&path);
        let HeavyPrefab {
            animation,
            template,
            sources,
            geometry,
            ui,
        } = match result {
            Ok(prefab) => prefab,
            Err(error) => {
                self.host.prefab_failed(&self.world, &path, &error);
                return;
            }
        };
        if let Some(warning) = template.precision_warning() {
            // У корня префаба пустой id.
            let message = if warning.object_id.is_empty() {
                warning.message.clone()
            } else {
                format!("объект {}: {}", warning.object_id, warning.message)
            };
            self.pending_events.push(ScriptEvent {
                level: engine_script::ScriptEventLevel::Warn,
                source: warning.source.clone(),
                message,
            });
        }
        // Регистрация компилирует Lua шаблона: зависший top-level chunk прерывает watchdog.
        self.watchdog
            .set_deadline(Some(Instant::now() + self.time_limit));
        let registered = self
            .ui_registry
            .register(&mut self.host, &ui)
            .and_then(|()| {
                self.host
                    .register_prefab(&self.world, &path, template, &sources)
                    .map_err(|error| error.to_string())
            });
        self.watchdog.set_deadline(None);
        if let Err(error) = registered {
            self.host
                .prefab_failed(&self.world, &path, &error.to_string());
            return;
        }
        if !ui.images.is_empty() {
            self.pending_ui_images
                .push((format!("heavy:{path}"), ui.images));
        }
        let models = geometry.iter().map(|model| model.path.clone()).collect();
        if let Some(physics) = &mut self.physics {
            physics.add_heavy_geometry(geometry);
        }
        self.prefab_animations.insert(path.clone(), animation);
        self.heavy.mark_loaded(&path, models);
    }

    /// Scaled time of the local Play simulation (unchanged while paused).
    pub(crate) fn terrain_priority(&self, path: &str) -> &[engine_terrain::ChunkCoord] {
        self.terrain_streams.priority(path)
    }

    pub fn scene_time(&self) -> f64 {
        self.elapsed
    }

    fn script_time(&self) -> ScriptTime {
        ScriptTime {
            elapsed: self.elapsed,
            frame: self.frame,
        }
    }

    pub fn drain_events(&mut self) -> Vec<ScriptEvent> {
        let mut events = std::mem::take(&mut self.pending_events);
        events.extend(self.host.drain_events());
        events
    }

    /// Забирает команды эмиттеров частиц, накопленные со времени прошлого забора.
    pub fn take_particle_commands(&mut self) -> ParticleCommandQueue {
        std::mem::take(&mut self.particle_commands)
    }

    /// Возвращает забранные, но не применённые кадром команды: они идут перед накопленными.
    pub fn restore_particle_commands(&mut self, commands: ParticleCommandQueue) {
        let newer = std::mem::replace(&mut self.particle_commands, commands);
        self.particle_commands.append(&newer);
    }

    /// Забирает scaled time, накопленное для одного GPU шага частиц.
    pub fn take_particle_dt(&mut self) -> f32 {
        std::mem::take(&mut self.particle_dt)
    }

    /// Возвращает время незарендеренного кадра перед более новым накопленным временем.
    pub fn restore_particle_dt(&mut self, dt: f32) {
        let total = self.particle_dt + dt.max(0.0);
        self.particle_dt = if total.is_finite() { total } else { f32::MAX };
    }

    /// Предупреждения звука, которые ещё не показаны: клип не загрузился, устройство недоступно.
    pub fn drain_audio_warnings(&mut self) -> Vec<String> {
        self.audio
            .as_mut()
            .map_or_else(Vec::new, |audio| audio.bridge.take_warnings())
    }

    /// Предупреждения анимации: клип или модель не загрузились, движение не найдено.
    pub fn drain_animation_warnings(&mut self) -> Vec<String> {
        self.animation.take_warnings()
    }

    /// Предупреждения физики, которые ещё не показаны в журнале.
    pub fn drain_physics_warnings(&mut self) -> Vec<String> {
        self.physics
            .as_mut()
            .map_or_else(Vec::new, |physics| std::mem::take(&mut physics.warnings))
    }

    /// Завершает скрипты вызовом `on_destroy` и возвращает последние события.
    pub fn stop(mut self) -> Vec<ScriptEvent> {
        let time = self.script_time();
        self.watchdog
            .set_deadline(Some(Instant::now() + self.time_limit));
        self.host.destroy(&mut self.world, time);
        self.watchdog.set_deadline(None);
        let mut events = std::mem::take(&mut self.pending_events);
        events.extend(self.host.drain_events());
        if let Some(mut physics) = self.physics.take()
            && let Err(error) = physics.shutdown()
        {
            events.push(physics_error_event(error));
        }
        if let Some(mut audio) = self.audio.take() {
            audio.shutdown();
        }
        if let Some(mut network) = self.network.take() {
            network.shutdown();
        }
        events
    }
}

impl Drop for PlaySession {
    fn drop(&mut self) {
        if let Some(mut physics) = self.physics.take() {
            let _ = physics.shutdown();
        }
        if let Some(mut network) = self.network.take() {
            network.shutdown();
        }
        if let Some(mut audio) = self.audio.take() {
            audio.shutdown();
        }
    }
}

/// Звук Play: поток `rve-audio` и мост, который отдаёт ему запросы скриптов и позиции.
struct PlayAudio {
    bridge: AudioBridge,
    handle: AudioHandle,
    thread: Option<JoinHandle<()>>,
}

impl PlayAudio {
    fn start(config: AudioConfig, resources: Option<ResourceHandle>) -> Result<Self, String> {
        let (engine, handle) = AudioEngine::new(config);
        let thread = std::thread::Builder::new()
            .name("rve-audio".to_owned())
            .spawn(move || engine.run())
            .map_err(|error| format!("не удалось запустить поток звука: {error}"))?;
        let bridge = match resources {
            Some(resources) => AudioBridge::new(handle.clone()).with_resources(resources),
            None => AudioBridge::new(handle.clone()),
        };
        Ok(Self {
            bridge,
            handle,
            thread: Some(thread),
        })
    }

    /// Останавливает поток (он закрывает устройство вывода) и ждёт его завершения.
    /// Повторный вызов безвреден.
    fn shutdown(&mut self) {
        self.handle.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct PlayPhysics {
    snapshot: Arc<engine_physics::QuerySnapshot>,
    client: PhysicsClient,
    sync: PhysicsSceneSync,
    /// Геометрия мешевых коллайдеров: по ней вставляются тела spawn-объектов.
    geometry: Vec<ModelGeometry>,
    /// Сколько загруженных тяжёлых префабов ссылаются на модель, добавленную ими в `geometry`.
    /// Модели сцены сюда не попадают и никогда не удаляются.
    heavy_users: BTreeMap<String, usize>,
    /// Формы мешей spawn-объектов; переиспользуются между spawn одной модели.
    shapes: ShapeCache,
    /// Вставки и удаления тел, которые уйдут в ближайший `step_with_changes`.
    changes: Vec<BodyChange>,
    /// Скорости корней spawn-объектов; применяются сразу после вставки тела в том же шаге.
    velocities: Vec<PhysicsCommand>,
    /// Предупреждения физики, которые ещё не показаны в журнале редактора.
    warnings: Vec<String>,
    _control_tx: flume::Sender<()>,
    control_rx: flume::Receiver<()>,
    worker: Option<JoinHandle<Result<(), PhysicsServerError>>>,
}

impl PlayPhysics {
    fn start(
        driver: engine_physics::StepDriver,
        sync: PhysicsSceneSync,
        geometry: Vec<ModelGeometry>,
        shapes: ShapeCache,
    ) -> Result<(Self, Arc<engine_physics::QuerySnapshot>), String> {
        let initialization =
            PhysicsInitialization::from_prebuilt(&driver, sync.bindings().to_vec()).map_err(
                |error| format!("не удалось создать начальный snapshot физики Play: {error}"),
            )?;
        let snapshot = Arc::clone(&initialization.result.snapshot);
        let (request_tx, request_rx) = flume::unbounded();
        let (reply_tx, reply_rx) = flume::unbounded();
        let worker = std::thread::Builder::new()
            .name("rve-editor-physics".to_owned())
            .spawn(move || PhysicsServer::run_preinitialized(request_rx, reply_tx, driver))
            .map_err(|error| format!("не удалось запустить физику Play: {error}"))?;
        let (control_tx, control_rx) = flume::unbounded();
        Ok((
            Self {
                snapshot: snapshot.clone(),
                client: PhysicsClient::new_preinitialized(request_tx, reply_rx),
                sync,
                geometry,
                heavy_users: BTreeMap::new(),
                shapes,
                changes: Vec::new(),
                velocities: Vec::new(),
                warnings: Vec::new(),
                _control_tx: control_tx,
                control_rx,
                worker: Some(worker),
            },
            snapshot,
        ))
    }

    fn add_heavy_geometry(&mut self, models: Vec<ModelGeometry>) {
        for model in models {
            if let Some(users) = self.heavy_users.get_mut(&model.path) {
                *users += 1;
                continue;
            }
            if self.geometry.iter().any(|known| known.path == model.path) {
                continue;
            }
            self.heavy_users.insert(model.path.clone(), 1);
            self.geometry.push(model);
        }
    }

    /// Снимает ссылки выгруженного префаба. Модель уходит вместе с формами кэша, когда её больше
    /// никто не использует. Модели сцены и быстрых префабов не трогаются.
    fn remove_heavy_geometry(&mut self, paths: &[String]) {
        for path in paths {
            let Some(users) = self.heavy_users.get_mut(path) else {
                continue;
            };
            *users -= 1;
            if *users == 0 {
                self.heavy_users.remove(path);
                self.geometry.retain(|model| &model.path != path);
                self.shapes.remove_model(path);
            }
        }
    }

    /// Возвращает тела объектам, которые выходили за границы мира и возвращены в него извне.
    fn insert_returned(&mut self, world: &mut World) {
        let inserted = self
            .sync
            .insert_returned_objects(world, &self.geometry, &mut self.shapes);
        self.changes.extend(inserted);
    }

    fn receive(&mut self, world: &mut World, host: &mut ScriptHost) -> Result<(), String> {
        match self
            .client
            .receive(&self.control_rx)
            .map_err(|error| format!("ошибка шага физики Play: {error}"))?
        {
            None => Ok(()),
            Some(PhysicsReceive::Step(result)) => {
                if result.skipped_commands > 0 {
                    self.warnings.push(format!(
                        "физика отклонила команд коллайдера, тела или соединений: {}",
                        result.skipped_commands
                    ));
                }
                self.sync
                    .apply_physics_poses(world, &result.poses)
                    .map_err(|error| error.to_string())?;
                self.sync
                    .apply_lost_bodies(world, &result.lost)
                    .map_err(|error| error.to_string())?;
                self.snapshot = result.snapshot.clone();
                host.set_physics_snapshot_with_sync(result.snapshot, &self.sync);
                self.sync.apply_joint_breaks(world, &result.events);
                host.queue_physics_events(result.events);
                Ok(())
            }
            Some(PhysicsReceive::Interrupted(())) => {
                Err("физика Play получила неожиданное сообщение управления".to_owned())
            }
        }
    }

    fn shutdown(&mut self) -> Result<(), String> {
        let mut error = self
            .client
            .shutdown()
            .err()
            .map(|error| format!("не удалось остановить физику Play: {error}"));
        if let Some(worker) = self.worker.take() {
            match worker.join() {
                Ok(Ok(())) => {}
                Ok(Err(server_error)) => {
                    error.get_or_insert_with(|| {
                        format!("поток физики Play завершился: {server_error}")
                    });
                }
                Err(_) => {
                    error.get_or_insert_with(|| "поток физики Play завершился паникой".to_owned());
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
}

impl Drop for PlayPhysics {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.shutdown();
        }
    }
}

fn physics_error_event(message: String) -> ScriptEvent {
    ScriptEvent {
        level: engine_script::ScriptEventLevel::Error,
        source: "physics".to_owned(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::{InputAction, PhysicsSettings, PrefabCatalogEntry, PrefabCatalogFile};
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::world::ParticleCommand;
    use engine_script::PrefabStatus;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    const SCENE: &str = r#"
[[assets]]
path = "/rotate.lua"

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "spinner"
[[objects.lite_scripts]]
path = "/rotate.lua"
params = { speed = 90.0 }
"#;

    const ROTATE: &str = r#"
local Rotate = {}
function Rotate:on_start()
  rve.log_info("started")
end
function Rotate:on_update(dt)
  local rotation = self.transform.rotation
  self.transform.rotation = { x = rotation.x, y = rotation.y + self.params.speed * dt, z = rotation.z }
end
function Rotate:on_destroy()
  rve.log_info("destroyed")
end
return Rotate
"#;

    #[test]
    fn hiding_stops_the_object_sound_and_showing_restarts_its_play_on_start_source() {
        const SPEAKER: &str = "[[assets]]\npath = \"/audio/hum.wav\"\n\
            [[objects]]\nid = \"camera\"\n[objects.camera]\n\
            [[objects]]\nid = \"ball\"\n[objects.audio_source]\n\
            clip = \"/audio/hum.wav\"\nplay_on_start = true\n";
        let mut session = PlaySession::start(&document(SPEAKER), None, |_| {
            Err("scripts are not used".to_owned())
        })
        .unwrap();
        let ball = session.world.handle("ball").unwrap();

        session.world.set_active(ball, false).unwrap();
        let hidden = session.apply_activity_changes();
        assert!(
            matches!(hidden.as_slice(), [AudioRequest::StopSource { object, .. }] if *object == ball),
            "{hidden:?}"
        );

        session.world.set_active(ball, true).unwrap();
        let shown = session.apply_activity_changes();
        assert!(
            matches!(shown.as_slice(), [AudioRequest::PlaySource { object, .. }] if *object == ball),
            "{shown:?}"
        );
    }

    fn document(source: &str) -> SceneDocument {
        SceneDocument::parse("scene", source).unwrap()
    }

    #[test]
    fn sound_event_catalog_includes_assets_from_fast_prefabs() {
        const SCENE: &str = "[[assets]]\npath = \"/prefabs/speaker.rveprefab\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n";
        const PREFAB: &str = "[[assets]]\npath = \"/audio/step.rvesound\"\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/step.rvesound\"\n";
        const EVENT: &str = "root = { clip = { path = \"/audio/step.wav\" } }";

        static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-play-sound-event-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("audio")).unwrap();
        std::fs::write(root.join("audio/step.rvesound"), EVENT).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            worker_count: 1,
            ..ResourceConfig::default()
        })
        .unwrap();
        let document = document(SCENE);
        let world = World::from_document(&document).unwrap();
        let (prefabs, warnings) = PlayPrefabs::load(
            &document,
            &mut |path| match path {
                "/prefabs/speaker.rveprefab" => Ok(PREFAB.to_owned()),
                _ => Err(format!("нет ресурса {path}")),
            },
            &[],
            &PrefabCatalogFile::default(),
        );
        assert!(warnings.is_empty(), "{warnings:?}");

        let catalog = prefabs
            .with_resources(resources.handle())
            .load_sound_events(&world)
            .unwrap();
        assert!(catalog.get("audio/step.rvesound").is_some());

        resources.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn play_loads_a_sound_event_referenced_only_by_an_audio_zone_rule() {
        const SCENE: &str = r#"
[[assets]]
path = "/audio/birds.rvesound"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "zone"
[objects.audio_zone]
rules = [{ event = "/audio/birds.rvesound", per_minute = 8.0, burst = 2, height = 1.0 }]
"#;
        const EVENT: &str = "root = { clip = { path = \"/audio/bird.wav\" } }";

        static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-play-audio-zone-event-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("audio")).unwrap();
        std::fs::write(root.join("audio/birds.rvesound"), EVENT).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            source_mode: SourceMode::Loose,
            worker_count: 1,
            ..ResourceConfig::default()
        })
        .unwrap();
        let document = document(SCENE);
        let world = World::from_document(&document).unwrap();

        let catalog = PlayPrefabs::default()
            .with_resources(resources.handle())
            .load_sound_events(&world)
            .unwrap();
        assert!(catalog.get("audio/birds.rvesound").is_some());

        resources.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    fn start(script: &str) -> Result<PlaySession, String> {
        PlaySession::start(&document(SCENE), None, |_| Ok(script.to_owned()))
    }

    #[test]
    fn disabled_terrain_does_not_build_heightfields() {
        let document = document(
            "[[assets]]\npath='/missing.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/missing.rveterrain'\ncollides=false\n",
        );
        let world = World::from_document(&document).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs
            .prepare_terrain_physics(&world, &crate::terrain_edit::EditorTerrains::default())
            .unwrap();
    }

    #[test]
    fn play_terrain_uses_unsaved_raise_stroke() {
        use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};

        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let mut terrain = Terrain::new(desc).unwrap();
        for z in 0..=1 {
            for x in 0..=1 {
                terrain.set_height_q(x, z, 320).unwrap();
            }
        }
        let original_height = terrain.height_at(0.25, 0.25).unwrap();
        let mut editor = crate::scene_edit::EditorScene::new_untitled().unwrap();
        let id = editor
            .create_terrain_from_asset(
                VirtualPath::parse("memory.rveterrain").unwrap(),
                terrain,
                [0.0; 3],
                "Ground",
            )
            .unwrap();
        let slot = editor.terrain_for_object(&id).unwrap().slot();
        editor.begin_terrain_stroke(slot).unwrap();
        editor
            .update_terrain_stroke(
                crate::terrain_brush::tests::brush(crate::terrain_brush::Tool::Raise),
                [0.25, 0.25],
            )
            .unwrap();
        editor.commit_terrain_stroke();
        assert!(editor.terrain_for_object(&id).unwrap().is_dirty());
        let expected = editor
            .terrain_for_object(&id)
            .unwrap()
            .terrain()
            .height_at(0.25, 0.25)
            .unwrap();
        assert!(expected > original_height);
        let mut no_collision = editor.view().clone();
        for object in &mut no_collision.objects {
            if let Some(component) = &mut object.terrain {
                component.collides = false;
            }
        }
        let mut play = PlayPrefabs::default();
        play.prepare_terrain_physics(
            &World::from_document(&no_collision).unwrap(),
            editor.terrains(),
        )
        .unwrap();
        let surface = play.script_terrains["memory.rveterrain"]
            .sample([0.; 3], 0.25, 0.25, false)
            .unwrap();
        assert_eq!(surface.height, expected);
        assert!(!surface.approximate);
        let document = editor.view().clone();
        let world = World::from_document(&document).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs
            .prepare_terrain_physics(&world, editor.terrains())
            .unwrap();
        let desc = PhysicsSceneDesc::from_world(&world, &[], glam::Vec3::ZERO, 60, 8).unwrap();
        let (driver, sync) = desc
            .build_with_terrains(&world, &mut prefabs.terrain_shapes.clone())
            .unwrap();
        let initialization =
            PhysicsInitialization::from_prebuilt(&driver, sync.bindings().to_vec()).unwrap();
        let ray =
            engine_physics::Ray::new(glam::Vec3::new(0.25, 100.0, 0.25), -glam::Vec3::Y, 200.0)
                .unwrap();
        let hit = initialization
            .result
            .snapshot
            .raycast(&ray, engine_physics::QueryFilter::default())
            .unwrap()
            .unwrap();
        assert!((hit.point.to_meters().y - expected).abs() < 1e-5);
    }

    #[test]
    fn a_returned_body_is_created_next_to_an_object_that_cannot_have_one() {
        let ball = |id: &str| {
            format!(
                "[[objects]]\nid='{id}'\n[objects.transform]\nposition=[1e30,0,0]\n[objects.collider]\n"
            )
        };
        let document = document(&format!(
            "[[objects]]\nid='camera'\n[objects.camera]\n{}{}",
            ball("broken"),
            ball("good")
        ));
        let world = World::from_document(&document).unwrap();
        let mut session = PlaySession::start_with_world_and_physics(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            AudioConfig {
                output: false,
                mono_output: false,
                ..AudioConfig::default()
            },
            AnimationBridge::default(),
        )
        .unwrap();
        let handles = ["broken", "good"].map(|id| session.world.handle(id).unwrap());
        for handle in handles {
            let mut transform = session.world.object(handle).unwrap().transform;
            transform.position = glam::Vec3::ZERO;
            if handle == handles[0] {
                transform.scale = glam::Vec3::ZERO;
            }
            session
                .world
                .set_local_transform(handle, transform)
                .unwrap();
        }
        let physics = session.physics.as_mut().unwrap();
        let _ = physics.sync.take_warnings();
        for _ in 0..3 {
            physics.insert_returned(&mut session.world);
        }
        assert!(matches!(
            physics.changes.as_slice(),
            [BodyChange::Insert { .. }]
        ));
        assert_eq!(physics.sync.bindings()[0].object, handles[1]);
        assert_eq!(physics.sync.take_warnings().len(), 1);
    }

    #[test]
    fn play_terrain_uses_unsaved_editor_height_and_reactivates_chunks() {
        use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};

        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let mut terrain = Terrain::new(desc).unwrap();
        for z in 0..=1 {
            for x in 0..=1 {
                terrain.set_height_q(x, z, 320).unwrap();
            }
        }
        let original_height = terrain.height_at(0.25, 0.25).unwrap();
        let mut editor = crate::scene_edit::EditorScene::new_untitled().unwrap();
        let id = editor
            .create_terrain_from_asset(
                VirtualPath::parse("memory.rveterrain").unwrap(),
                terrain,
                [0.0; 3],
                "Ground",
            )
            .unwrap();
        let mut changed = editor
            .terrain_for_object(&id)
            .unwrap()
            .terrain()
            .desc()
            .clone();
        changed.height_step *= 2.0;
        editor
            .set_terrain_manifest_by_path("memory.rveterrain", changed, None)
            .unwrap();
        assert!(editor.terrain_for_object(&id).unwrap().is_dirty());
        let expected = editor
            .terrain_for_object(&id)
            .unwrap()
            .terrain()
            .height_at(0.25, 0.25)
            .unwrap();
        assert!((expected - original_height * 2.0).abs() < 1e-6);
        let document = editor.view().clone();
        let world = World::from_document(&document).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs
            .prepare_terrain_physics(&world, editor.terrains())
            .unwrap();
        let desc = PhysicsSceneDesc::from_world(&world, &[], glam::Vec3::ZERO, 60, 8).unwrap();
        let (driver, sync) = desc
            .build_with_terrains(&world, &mut prefabs.terrain_shapes.clone())
            .unwrap();
        let initialization =
            PhysicsInitialization::from_prebuilt(&driver, sync.bindings().to_vec()).unwrap();
        let ray =
            engine_physics::Ray::new(glam::Vec3::new(0.25, 100.0, 0.25), -glam::Vec3::Y, 200.0)
                .unwrap();
        let hit = initialization
            .result
            .snapshot
            .raycast(&ray, engine_physics::QueryFilter::default())
            .unwrap()
            .unwrap();
        assert!((hit.point.to_meters().y - expected).abs() < 1e-5);

        let mut session = PlaySession::start_with_world_and_physics(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            AudioConfig {
                output: false,
                mono_output: false,
                ..AudioConfig::default()
            },
            AnimationBridge::default(),
        )
        .unwrap();
        let object = session.world.handle(&id).unwrap();
        assert_eq!(
            session.physics.as_ref().unwrap().sync.terrain_bindings()[&object].len(),
            1
        );
        session.world.set_active(object, false).unwrap();
        session.apply_activity_changes();
        assert!(
            !session
                .physics
                .as_ref()
                .unwrap()
                .sync
                .terrain_bindings()
                .contains_key(&object)
        );
        session.world.set_active(object, true).unwrap();
        session.apply_activity_changes();
        assert_eq!(
            session.physics.as_ref().unwrap().sync.terrain_bindings()[&object].len(),
            1
        );
        let candidate = |world, prefabs| PlayScene {
            path: "next.rvescene".to_owned(),
            world,
            prefabs,
            sources: BTreeMap::new(),
            sound_events: SoundEventCatalog::default(),
            model_geometry: Vec::new(),
            animation_models: Default::default(),
            animation_clips: Default::default(),
            navigation: None,
        };
        // A missing source must reject preparation before removing the current bodies.
        let before = session
            .physics
            .as_ref()
            .unwrap()
            .sync
            .terrain_bindings()
            .clone();
        assert!(
            session
                .replace_scene(candidate(
                    World::from_document(&document).unwrap(),
                    PlayPrefabs::default()
                ))
                .is_err()
        );
        assert_eq!(
            session.physics.as_ref().unwrap().sync.terrain_bindings(),
            &before
        );
        assert!(session.world.is_alive(object));
        let mut next_desc = editor
            .terrain_for_object(&id)
            .unwrap()
            .terrain()
            .desc()
            .clone();
        next_desc.height_step *= 2.0;
        editor
            .set_terrain_manifest_by_path("memory.rveterrain", next_desc, None)
            .unwrap();
        let next_world = World::from_document(&document).unwrap();
        let mut next_prefabs = PlayPrefabs::default();
        next_prefabs
            .prepare_terrain_physics(&next_world, editor.terrains())
            .unwrap();
        session
            .replace_scene(candidate(next_world, next_prefabs))
            .unwrap();
        let physics = session.physics.as_ref().unwrap();
        let body = physics
            .changes
            .iter()
            .rev()
            .find_map(|change| match change {
                BodyChange::Insert { desc, .. } => Some(desc),
                _ => None,
            })
            .unwrap();
        let hit = engine_physics::raycast(&ray, &body.collider.shape, body.pose.to_pose())
            .unwrap()
            .unwrap();
        assert!((f64::from(hit.point.y) - expected * 2.0).abs() < 1e-5);
        session.stop();
    }

    #[test]
    fn network_scene_hash_matches_runtime_and_follows_unsaved_heights() {
        use engine_terrain::{ChunkCoord, GridRect, Terrain, TerrainDesc, TerrainLayer};

        // Сцена, рельеф и значение те же, что в тестах `engine-runtime/src/scene.rs`.
        const HASH: &str = "80c2bb3cd538c75d932d36ea126be6180e662ce415e3dcdb0c023fb934e4f684";
        let document = document(
            "[[assets]]\npath='/island.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='ground'\nstatic=true\n[objects.transform]\nposition=[4,5,6]\n[objects.terrain]\nterrain='/island.rveterrain'\n",
        );
        let world = World::from_document(&document).unwrap();
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
        desc.height_step = 0.1;
        desc.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(-1, 0)];
        let mut terrain = Terrain::new(desc).unwrap();
        let heights = (0..=256)
            .flat_map(|z| (-256..=256).map(move |x| (x * 7 + z * 3) % 50 - 20))
            .collect::<Vec<i64>>();
        terrain
            .write_heights_q(GridRect::new(-256, 0, 257, 257), &heights)
            .unwrap();
        let hash = |terrain: &Terrain| {
            let mut terrains = crate::terrain_edit::EditorTerrains::default();
            terrains
                .add_loaded("island.rveterrain".to_owned(), terrain.clone())
                .unwrap();
            let mut prefabs = PlayPrefabs::default();
            prefabs.prepare_terrain_physics(&world, &terrains).unwrap();
            let hash = prefabs.network_scene_hash(&document, &world).unwrap();
            hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(hash(&terrain), HASH);
        let height = terrain.height_q_at(10, 10).unwrap();
        terrain.set_height_q(10, 10, height + 1).unwrap();
        assert_ne!(hash(&terrain), HASH);

        assert!(
            PlayPrefabs::default()
                .network_scene_hash(&document, &world)
                .is_err()
        );
    }

    #[test]
    fn play_terrain_switch_3000_to_3000_counts_the_final_body_set() {
        use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};

        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Grass", "/grass.png")]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let mut terrains = crate::terrain_edit::EditorTerrains::default();
        terrains
            .add_loaded("ground.rveterrain".to_owned(), Terrain::new(desc).unwrap())
            .unwrap();
        let mut text = "[[assets]]\npath = \"/ground.rveterrain\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n".to_owned();
        for index in 0..3000 {
            text.push_str(&format!("[[objects]]\nid = \"terrain{index}\"\nstatic = true\n[objects.terrain]\nterrain = \"/ground.rveterrain\"\n"));
        }
        let document = document(&text);
        let world = World::from_document(&document).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs.prepare_terrain_physics(&world, &terrains).unwrap();
        let mut session = PlaySession::start_with_world_and_physics(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            AudioConfig {
                output: false,
                mono_output: false,
                ..AudioConfig::default()
            },
            AnimationBridge::default(),
        )
        .unwrap();
        let world = World::from_document(&document).unwrap();
        let mut prefabs = PlayPrefabs::default();
        prefabs.prepare_terrain_physics(&world, &terrains).unwrap();
        session
            .replace_scene(PlayScene {
                path: "next.rvescene".to_owned(),
                world,
                prefabs,
                sources: BTreeMap::new(),
                sound_events: SoundEventCatalog::default(),
                model_geometry: Vec::new(),
                animation_models: Default::default(),
                animation_clips: Default::default(),
                navigation: None,
            })
            .unwrap();
        assert_eq!(
            session
                .physics
                .as_ref()
                .unwrap()
                .sync
                .terrain_bindings()
                .len(),
            3000
        );
        assert!(session.physics.as_ref().unwrap().sync.bindings().is_empty());
        session.step(0.0).unwrap();
        session.stop();
    }

    fn start_with_input_settings(
        script: &str,
        input_settings: InputSettings,
    ) -> Result<PlaySession, String> {
        let document = document(SCENE);
        let world = World::from_document(&document).map_err(|error| error.to_string())?;
        PlaySession::start_with_world(&document, world, None, &input_settings, |_| {
            Ok(script.to_owned())
        })
    }

    fn rotation_y(session: &mut PlaySession) -> f32 {
        let world = session.world_mut();
        let handle = world.handle("spinner").unwrap();
        world.local_transform(handle).unwrap().rotation_deg.y
    }

    #[test]
    fn lua_script_changes_the_play_world_but_not_the_document() {
        let document = document(SCENE);
        let mut session = PlaySession::start(&document, None, |_| Ok(ROTATE.to_owned())).unwrap();
        session.step(0.5).unwrap();
        assert!((rotation_y(&mut session) - 22.5).abs() < 1e-3);
        let original = document.objects.iter().find(|o| o.id == "spinner").unwrap();
        assert_eq!(original.transform.rotation, [0.0; 3]);
    }

    #[test]
    fn play_clock_clamps_scales_and_accumulates_like_runtime_clock() {
        const CLOCK: &str = r#"
local Clock = {}
function Clock:on_update(dt)
  if rve.time.frame == 1 then
    assert(math.abs(dt - 0.25) < 0.00001)
    assert(math.abs(rve.time.elapsed - 0.25) < 0.00001)
    assert(math.abs(rve.time.unscaled_elapsed - 0.25) < 0.00001)
    rve.time.scale = 0.5
  elseif rve.time.frame == 2 then
    assert(math.abs(dt - 0.125) < 0.00001)
    assert(math.abs(rve.time.elapsed - 0.375) < 0.00001)
    assert(math.abs(rve.time.unscaled_elapsed - 0.5) < 0.00001)
  end
end
return Clock
"#;
        let mut session = start(CLOCK).unwrap();
        session.step(2.0).unwrap();
        assert_eq!(session.host.time_scale(), 0.5);
        session.step(2.0).unwrap();
        assert!(
            session
                .host
                .drain_events()
                .iter()
                .all(|event| { event.level != engine_script::ScriptEventLevel::Error })
        );
        assert!((session.particle_dt - 0.375).abs() < 0.00001);
    }

    #[test]
    fn play_on_start_runs_at_zero_time_before_the_first_scaled_physics_and_update() {
        const SCENE: &str = r#"
[[assets]]
path = "/clock.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ball"
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
gravity_scale = 0.0
[[objects.lite_scripts]]
path = "/clock.lua"
"#;

        for (scale, expected_dt, expected_elapsed, expected_fixed_count) in
            [(0.0, 0.0, 0.0, 0), (0.5, 0.1, 0.1, 1)]
        {
            let script = format!(
                r#"
local Script = {{}}
local starts = 0
function Script:on_start()
  starts = starts + 1
  assert(starts == 1)
  assert(rve.time.frame == 0)
  assert(rve.time.dt == 0 and rve.time.unscaled_dt == 0)
  assert(rve.time.elapsed == 0 and rve.time.unscaled_elapsed == 0)
  rve.time.scale = {scale}
  assert(rve.find("ball"):set_velocity({{x=1, y=0, z=0}}))
end
function Script:on_fixed_update(dt)
  assert(math.abs(dt - rve.time.fixed_dt) < 0.00001)
  assert(math.abs(rve.time.scale - {scale}) < 0.00001)
  rve.log_info("fixed")
end
function Script:on_update(dt)
  if rve.time.frame == 1 then
    assert(math.abs(dt - {expected_dt}) < 0.00001)
    assert(math.abs(rve.time.elapsed - {expected_elapsed}) < 0.00001)
    assert(math.abs(rve.time.unscaled_elapsed - 0.2) < 0.00001)
  else
    assert(rve.time.frame == 2 and dt == 0)
    assert(math.abs(rve.time.elapsed - {expected_elapsed}) < 0.00001)
    assert(math.abs(rve.time.unscaled_elapsed - 0.2) < 0.00001)
  end
end
return Script
"#
            );
            let document = document(SCENE);
            let world = World::from_document(&document).unwrap();
            let physics_settings = PhysicsSettings {
                fixed_hz: 10,
                max_substeps: 8,
                ..PhysicsSettings::default()
            };
            let mut session = PlaySession::start_with_world_and_physics(
                &document,
                world,
                None,
                &InputSettings::default(),
                |_| Ok(script.clone()),
                PlayPrefabs::default(),
                Vec::new(),
                &physics_settings,
                AudioConfig::default(),
                AnimationBridge::default(),
            )
            .unwrap();

            session.step(0.2).unwrap();
            session.step(0.0).unwrap();

            let events = session.drain_events();
            assert!(
                events
                    .iter()
                    .all(|event| event.level != engine_script::ScriptEventLevel::Error),
                "scale {scale}: {events:?}"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.message == "fixed")
                    .count(),
                expected_fixed_count,
                "scale {scale}"
            );
            let ball = session.world.handle("ball").unwrap();
            let position = session.world.local_transform(ball).unwrap().position.x;
            assert!(
                (position - expected_elapsed as f32).abs() < 0.0001,
                "scale {scale}: ball moved {position}"
            );
        }
    }

    #[test]
    fn gamepad_rumble_is_delivered_once_and_dropped_when_pads_are_not_accepted() {
        const RUMBLE: &str = r#"
local Rumble = {}
function Rumble:on_update(dt)
  rve.input.gamepad_rumble(1.0, 0.5, 1.0, 1)
end
return Rumble
"#;
        let mut gamepads = GamepadBackend::without_devices(GamepadTuning::default());
        let mut session = start(RUMBLE).unwrap();

        session.step(0.1).unwrap();
        assert_eq!(session.gamepad_requests.len(), 1);
        session.poll_gamepads(&mut gamepads, false);
        assert!(session.gamepad_requests.is_empty());

        session.step(0.1).unwrap();
        assert_eq!(session.gamepad_requests.len(), 1);
        session.poll_gamepads(&mut gamepads, true);
        assert!(session.gamepad_requests.is_empty());
    }

    #[test]
    fn play_starts_with_the_active_camera_cursor_flags() {
        let scene = SCENE.replace(
            "[objects.camera]\n",
            "[objects.camera]\n[objects.camera.cursor]\nhide_on_start = true\nlock_on_start = true\n",
        );
        let session =
            PlaySession::start(&document(&scene), None, |_| Ok(ROTATE.to_owned())).unwrap();
        assert_eq!(
            session.cursor(),
            ScriptCursor {
                visible: false,
                locked: true,
            }
        );
    }

    #[test]
    fn pause_stops_updates_and_resume_continues() {
        let mut session = start(ROTATE).unwrap();
        session.step(0.5).unwrap();
        session.set_paused(true);
        assert!(session.is_paused());
        session.step(0.5).unwrap();
        session.tick().unwrap();
        assert!((rotation_y(&mut session) - 22.5).abs() < 1e-3);
        session.set_paused(false);
        session.step(0.5).unwrap();
        assert!((rotation_y(&mut session) - 45.0).abs() < 1e-3);
    }

    #[test]
    fn trail_grows_in_play_freezes_on_pause_and_is_gone_in_a_new_session() {
        let document = document(
            "[[assets]]\npath = \"/groove.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"groove\"\n[objects.trail_renderer]\nlifetime = 1.0\nfade_time = 0.5\n[[objects.lite_scripts]]\npath = \"/groove.lua\"\n",
        );
        let source = "local S = {}\nfunction S:on_update()\n  self.x = (self.x or 0) + 1\n  if self.x <= 3 then\n    self.object:trail_add_point({x = self.x, y = 0, z = 0}, {x = 0, y = 1, z = 0})\n  end\nend\nreturn S\n";
        let start = || PlaySession::start(&document, None, |_| Ok(source.to_owned())).unwrap();
        let points = |session: &PlaySession| {
            let groove = session.world.handle("groove").unwrap();
            session.world.object(groove).unwrap().trail.points().len()
        };
        let mut session = start();
        for _ in 0..3 {
            session.step(0.25).unwrap();
        }
        assert_eq!(points(&session), 3);
        let time = session.world.trail_time();
        session.set_paused(true);
        for _ in 0..20 {
            session.step(0.25).unwrap();
        }
        assert_eq!(session.world.trail_time(), time);
        assert_eq!(points(&session), 3);
        session.set_paused(false);
        for _ in 0..6 {
            session.step(0.25).unwrap();
        }
        assert_eq!(points(&session), 0, "след исчезает после паузы");
        session.stop();
        assert_eq!(points(&start()), 0);
    }

    #[test]
    fn play_receives_initial_physics_snapshot_before_on_start() {
        let source = r#"
[[assets]]
path = "probe.lua"
[[objects]]
id = "camera"
[objects.transform]
position = [0.0, 0.0, -2.0]
[objects.camera]
[[objects.lite_scripts]]
path = "probe.lua"
[[objects]]
id = "wall"
[objects.collider]
shape = "sphere"
radius = 0.5
"#;
        let script = r#"
local Script = {}
function Script:on_start()
  local hit = rve.physics.raycast({x=0,y=0,z=-2}, {x=0,y=0,z=1}, 5)
  assert(hit and hit.object.id == "wall")
  self.transform.position = {x=3,y=0,z=-2}
end
return Script
"#;
        let mut session =
            PlaySession::start(&document(source), None, |_| Ok(script.to_owned())).unwrap();
        session.step(0.0).unwrap();
        let camera = session.world.handle("camera").unwrap();
        assert_eq!(
            session.world.local_transform(camera).unwrap().position.x,
            3.0
        );
        session.stop();
    }

    #[test]
    fn pause_does_not_submit_or_wait_for_an_extra_physics_step() {
        let source = r#"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ball"
[objects.transform]
position = [0.0, 2.0, 0.0]
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
"#;
        let mut session =
            PlaySession::start(&document(source), None, |_| Ok(String::new())).unwrap();
        session.step(1.0 / 60.0).unwrap();
        session.set_paused(true);
        session.step(0.5).unwrap();
        session.tick().unwrap();
        session.set_paused(false);
        session.step(1.0 / 60.0).unwrap();

        let ball = session.world.handle("ball").unwrap();
        assert!(session.world.local_transform(ball).unwrap().position.y < 2.0);
        session.stop();
    }

    #[test]
    fn play_creates_joints_and_removes_the_component_after_a_break() {
        let source = r#"
[[assets]]
path = "/joint.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "held"
[objects.collider]
[objects.rigid_body]
kind = "dynamic"
[objects.joint]
[[objects]]
id = "torn"
[objects.transform]
position = [5.0, 0.0, 0.0]
[objects.collider]
[objects.rigid_body]
kind = "dynamic"
[objects.joint]
break_force = 0.01
[[objects.lite_scripts]]
path = "/joint.lua"
"#;
        let script = r#"
local Script = {}
function Script:on_joint_break(other)
  rve.log("break " .. tostring(other) .. " " .. tostring(self.object:get_joint()))
end
return Script
"#;
        let mut session =
            PlaySession::start(&document(source), None, |_| Ok(script.to_owned())).unwrap();
        let mut breaks = Vec::new();
        for _ in 0..30 {
            session.step(1.0 / 60.0).unwrap();
            breaks.extend(
                session
                    .drain_events()
                    .into_iter()
                    .map(|event| event.message),
            );
        }
        assert_eq!(breaks, ["break nil nil"]);
        let position = |id: &str| {
            let object = session.world.handle(id).unwrap();
            session.world.local_transform(object).unwrap().position.y
        };
        assert!(position("held").abs() < 0.05, "{}", position("held"));
        assert!(position("torn") < -0.5, "{}", position("torn"));
        let joint = |id: &str| session.world.joint(session.world.handle(id).unwrap());
        assert!(joint("held").is_some());
        assert!(joint("torn").is_none());
        session.stop();
    }

    #[test]
    fn dropping_play_shuts_down_physics_with_an_outstanding_step() {
        let source = r#"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ball"
[objects.transform]
position = [0.0, 2.0, 0.0]
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
"#;
        let mut session =
            PlaySession::start(&document(source), None, |_| Ok(String::new())).unwrap();
        session.step(1.0 / 60.0).unwrap();

        drop(session);
    }

    const ANIMATED_SCENE: &str = r#"
[[assets]]
path = "/models/hero.fbx"
[[assets]]
path = "/hero.lua"

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "hero"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
looping = false
[[objects.lite_scripts]]
path = "/hero.lua"
"#;

    const ANIMATED_HERO: &str = r#"
local Hero = {}
function Hero:on_start()
  rve.find("hero"):play_animation("Walk", { loop = false })
end
function Hero:on_late_update() rve.log_info("late") end
function Hero:on_message(sender, name, value)
  rve.log_info(name .. ":" .. value)
end
function Hero:on_animation_marker(marker, motion, clip)
  rve.log_info("animation_marker:" .. marker .. ":" .. motion .. ":" .. clip)
end
return Hero
"#;

    #[test]
    fn one_shot_animation_finish_reaches_the_script_as_a_message() {
        let document = document(ANIMATED_SCENE);
        let world = World::from_document(&document).unwrap();
        let animation = AnimationBridge::build(
            &world,
            |_| {
                Ok(std::sync::Arc::new(
                    crate::viewport::animation::test_support::walk_model(),
                ))
            },
            |_| Ok(std::sync::Arc::new(Vec::new())),
        );
        let mut session = PlaySession::start_with_world_limit(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(ANIMATED_HERO.to_owned()),
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            animation,
        )
        .unwrap();

        // Первый шаг запускает on_start и клип; конец клипа приходит в шаге, где время прошло.
        session.step(0.1).unwrap();
        let hero = session.world.handle("hero").unwrap();
        assert!(session.animation.has_animator(hero));
        for _ in 0..12 {
            session.step(0.1).unwrap();
        }
        session.step(0.0).unwrap();
        let messages: Vec<String> = session
            .drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect();
        assert!(
            messages
                .iter()
                .any(|message| message == "animation_finished:Walk"),
            "{messages:?}"
        );
        assert!(session.drain_animation_warnings().is_empty());
    }

    #[test]
    fn animation_marker_reaches_play_script_before_animation_finished() {
        let source = r#"
local Hero = {}
function Hero:on_update()
  rve.log_info("update")
  if rve.time.frame == 3 then
    rve.start_coroutine(function() rve.log_info("resume") end)
    rve.send("hero", "ordinary", true)
    rve.timer.after(0.25, function() rve.log_info("timer") end)
  end
end
function Hero:on_late_update()
  if rve.time.frame == 1 then rve.find("hero"):play_animation("Walk", {loop=false}) end
  rve.log_info("late")
end
function Hero:on_animation_marker(marker, motion, clip)
  assert(motion == "Walk" and clip == "Walk")
  rve.log_info(marker)
  if rve.time.frame == 4 then
    rve.send("hero", "reply", true)
    local hero = rve.find("hero")
    hero:play_animation("Walk", {loop=false})
    hero:set_animation_speed(4)
  end
end
function Hero:on_message(sender, name, value)
  assert(sender == "hero")
  if name == "animation_finished" then assert(value == "Walk") end
  rve.log_info(name)
end
return Hero
"#;
        let document = document(ANIMATED_SCENE);
        let world = World::from_document(&document).unwrap();
        let mut model = crate::viewport::animation::test_support::walk_model();
        model.animations[0]
            .markers
            .push(engine_assets::ModelMarker {
                name: "last_step".to_owned(),
                time: 1.0,
            });
        let animation = AnimationBridge::build(
            &world,
            |_| Ok(std::sync::Arc::new(model.clone())),
            |_| Ok(std::sync::Arc::new(Vec::new())),
        );
        let mut session = PlaySession::start_with_world_limit(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(source.to_owned()),
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            animation,
        )
        .unwrap();

        for frame in 1..=6 {
            session.step(0.25).unwrap();
            let messages: Vec<_> = session
                .drain_events()
                .into_iter()
                .map(|event| event.message)
                .collect();
            let expected = match frame {
                4 => vec!["update", "resume", "ordinary", "timer", "late", "last_step"],
                5 => vec!["update", "animation_finished", "reply", "late", "last_step"],
                6 => vec!["update", "animation_finished", "late"],
                _ => vec!["update", "late"],
            };
            assert_eq!(messages, expected, "frame {frame}");
        }
        assert!(session.drain_animation_warnings().is_empty());
    }

    #[test]
    fn marker_burst_keeps_its_tick_and_removed_emitters_leave_no_commands() {
        let document = document(&format!(
            "{ANIMATED_SCENE}\n[[objects]]\nid = \"dust\"\n[objects.particle_emitter]\n[[objects]]\nid = \"gone\"\n[objects.particle_emitter]\n"
        ));
        let world = World::from_document(&document).unwrap();
        let mut model = crate::viewport::animation::test_support::walk_model();
        model.animations[0]
            .markers
            .push(engine_assets::ModelMarker {
                name: "step".to_owned(),
                time: 1.0,
            });
        let animation = AnimationBridge::build(
            &world,
            |_| Ok(std::sync::Arc::new(model.clone())),
            |_| Ok(std::sync::Arc::new(Vec::new())),
        );
        let source = r#"
local Hero = {}
function Hero:on_start() self.object:play_animation("Walk", {loop=false}) end
function Hero:on_update()
  if self.stepped then rve.find("dust"):set_world_position({x=50, y=0, z=0}) end
end
function Hero:on_animation_marker()
  self.stepped = true
  local dust = rve.find("dust")
  dust:set_world_position({x=7, y=0, z=0})
  dust:particles_emit(5)
  rve.find("gone"):particles_emit(2)
  rve.destroy("gone")
end
return Hero
"#;
        let mut session = PlaySession::start_with_world_limit(
            &document,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(source.to_owned()),
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            animation,
        )
        .unwrap();
        for _ in 0..8 {
            session.step(0.25).unwrap();
        }

        let dust = session.world.handle("dust").unwrap();
        assert!(session.world.handle("gone").is_none());
        assert_eq!(
            session.world.world_matrix(dust).unwrap().w_axis.x,
            50.0,
            "после выброса объект ушёл дальше"
        );
        let commands: Vec<_> = session
            .take_particle_commands()
            .iter()
            .map(|placed| (placed.command, placed.transform[3][0]))
            .collect();
        let burst = engine_scene::world::ParticleCommand::Burst {
            object: dust,
            count: 5,
        };
        assert_eq!(commands, [(burst, 7.0)]);
    }

    #[test]
    fn demo_worm_curl_finishes_into_wiggle_and_its_script_hears_it() {
        // Ассеты и скрипт берутся из examples/demo-game: тест следит за работоспособностью демо.
        let root = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game"
        ));
        let project = crate::project::OpenProject::open(root).unwrap();
        const SCENE: &str = "[[assets]]\npath = \"/models/worm.fbx\"\n[[assets]]\npath = \"/anims/worm_curl.fbx\"\n[[assets]]\npath = \"/scripts/worm.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"worm\"\n[objects.mesh_renderer]\nmodel = \"/models/worm.fbx\"\n[objects.animator]\nclips = [\"/anims/worm_curl.fbx\"]\nplay_on_start = false\n[[objects.lite_scripts]]\npath = \"/scripts/worm.lua\"\n";
        let document = SceneDocument::parse("worm.rvescene", SCENE).unwrap();
        let world = World::from_document(&document).unwrap();
        let animation = crate::viewport::animation::project_bridge(&world, &project.assets);
        let mut session = PlaySession::start_with_world_and_physics(
            &document,
            world,
            None,
            &project.settings.input,
            |path| project.read_text(path),
            PlayPrefabs::default(),
            Vec::new(),
            &project.settings.physics,
            AudioConfig::default(),
            animation,
        )
        .unwrap();

        // Разовый клип длится 1 с; за 1.5 с он заканчивается и переходит в цикл Wiggle.
        for _ in 0..30 {
            session.step(0.05).unwrap();
        }
        let messages: Vec<String> = session
            .drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect();
        assert!(
            messages.contains(&"Worm: curl, then Wiggle".to_owned()),
            "{messages:?}"
        );
        assert!(
            messages.contains(&"Worm: worm_curl finished".to_owned()),
            "{messages:?}"
        );
        assert!(session.drain_animation_warnings().is_empty());
    }

    /// Play настоящих файлов `examples/sword-effects`: тесты следят за шкалой и повтором примера.
    struct SwordEffects {
        session: PlaySession,
        dt: f32,
        objects: usize,
        restarts: usize,
        bursts: Vec<(String, u32)>,
    }

    impl SwordEffects {
        fn start(steps_per_second: u16) -> Self {
            let root = std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../examples/sword-effects"
            ));
            let project = crate::project::OpenProject::open(root).unwrap();
            let source = project.read_text("/scenes/main.rvescene").unwrap();
            let document = SceneDocument::parse("main.rvescene", &source).unwrap();
            let world = World::from_document(&document).unwrap();
            let (prefabs, warnings) = PlayPrefabs::load(
                &document,
                &mut |path| project.read_text(path),
                &[],
                &PrefabCatalogFile::default(),
            );
            assert!(warnings.is_empty(), "{warnings:?}");
            let animation = crate::viewport::animation::project_bridge(&world, &project.assets);
            let objects = world.objects().len();
            let session = PlaySession::start_with_world_and_physics(
                &document,
                world,
                None,
                &project.settings.input,
                |path| project.read_text(path),
                prefabs,
                Vec::new(),
                &project.settings.physics,
                AudioConfig::default(),
                animation,
            )
            .unwrap();
            Self {
                session,
                dt: 1.0 / f32::from(steps_per_second),
                objects,
                restarts: 0,
                bursts: Vec::new(),
            }
        }

        fn step(&mut self) {
            self.session.step(self.dt).unwrap();
            for placed in self.session.take_particle_commands().iter() {
                match placed.command {
                    ParticleCommand::Burst { object, count } => {
                        let id = self.session.world.object(object).unwrap().id.to_string();
                        self.bursts.push((id, count));
                    }
                    ParticleCommand::Restart { .. } => self.restarts += 1,
                }
            }
            let errors: Vec<_> = self.session.drain_events();
            assert!(errors.is_empty(), "{errors:?}");
        }

        fn run(&mut self, seconds: f32) {
            for _ in 0..(seconds / self.dt).round() as usize {
                self.step();
            }
        }

        fn press_replay(&mut self) {
            self.session
                .input_mut()
                .set_key(engine_script::Key::R, true);
            self.step();
            self.session
                .input_mut()
                .set_key(engine_script::Key::R, false);
        }

        fn cracks(&self) -> Vec<ObjectHandle> {
            let objects = self.session.world.objects().iter();
            objects
                .filter(|object| object.decal.is_some())
                .map(|object| object.handle)
                .collect()
        }

        fn trail(&self, id: &str) -> Vec<engine_scene::TrailPoint> {
            let handle = self.session.world.handle(id).unwrap();
            let trail = &self.session.world.object(handle).unwrap().trail;
            trail.points().iter().copied().collect()
        }

        fn grinding(&self) -> bool {
            let crumbs = self.session.world.handle("crumbs").unwrap();
            let object = self.session.world.object(crumbs).unwrap();
            object.particles_playing
        }

        fn tip(&self) -> glam::Vec3 {
            let tip = self.session.world.handle("sword_tip").unwrap();
            let matrix = self.session.world.world_matrix(tip).unwrap();
            matrix.w_axis.truncate()
        }

        fn assert_clean(&self) {
            assert!(self.cracks().is_empty());
            assert!(self.trail("groove").is_empty());
            assert!(self.trail("arc").is_empty());
            assert_eq!(self.session.world.objects().len(), self.objects);
        }

        /// Полный цикл от начала шкалы до 11.5 с. Возвращает место удара.
        fn run_cycle(&mut self) -> glam::Vec3 {
            self.bursts.clear();
            self.run(0.4);
            assert!(!self.grinding(), "стойка не крошит пол");
            self.run(1.6);
            assert!(self.grinding());
            self.run(0.7);
            assert!(!self.grinding(), "поднятое остриё не крошит пол");
            self.run(2.2);
            let sections: std::collections::BTreeSet<u32> = self
                .trail("groove")
                .iter()
                .map(|point| point.section)
                .collect();
            assert_eq!(sections.len(), 2);
            assert!(self.trail("arc").is_empty());
            assert!(self.bursts.is_empty());
            assert!(self.cracks().is_empty());

            let mut waited = 0;
            while self.cracks().is_empty() {
                self.step();
                waited += 1;
                assert!(waited as f32 * self.dt < 1.3, "удара нет");
            }
            let hit = self.tip();
            assert_eq!(self.cracks().len(), 1);
            let arc_end = self.trail("arc").last().unwrap().edges[1].to_meters();
            let arc_end = glam::DVec3::from_array(arc_end).as_vec3();
            assert!(arc_end.distance(hit) < 0.001, "{arc_end} {hit}");
            self.run(3.0);
            assert_eq!(self.cracks().len(), 1);
            assert_eq!(
                self.bursts,
                [
                    ("debris_line".to_owned(), 110),
                    ("debris_front".to_owned(), 70)
                ]
            );
            self.run(2.4);
            self.assert_clean();
            hit
        }
    }

    #[test]
    fn sword_effects_demo_repeats_without_leftovers_at_any_step() {
        let mut hits = Vec::new();
        for steps_per_second in [30, 60, 144] {
            let mut demo = SwordEffects::start(steps_per_second);
            for _ in 0..3 {
                hits.push(demo.run_cycle());
                // Остаток цикла; шаги кругового ожидания не дают уйти от начала шкалы.
                demo.press_replay();
            }
        }
        for hit in &hits {
            assert!(hit.distance(hits[0]) < 0.01, "{hits:?}");
        }
    }

    #[test]
    fn sword_effects_demo_loops_by_itself() {
        let mut demo = SwordEffects::start(60);
        demo.run(36.0 + 5.0);
        assert_eq!(demo.bursts.len(), 6);
        assert_eq!(demo.restarts, 4 * 3);
        assert!(demo.cracks().is_empty());
        assert!(!demo.trail("groove").is_empty());
    }

    #[test]
    fn sword_effects_demo_replays_from_any_moment() {
        // Волочение, середина взмаха, сразу после удара, исчезновение трещины.
        for moment in [2.0, 5.95, 6.05, 10.2] {
            let mut demo = SwordEffects::start(60);
            demo.run(moment);
            assert!(!demo.trail("groove").is_empty() || !demo.cracks().is_empty());
            demo.press_replay();
            demo.assert_clean();
            demo.run_cycle();
        }
    }

    #[test]
    fn stop_runs_on_destroy_and_reports_events() {
        let mut session = start(ROTATE).unwrap();
        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .any(|event| event.message == "started")
        );
        let events = session.stop();
        assert!(events.iter().any(|event| event.message == "destroyed"));
    }

    #[test]
    fn heavy_list_prefab_with_heavy_scripts_needs_the_library_before_play() {
        // Ассет `missing.lua` не существует: превью читает только документы префабов.
        const SCRIPTED: &str = "[[assets]]\npath = \"/missing.lua\"\n[[objects]]\nid = \"root\"\n[[objects.heavy_scripts]]\nname = \"Bobber\"\n";
        const PLAIN: &str = "[[objects]]\nid = \"root\"\n";
        let files = [
            ("prefabs/tower.rveprefab", SCRIPTED),
            ("prefabs/hut.rveprefab", PLAIN),
            ("prefabs/broken.rveprefab", "[[objects"),
        ];
        let document = document(SCENE);
        let mut read = files_reader(&files);
        let catalog = heavy_catalog(&["prefabs/tower.rveprefab"]);
        let (prefabs, warnings) = PlayPrefabs::load(&document, &mut read, &[], &catalog);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(prefabs.has_heavy_scripts());

        for path in ["prefabs/hut.rveprefab", "prefabs/broken.rveprefab"] {
            let catalog = heavy_catalog(&[path]);
            let (prefabs, _) = PlayPrefabs::load(&document, &mut read, &[], &catalog);
            assert!(!prefabs.has_heavy_scripts(), "{path}");
        }
    }

    #[test]
    fn heavy_script_without_a_library_refuses_to_start() {
        let source = format!("{SCENE}\n[[objects.heavy_scripts]]\nname = \"Bobber\"\n");
        let error = PlaySession::start(&document(&source), None, |_| Ok(ROTATE.to_owned()))
            .err()
            .unwrap();
        assert!(error.contains("Bobber"), "{error}");
    }

    #[test]
    fn unreadable_or_broken_lua_refuses_to_start() {
        let error = PlaySession::start(&document(SCENE), None, |_| Err("нет файла".to_owned()))
            .err()
            .unwrap();
        assert!(error.contains("нет файла"));
        assert!(start("this is not lua").is_err());
    }

    #[test]
    fn watchdog_interrupts_a_hanging_lua_update_and_disables_lua() {
        let hanging =
            "local H = {}\nfunction H:on_update(dt)\n  while true do end\nend\nreturn H\n";
        let mut session = PlaySession::start_with_limit(
            &document(SCENE),
            None,
            |_| Ok(hanging.to_owned()),
            Duration::from_millis(50),
        )
        .unwrap();
        session.step(0.1).unwrap();
        assert!(!session.drain_events().is_empty());
        // Прерывание постоянно: следующий кадр не должен снова зависнуть.
        session.step(0.1).unwrap();
    }

    #[test]
    fn watchdog_fires_again_while_the_section_stays_open() {
        let (fired_tx, fired_rx) = std::sync::mpsc::channel();
        let watchdog = Watchdog::start_with(
            move || {
                let _ = fired_tx.send(());
            },
            Duration::from_millis(5),
        )
        .unwrap();
        watchdog.set_deadline(Some(Instant::now()));
        // Второй зависший Rust-вызов участка получает собственное прерывание.
        for _ in 0..2 {
            fired_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        watchdog.set_deadline(None);
    }

    #[test]
    fn watchdog_interrupts_a_hanging_top_level_chunk() {
        let result = PlaySession::start_with_limit(
            &document(SCENE),
            None,
            |_| Ok("while true do end".to_owned()),
            Duration::from_millis(50),
        );
        assert!(result.is_err());
    }

    #[test]
    fn editor_gamepads_are_created_once_and_kept_for_later_sessions() {
        let tuning = gamepad_tuning(&GamepadSettings::default());
        let mut slot = None;
        let first = std::ptr::from_mut(editor_gamepads(&mut slot, tuning));
        let second = std::ptr::from_mut(editor_gamepads(&mut slot, tuning));
        assert!(std::ptr::eq(first, second));
    }

    #[test]
    fn gamepad_input_reaches_the_script_only_while_accepted() {
        use engine_input::{PadSnapshot, SLOT_COUNT};
        use rve_sdk::GamepadButton;

        let script = r#"
local S = {}
function S:on_update(dt)
  if rve.input.gamepad_pressed("South", 1) then rve.log_info("pad") end
end
return S
"#;
        let mut pads = [PadSnapshot::default(); SLOT_COUNT];
        pads[0] = PadSnapshot {
            connected: true,
            buttons: 1 << GamepadButton::South as u32,
            axes: [0.0; 6],
            ..PadSnapshot::default()
        };

        let mut session = start(script).unwrap();
        // Input is regained with nothing held; a button already held then would stay masked.
        session.apply_gamepads(&[PadSnapshot::default(); SLOT_COUNT], true);
        session.apply_gamepads(&pads, true);
        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .any(|event| event.message == "pad")
        );

        let mut session = start(script).unwrap();
        session.apply_gamepads(&pads, false);
        session.step(0.1).unwrap();
        assert!(
            !session
                .drain_events()
                .iter()
                .any(|event| event.message == "pad")
        );
    }

    #[test]
    fn input_snapshot_reaches_the_script() {
        let script = r#"
local S = {}
function S:on_update(dt)
  if rve.input.key_pressed("Space") then rve.log_info("space") end
end
return S
"#;
        let mut session = start(script).unwrap();
        session.input_mut().set_key(engine_script::Key::Space, true);
        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .any(|event| event.message == "space")
        );
    }

    #[test]
    fn project_input_actions_reach_editor_play() {
        let script = r#"
local S = {}
function S:on_update()
  if rve.input.action_pressed("Jump") then rve.log_info("jump action") end
end
return S
"#;
        let input_settings = InputSettings {
            gamepad: Default::default(),
            default_context: Some("game".to_owned()),
            contexts: std::collections::BTreeMap::from([(
                "game".to_owned(),
                std::collections::BTreeMap::from([(
                    "Jump".to_owned(),
                    InputAction::Button {
                        inputs: vec!["Space".to_owned()],
                    },
                )]),
            )]),
        };
        let mut session = start_with_input_settings(script, input_settings).unwrap();
        session.input_mut().set_key(engine_script::Key::Space, true);
        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .any(|event| event.message == "jump action")
        );
    }

    #[test]
    fn clear_input_releases_buttons_and_discards_pointer_deltas() {
        let script = r#"
local S = {}
function S:on_update()
  local dx, dy = rve.input.mouse_delta()
  local wx, wy = rve.input.wheel()
  if rve.input.key_released("Space") and not rve.input.key_down("Space")
      and dx == 0 and dy == 0 and wx == 0 and wy == 0 then
    rve.log_info("play input cleared")
  end
end
return S
"#;
        let mut session = start(Box::leak(script.to_owned().into_boxed_str())).unwrap();
        let input = session.input_mut();
        input.set_key(engine_script::Key::Space, true);
        input.add_mouse_delta(10.0, -5.0);
        input.add_wheel(0.0, 2.0);
        session.clear_input();
        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .any(|event| event.message == "play input cleared")
        );
    }

    #[test]
    fn console_commands_register_and_execute_in_play() {
        let script = r#"
local S = {}
function S:on_start()
  rve.console.register("echo", function(args)
    rve.console.write(args[1], "warning")
  end, "write one argument")
end
return S
"#;
        let mut session = start(script).unwrap();
        session.tick().unwrap();
        assert_eq!(
            session.command_catalog().get("echo").unwrap().description,
            "write one argument"
        );
        session
            .execute_command(&CommandLine {
                name: "echo".to_owned(),
                args: vec!["hello".to_owned()],
            })
            .unwrap();
        let event = session.drain_events().pop().unwrap();
        assert_eq!(event.level, engine_script::ScriptEventLevel::Warn);
        assert_eq!(event.message, "hello");
    }

    const AUDIO_SCENE: &str = r#"
[[assets]]
path = "/audio/hum.wav"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "speaker"
[objects.transform]
position = [3.0, 0.0, 0.0]
[objects.audio_source]
clip = "/audio/hum.wav"
looping = true
play_on_start = true
spatial = true
"#;

    #[test]
    fn a_clip_that_cannot_load_is_reported_for_the_editor_log() {
        let mut session =
            PlaySession::start(&document(AUDIO_SCENE), None, |_| Ok(String::new())).unwrap();
        // Без ресурсов проекта play_on_start-клип не читается; барьер ждёт, пока поток это запишет.
        session.audio.as_ref().unwrap().handle.barrier().unwrap();
        let warnings = session.drain_audio_warnings();
        assert!(
            warnings
                .iter()
                .any(|message| message.contains("audio/hum.wav")),
            "{warnings:?}"
        );
        assert!(
            session.drain_audio_warnings().is_empty(),
            "предупреждение показывается один раз"
        );
    }

    #[test]
    fn play_audio_follows_a_moved_source_without_build_frame() {
        // Позиция отслеживается только у живого голоса: без читаемого клипа он завершается сразу.
        // Поэтому клип зациклен и читается из временного каталога ресурсов.
        let parent = std::env::temp_dir().join(format!("rve-play-audio-{}", std::process::id()));
        let assets = parent.join("Assets");
        std::fs::create_dir_all(assets.join("audio")).unwrap();
        std::fs::write(
            assets.join("audio").join("tone.ogg"),
            include_bytes!("../../engine/engine-audio/tests/fixtures/tone_mono_22050.ogg"),
        )
        .unwrap();
        let mut resources =
            engine_resources::ResourceSystem::start(engine_resources::ResourceConfig {
                root: assets,
                source_mode: engine_resources::SourceMode::Loose,
                ..engine_resources::ResourceConfig::default()
            })
            .unwrap();
        let scene = document(&AUDIO_SCENE.replace("hum.wav", "tone.ogg"));
        let world = World::from_document(&scene).unwrap();
        let audio = AudioConfig {
            resources: Some(resources.handle()),
            output: false,
            mono_output: false,
            ..AudioConfig::default()
        };
        let mut session = PlaySession::start_with_world_limit(
            &scene,
            world,
            None,
            &InputSettings::default(),
            |_| Ok(String::new()),
            PlayPrefabs::default(),
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            audio,
            AnimationBridge::default(),
        )
        .unwrap();
        let speaker = session.world_mut().handle("speaker").unwrap();
        session.tick().unwrap();
        let bridge = &session.audio.as_ref().unwrap().bridge;
        assert_eq!(bridge.emitter_of(speaker), Some([3.0, 0.0, 0.0]));

        let world = session.world_mut();
        let mut transform = *world.local_transform(speaker).unwrap();
        transform.position.x = 5.0;
        world.set_local_transform(speaker, transform).unwrap();
        session.tick().unwrap();
        let bridge = &session.audio.as_ref().unwrap().bridge;
        assert_eq!(bridge.emitter_of(speaker), Some([5.0, 0.0, 0.0]));

        drop(session);
        resources.shutdown().unwrap();
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn play_pause_and_stop_drive_the_audio_thread_without_hanging() {
        let mut session =
            PlaySession::start(&document(AUDIO_SCENE), None, |_| Ok(String::new())).unwrap();
        session.set_paused(true);
        session.set_paused(false);
        // Stop ждёт завершения потока звука; если он не остановится, тест зависнет.
        assert!(session.stop().is_empty());
    }

    /// Файлы для тестов: ключи — пути без ведущего слеша, как в `[[assets]]`.
    fn files_reader<'a>(
        files: &'a [(&'a str, &'a str)],
    ) -> impl FnMut(&str) -> Result<String, String> + 'a {
        move |path: &str| {
            let key = path.trim_start_matches('/');
            files
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, text)| (*text).to_owned())
                .ok_or_else(|| format!("{path}: файл не найден"))
        }
    }

    /// Запускает Play со сценой `source`: префабы и скрипты читаются из `files`.
    fn start_with_prefabs(source: &str, files: &[(&str, &str)]) -> Result<PlaySession, String> {
        let document = document(source);
        let mut read = files_reader(files);
        let (prefabs, warnings) =
            PlayPrefabs::load(&document, &mut read, &[], &PrefabCatalogFile::default());
        assert!(warnings.is_empty(), "{warnings:?}");
        let world = World::from_document(&document).map_err(|error| error.to_string())?;
        PlaySession::start_with_world_limit(
            &document,
            world,
            None,
            &InputSettings::default(),
            read,
            prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            AnimationBridge::default(),
        )
    }

    const BALL_SCENE: &str = r#"
[[assets]]
path = "/prefabs/ball.rveprefab"
[[assets]]
path = "/spawner.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "gun"
[[objects.lite_scripts]]
path = "/spawner.lua"
"#;

    /// Быстрый префаб: динамический шар у потолка, со своим lite-скриптом.
    const BALL_PREFAB: &str = r#"
[[assets]]
path = "/ball.lua"
[[objects]]
id = "ball"
[objects.transform]
position = [0.0, 5.0, 0.0]
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
[[objects.lite_scripts]]
path = "/ball.lua"
"#;

    const BALL_LUA: &str = r#"
local Ball = {}
function Ball:on_start()
  rve.log_info("ball start")
end
function Ball:on_destroy()
  rve.log_info("ball destroy")
end
return Ball
"#;

    const SPAWN_ONCE: &str = r#"
local Spawner = {}
local spawned = false
function Spawner:on_update(dt)
  if not spawned then
    spawned = true
    rve.spawn("prefabs/ball.rveprefab")
  end
end
return Spawner
"#;

    const SPAWN_THEN_DESTROY: &str = r#"
local Spawner = {}
local calls = 0
function Spawner:on_update(dt)
  calls = calls + 1
  if calls == 1 then
    rve.spawn("prefabs/ball.rveprefab", { id = "shot" })
  elseif calls == 3 then
    rve.destroy("shot")
  end
end
return Spawner
"#;

    fn ball_files(spawner: &str) -> [(&str, &str); 3] {
        [
            ("prefabs/ball.rveprefab", BALL_PREFAB),
            ("ball.lua", BALL_LUA),
            ("spawner.lua", spawner),
        ]
    }

    fn has_message(session: &mut PlaySession, message: &str) -> bool {
        session
            .drain_events()
            .iter()
            .any(|event| event.message == message)
    }

    #[test]
    fn spawned_prefab_gets_an_at_id_and_starts_on_the_next_tick() {
        let files = ball_files(SPAWN_ONCE);
        let mut session = start_with_prefabs(BALL_SCENE, &files).unwrap();
        session.step(0.1).unwrap();
        let id = session
            .world_mut()
            .objects()
            .iter()
            .map(|object| object.id.clone())
            .find(|id| id.starts_with("ball@"))
            .expect("spawned object has a generated id");
        assert!(session.world_mut().handle(&id).is_some());
        assert!(!has_message(&mut session, "ball start"));

        session.step(0.1).unwrap();
        assert!(has_message(&mut session, "ball start"));
        session.stop();
    }

    #[test]
    fn destroy_runs_on_destroy_removes_the_body_and_later_steps_stay_healthy() {
        let files = ball_files(SPAWN_THEN_DESTROY);
        let mut session = start_with_prefabs(BALL_SCENE, &files).unwrap();
        session.step(0.1).unwrap();
        let shot = session.world_mut().handle("shot").expect("spawned object");
        session.step(0.1).unwrap();
        assert!(has_message(&mut session, "ball start"));

        session.step(0.1).unwrap();
        assert!(has_message(&mut session, "ball destroy"));
        assert!(!session.world_mut().is_alive(shot));
        let physics = session.physics.as_ref().unwrap();
        assert!(
            physics
                .sync
                .bindings()
                .iter()
                .all(|binding| binding.object != shot)
        );

        session.step(0.1).unwrap();
        assert!(
            session
                .drain_events()
                .iter()
                .all(|event| event.level != engine_script::ScriptEventLevel::Error)
        );
        session.stop();
    }

    #[test]
    fn spawned_dynamic_body_falls_under_physics() {
        let files = ball_files(SPAWN_ONCE);
        let mut session = start_with_prefabs(BALL_SCENE, &files).unwrap();
        session.step(1.0 / 60.0).unwrap();
        let ball = session
            .world_mut()
            .objects()
            .iter()
            .find(|object| object.id.starts_with("ball@"))
            .map(|object| object.handle)
            .expect("spawned object");
        let start_y = session
            .world_mut()
            .local_transform(ball)
            .unwrap()
            .position
            .y;
        for _ in 0..30 {
            session.step(1.0 / 60.0).unwrap();
        }
        let y = session
            .world_mut()
            .local_transform(ball)
            .unwrap()
            .position
            .y;
        assert!(y < start_y - 0.1, "{start_y} -> {y}");
        session.stop();
    }

    #[test]
    fn unusable_fast_prefabs_are_skipped_with_a_warning() {
        let source = r#"
[[assets]]
path = "/prefabs/ball.rveprefab"
[[assets]]
path = "/prefabs/broken.rveprefab"
[[assets]]
path = "/prefabs/cam.rveprefab"
[[objects]]
id = "camera"
[objects.camera]
"#;
        let files = [
            ("prefabs/ball.rveprefab", BALL_PREFAB),
            ("ball.lua", BALL_LUA),
            (
                "prefabs/cam.rveprefab",
                "[[objects]]\nid = \"cam\"\n[objects.camera]\n",
            ),
        ];
        let document = document(source);
        let mut read = files_reader(&files);
        let heavy = PrefabCatalogFile::default();
        let (prefabs, warnings) = PlayPrefabs::load(&document, &mut read, &[], &heavy);
        assert!(prefabs.catalog.get("prefabs/ball.rveprefab").is_some());
        assert!(prefabs.catalog.get("prefabs/broken.rveprefab").is_none());
        assert!(prefabs.catalog.get("prefabs/cam.rveprefab").is_none());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|warning| warning.contains("broken")));

        // Префаб с камерой, который экземпляр сцены использует как есть, предупреждения не даёт.
        let instanced = [VirtualPath::parse("prefabs/cam.rveprefab").unwrap()];
        let (_, warnings) = PlayPrefabs::load(&document, &mut read, &instanced, &heavy);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    const ANIMATED_PREFAB: &str = r#"
[[assets]]
path = "/hero.fbx"
[[assets]]
path = "/bend.fbx"
[[objects]]
id = "hero"
[objects.mesh_renderer]
model = "/hero.fbx"
[objects.animator]
clips = ["/bend.fbx"]
default_motion = "bend"
"#;
    const HERO_FBX: &[u8] =
        include_bytes!("../../engine/engine-assets/tests/fixtures/skin_chain_bare.fbx");
    const BEND_FBX: &[u8] =
        include_bytes!("../../engine/engine-assets/tests/fixtures/bend_clip.fbx");

    const FAR_BALL_PREFAB: &str = "[[objects]]\nid = \"ball\"\n[objects.transform]\nposition_parts = { sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }\n";

    #[test]
    fn precise_positions_are_reported_once_when_play_starts() {
        let camera = "[[assets]]\npath = \"/prefabs/far.rveprefab\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n";
        let files = [("prefabs/far.rveprefab", FAR_BALL_PREFAB)];
        let heavy = PrefabCatalogFile::default();
        let mut read = files_reader(&files);
        let (prefabs, warnings) = PlayPrefabs::load(&document(camera), &mut read, &[], &heavy);
        assert!(prefabs.catalog.get("prefabs/far.rveprefab").is_some());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("/prefabs/far.rveprefab: "),
            "{warnings:?}"
        );

        // Экземпляр того же префаба уже вошёл в предупреждение сцены.
        let far = document(&format!(
            "{camera}[[objects]]\nid = \"far\"\n[objects.transform]\nposition_parts = {{ sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }}\n"
        ));
        let instanced = [VirtualPath::parse("prefabs/far.rveprefab").unwrap()];
        let (_, warnings) = PlayPrefabs::load(&far, &mut read, &instanced, &heavy);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("объект far"), "{warnings:?}");
    }

    #[test]
    fn fast_and_heavy_prefabs_animate_independently_and_respawn_with_fresh_state() {
        const SPAWNER: &str = r#"
local S = {}
function S:on_update(dt)
  if rve.time.frame == 1 then
    rve.spawn("prefabs/ball.rveprefab", {id="a"})
  elseif rve.time.frame == 3 then
    rve.find("a"):set_animation_speed(0.5)
    rve.spawn("prefabs/ball.rveprefab", {id="b"})
  elseif rve.time.frame == 4 then
    rve.destroy("b")
  elseif rve.time.frame == 5 then
    rve.spawn("prefabs/ball.rveprefab", {id="b"})
  end
end
return S
"#;
        for heavy in [false, true] {
            let assets = TempAssets::new(&[(BALL, ANIMATED_PREFAB), ("spawner.lua", SPAWNER)]);
            let root = assets.parent.join("Assets");
            std::fs::write(root.join("hero.fbx"), HERO_FBX).unwrap();
            std::fs::write(root.join("bend.fbx"), BEND_FBX).unwrap();
            let mut play = if heavy {
                start_heavy(
                    HEAVY_SCENE,
                    &assets,
                    &heavy_catalog(&["/prefabs/ball.rveprefab"]),
                )
            } else {
                start_heavy(BALL_SCENE, &assets, &PrefabCatalogFile::default())
            };
            play.step(0.1).unwrap();
            if heavy {
                finish_heavy_load(&mut play);
            }
            play.step(0.1).unwrap();
            let a = play.world.handle("a").unwrap();
            let time = |p: &PlaySession, h| p.animation.animator(h).unwrap().time("bend").unwrap();
            let before = time(&play, a);
            play.step(0.1).unwrap();
            let b = play.world.handle("b").unwrap();
            assert!((time(&play, a) - before - 0.05).abs() < 1e-5);
            assert_ne!(
                play.animation.palette(a).unwrap(),
                play.animation.palette(b).unwrap()
            );
            play.step(0.1).unwrap();
            assert!(!play.animation.has_animator(b));
            play.step(0.1).unwrap();
            let new_b = play.world.handle("b").unwrap();
            assert_ne!(new_b, b);
            assert!(time(&play, new_b) < time(&play, a));
            assert!(play.drain_animation_warnings().is_empty());
        }
    }

    const BALL: &str = "prefabs/ball.rveprefab";
    const HEAVY_TEST_TIMEOUT: Duration = Duration::from_secs(10);

    /// Сцена без быстрых префабов: только скрипт-спавнер.
    const HEAVY_SCENE: &str = r#"
[[assets]]
path = "/spawner.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "gun"
[[objects.lite_scripts]]
path = "/spawner.lua"
"#;

    const SPAWN_MISSING: &str = r#"
local Spawner = {}
local spawned = false
function Spawner:on_update(dt)
  if not spawned then
    spawned = true
    rve.spawn("prefabs/missing.rveprefab", { id = "shot" })
  end
end
return Spawner
"#;

    const SPAWN_CAMERA: &str = r#"
local Spawner = {}
local spawned = false
function Spawner:on_update(dt)
  if not spawned then
    spawned = true
    rve.spawn("prefabs/cam.rveprefab", { id = "shot" })
  end
end
return Spawner
"#;

    const CAMERA_PREFAB: &str = "[[objects]]\nid = \"cam\"\n[objects.camera]\n";

    /// Создаёт шар в первом кадре, выгружает префаб во втором и уничтожает шар в третьем.
    const SPAWN_UNLOAD_DESTROY: &str = r#"
local Spawner = {}
local step = 0
function Spawner:on_update(dt)
  step = step + 1
  if step == 1 then rve.spawn("prefabs/ball.rveprefab", { id = "shot" }) end
  if step == 2 then rve.prefabs.unload("prefabs/ball.rveprefab") end
  if step == 3 then rve.destroy("shot") end
end
return Spawner
"#;

    /// Список проекта с путями без `max_instances`.
    fn heavy_catalog(paths: &[&str]) -> PrefabCatalogFile {
        PrefabCatalogFile {
            prefabs: paths
                .iter()
                .map(|path| PrefabCatalogEntry {
                    path: (*path).to_owned(),
                    archive: None,
                    max_instances: None,
                })
                .collect(),
        }
    }

    /// Временный каталог `Assets` с `files`. Файлы читаются через `ResourceSystem`, как в
    /// редакторе; каталог удаляется вместе с объектом.
    struct TempAssets {
        parent: PathBuf,
        resources: ResourceSystem,
    }

    impl TempAssets {
        fn new(files: &[(&str, &str)]) -> Self {
            static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
            let parent = std::env::temp_dir().join(format!(
                "rve-play-heavy-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
            let root = parent.join("Assets");
            std::fs::create_dir_all(&root).unwrap();
            for (name, text) in files {
                let file = root.join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            let resources = ResourceSystem::start(ResourceConfig {
                root,
                source_mode: SourceMode::Loose,
                ..ResourceConfig::default()
            })
            .unwrap();
            Self { parent, resources }
        }

        fn handle(&self) -> ResourceHandle {
            self.resources.handle()
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = self.resources.shutdown();
            let _ = std::fs::remove_dir_all(&self.parent);
        }
    }

    #[test]
    fn script_pad_preset_is_loaded_from_project_files_and_played() {
        let preset = engine_input::PadPreset::new(
            "0123456789abcdef0123456789abcdef".to_owned(),
            "Hit".to_owned(),
            rve_sdk::GamepadKind::DualSense,
        )
        .to_toml()
        .unwrap();
        let assets = TempAssets::new(&[("pads/hit.rvepadpreset", preset.as_str())]);
        const SCRIPT: &str = r#"
local Pad = {}
function Pad:on_update(dt)
  rve.input.gamepad_play_preset("pads/hit.rvepadpreset", 2)
  rve.input.gamepad_play_preset("pads/missing.rvepadpreset", 3)
end
return Pad
"#;
        let mut gamepads = GamepadBackend::without_devices(GamepadTuning::default());
        let mut session = start(SCRIPT).unwrap();
        session.heavy.resources = Some(assets.handle());

        session.step(0.1).unwrap();
        session.poll_gamepads(&mut gamepads, true);
        assert!(gamepads.preset_playing(2));
        assert!(!gamepads.preset_playing(3));
    }

    #[test]
    fn play_loads_project_string_tables_after_ui() {
        let assets = TempAssets::new(&[
            ("locales/en.toml", "menu.title = \"Menu\"\n"),
            ("locales/ru.toml", "menu.title = 1\n"),
        ]);
        let project_assets = Assets::with_resources(assets.handle());
        let settings = |tables: &[(&str, &str)]| LocalizationSettings {
            default_language: "en".to_owned(),
            tables: tables
                .iter()
                .map(|(language, path)| ((*language).to_owned(), (*path).to_owned()))
                .collect(),
        };

        let mut prefabs = PlayPrefabs::default().with_resources(assets.handle());
        prefabs.prepare_localization(None, &project_assets).unwrap();
        assert!(
            prefabs.ui.localization.is_none(),
            "без [localization] таблиц нет"
        );

        prefabs
            .prepare_localization(
                Some(&settings(&[("en", "/locales/en.toml")])),
                &project_assets,
            )
            .unwrap();
        let localization = prefabs.ui.localization.as_ref().unwrap();
        assert_eq!(localization.language(), "en");
        assert_eq!(localization.resolve("menu.title"), "Menu");

        let error = prefabs
            .prepare_localization(
                Some(&settings(&[
                    ("en", "/locales/en.toml"),
                    ("ru", "/locales/ru.toml"),
                ])),
                &project_assets,
            )
            .unwrap_err();
        assert!(error.contains("/locales/ru.toml"), "{error}");
    }

    /// Запускает Play со сценой `source`; тяжёлые префабы из `catalog` грузятся из `assets`.
    fn start_heavy(source: &str, assets: &TempAssets, catalog: &PrefabCatalogFile) -> PlaySession {
        try_start_play(source, assets, catalog).unwrap()
    }

    fn try_start_play(
        source: &str,
        assets: &TempAssets,
        catalog: &PrefabCatalogFile,
    ) -> Result<PlaySession, String> {
        let document = document(source);
        let handle = assets.handle();
        let mut read = |path: &str| read_resource_text(&handle, path);
        let (prefabs, warnings) = PlayPrefabs::load(&document, &mut read, &[], catalog);
        assert!(warnings.is_empty(), "{warnings:?}");
        let world = World::from_document(&document).unwrap();
        let mut prefabs = prefabs.with_resources(assets.handle());
        prefabs
            .prepare_ui(&world, &Assets::with_resources(assets.handle()))
            .unwrap();
        PlaySession::start_with_world_limit(
            &document,
            world,
            None,
            &InputSettings::default(),
            read,
            prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            SCRIPT_TIME_LIMIT,
            AudioConfig::default(),
            AnimationBridge::default(),
        )
    }

    /// Ждёт ответа фоновой загрузки и применяет его, как это делает `step`.
    fn finish_heavy_load(session: &mut PlaySession) {
        let reply = session
            .heavy
            .replies
            .recv_timeout(HEAVY_TEST_TIMEOUT)
            .expect("фоновая загрузка ответила");
        session.apply_heavy_reply(reply);
    }

    fn spawned_ball(session: &mut PlaySession) -> Option<ObjectHandle> {
        session
            .world_mut()
            .objects()
            .iter()
            .find(|object| object.id.starts_with("ball@"))
            .map(|object| object.handle)
    }

    #[test]
    fn heavy_spawn_waits_for_its_load_then_appears_and_starts_on_the_next_tick() {
        let assets = TempAssets::new(&ball_files(SPAWN_ONCE));
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        assert!(spawned_ball(&mut session).is_none());
        assert_eq!(
            session.host.prefab_status(BALL),
            Some(PrefabStatus::Loading)
        );

        finish_heavy_load(&mut session);
        session.step(0.1).unwrap();
        assert!(spawned_ball(&mut session).is_some());
        assert!(!has_message(&mut session, "ball start"));

        session.step(0.1).unwrap();
        assert!(has_message(&mut session, "ball start"));
        session.stop();
    }

    #[test]
    fn heavy_prefab_ui_is_registered_before_its_canvas_is_spawned() {
        let prefab = "[[assets]]\npath = \"/ui/hud.rveui\"\n[[objects]]\nid = \"hud\"\n[objects.ui_canvas]\ndocument = \"/ui/hud.rveui\"\n";
        let ui = "[[elements]]\nid = \"label\"\ntext = { string = \"HUD\" }\nrect = { anchor_min = [0.0, 0.0], anchor_max = [0.0, 0.0], offset_max = [100.0, 30.0] }\n";
        let assets = TempAssets::new(&[
            ("spawner.lua", SPAWN_ONCE),
            ("prefabs/ball.rveprefab", prefab),
            ("ui/hud.rveui", ui),
        ]);
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        finish_heavy_load(&mut session);
        session.step(0.1).unwrap();
        assert!(spawned_ball(&mut session).is_some());
        session.update_ui_input(UiTick {
            screen_px: [640, 480],
            ..UiTick::default()
        });
        let paint = session.ui_paint();
        assert!(
            !paint.draw_list.vertices.is_empty(),
            "spawned heavy canvas paints its registered document"
        );
        session.stop();
    }

    const SCRIPT_UI: &str = "[[elements]]\nid = \"go\"\nbutton = {}\nrect = { anchor_min = [0.0, 0.0], anchor_max = [0.0, 0.0], offset_max = [100.0, 30.0] }\n";
    const OPEN_UI: &str = r#"
local Hud = {}
function Hud:on_start()
  rve.ui.open("/ui/hud.rveui")
end
function Hud:on_ui_event(event)
  if event.kind == "click" then rve.log("clicked " .. event.id) end
end
return Hud
"#;

    /// Кадр Play с указателем над кнопкой: ввод UI, затем скрипты.
    fn ui_frame(session: &mut PlaySession, pointer: Option<[f32; 2]>) {
        session.update_ui_input(UiTick {
            accepting: true,
            pointer,
            screen_px: [640, 480],
            ..UiTick::default()
        });
        session.step(0.1).unwrap();
    }

    #[test]
    fn script_opens_a_ui_document_declared_only_in_scene_assets() {
        let scene = "[[assets]]\npath = \"/hud.lua\"\n[[assets]]\npath = \"/ui/hud.rveui\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects.lite_scripts]]\npath = \"/hud.lua\"\n";
        let assets = TempAssets::new(&[("hud.lua", OPEN_UI), ("ui/hud.rveui", SCRIPT_UI)]);
        let mut session = start_heavy(scene, &assets, &heavy_catalog(&[]));
        ui_frame(&mut session, None);
        assert!(!session.ui_paint().draw_list.vertices.is_empty());

        let over = Some([20.0, 10.0]);
        session
            .input_mut()
            .set_mouse_button(rve_sdk::MouseButton::Left, true);
        ui_frame(&mut session, over);
        session
            .input_mut()
            .set_mouse_button(rve_sdk::MouseButton::Left, false);
        ui_frame(&mut session, over);
        ui_frame(&mut session, over);
        assert!(has_message(&mut session, "clicked go"));
        session.stop();
    }

    #[test]
    fn heavy_prefab_script_opens_a_ui_document_declared_only_in_prefab_assets() {
        let prefab = "[[assets]]\npath = \"/hud.lua\"\n[[assets]]\npath = \"/ui/hud.rveui\"\n[[objects]]\nid = \"hud\"\n[[objects.lite_scripts]]\npath = \"/hud.lua\"\n";
        let assets = TempAssets::new(&[
            ("spawner.lua", SPAWN_ONCE),
            ("prefabs/ball.rveprefab", prefab),
            ("hud.lua", OPEN_UI),
            ("ui/hud.rveui", SCRIPT_UI),
        ]);
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        finish_heavy_load(&mut session);
        session.step(0.1).unwrap();
        ui_frame(&mut session, None);
        assert!(!session.ui_paint().draw_list.vertices.is_empty());
        session.stop();
    }

    /// Spawn префаба, который не загрузится: объект мёртв, причина попадает в Error-события.
    fn assert_heavy_spawn_fails(files: &[(&str, &str)], path: &str) {
        let assets = TempAssets::new(files);
        let mut session = start_heavy(HEAVY_SCENE, &assets, &heavy_catalog(&[path]));
        session.step(0.1).unwrap();
        finish_heavy_load(&mut session);
        assert_eq!(
            session.host.prefab_status(path.trim_start_matches('/')),
            Some(PrefabStatus::Failed)
        );
        assert!(session.world_mut().handle("shot").is_none());
        let events = session.drain_events();
        assert!(
            events.iter().any(|event| {
                event.level == engine_script::ScriptEventLevel::Error
                    && event.message.contains("failed to load")
            }),
            "{events:?}"
        );
        session.stop();
    }

    #[test]
    fn broken_animation_assets_reject_fast_prefabs_before_play_starts() {
        let assets = TempAssets::new(&[(BALL, ANIMATED_PREFAB), ("spawner.lua", SPAWN_ONCE)]);
        let root = assets.parent.join("Assets");
        let check_rejected = |path: &str| {
            let Err(error) = try_start_play(BALL_SCENE, &assets, &PrefabCatalogFile::default())
            else {
                panic!("повреждённый префаб не должен зарегистрироваться");
            };
            assert!(error.contains(BALL) && error.contains(path), "{error}");
        };
        check_rejected("hero.fbx");
        std::fs::write(root.join("hero.fbx"), HERO_FBX).unwrap();
        std::fs::write(root.join("bend.fbx"), b"invalid fbx").unwrap();
        check_rejected("bend.fbx");
    }

    #[test]
    fn interrupted_animated_prefab_does_not_read_missing_model_or_return_partial_data() {
        let assets = TempAssets::new(&[(BALL, ANIMATED_PREFAB)]);
        let stopped = AtomicBool::new(true);
        let result = load_heavy_prefab(&assets.handle(), BALL, &stopped);
        assert!(matches!(result, Err(error) if error == HEAVY_LOAD_INTERRUPTED));
    }

    #[test]
    fn broken_animation_assets_cancel_heavy_spawn_and_allow_retry_after_repair() {
        let script = r#"
local S = {}
function S:on_update(dt)
  if rve.time.frame == 1 or rve.time.frame == 3 then
    rve.spawn("prefabs/ball.rveprefab", {id="shot"})
  elseif rve.time.frame == 2 then
    rve.prefabs.load("prefabs/ball.rveprefab")
  end
end
return S
"#;
        let assets = TempAssets::new(&[(BALL, ANIMATED_PREFAB), ("spawner.lua", script)]);
        let root = assets.parent.join("Assets");
        std::fs::write(root.join("hero.fbx"), HERO_FBX).unwrap();
        let mut play = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        play.step(0.1).unwrap();
        finish_heavy_load(&mut play);
        assert_eq!(play.host.prefab_status(BALL), Some(PrefabStatus::Failed));
        assert!(!play.prefab_animations.contains_key(BALL));
        assert!(!play.heavy.loaded.contains_key(BALL));
        assert!(play.world.handle("shot").is_none());
        assert!(play.drain_events().iter().any(|event| event.level
            == engine_script::ScriptEventLevel::Error
            && event.message.contains("bend.fbx")));

        std::fs::write(root.join("bend.fbx"), BEND_FBX).unwrap();
        play.step(0.1).unwrap();
        finish_heavy_load(&mut play);
        assert_eq!(play.host.prefab_status(BALL), Some(PrefabStatus::Loaded));
        play.step(0.1).unwrap();
        let shot = play.world.handle("shot").unwrap();
        assert!(
            play.animation
                .animator(shot)
                .unwrap()
                .time("bend")
                .is_some()
        );
    }

    #[test]
    fn a_heavy_prefab_with_precise_positions_warns_once_when_it_loads() {
        const FAR_BOLT_PREFAB: &str = "[[objects]]\nid = \"ball\"\n[[objects]]\nid = \"bolt\"\nparent = \"ball\"\n[objects.transform]\nposition_parts = { sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }\n";
        for (prefab, prefix) in [
            (FAR_BALL_PREFAB, "используются"),
            (FAR_BOLT_PREFAB, "объект bolt: используются"),
        ] {
            let assets = TempAssets::new(&[
                ("spawner.lua", SPAWN_ONCE),
                ("prefabs/ball.rveprefab", prefab),
            ]);
            let mut session = start_heavy(
                HEAVY_SCENE,
                &assets,
                &heavy_catalog(&["/prefabs/ball.rveprefab"]),
            );
            let mut warnings = Vec::new();
            session.step(0.1).unwrap();
            finish_heavy_load(&mut session);
            for _ in 0..3 {
                session.step(0.1).unwrap();
                warnings.extend(
                    session
                        .drain_events()
                        .into_iter()
                        .filter(|event| event.message.contains("position_parts")),
                );
            }
            assert_eq!(session.host.prefab_status(BALL), Some(PrefabStatus::Loaded));
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert_eq!(warnings[0].source, "/prefabs/ball.rveprefab");
            assert!(warnings[0].message.starts_with(prefix), "{warnings:?}");
            session.stop();
        }
    }

    #[test]
    fn heavy_prefab_that_cannot_be_read_kills_its_pending_spawn_with_an_error() {
        assert_heavy_spawn_fails(
            &[("spawner.lua", SPAWN_MISSING)],
            "/prefabs/missing.rveprefab",
        );
    }

    #[test]
    fn heavy_prefab_with_a_camera_is_rejected_when_it_loads() {
        assert_heavy_spawn_fails(
            &[
                ("spawner.lua", SPAWN_CAMERA),
                ("prefabs/cam.rveprefab", CAMERA_PREFAB),
            ],
            "/prefabs/cam.rveprefab",
        );
    }

    #[test]
    fn unloading_after_the_last_instance_is_destroyed_returns_the_prefab_to_unloaded() {
        let assets = TempAssets::new(&ball_files(SPAWN_UNLOAD_DESTROY));
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        finish_heavy_load(&mut session);
        // Выгрузка ждёт объект: пока он жив, префаб остаётся загруженным.
        session.step(0.1).unwrap();
        assert!(session.world_mut().handle("shot").is_some());
        assert_eq!(session.host.prefab_status(BALL), Some(PrefabStatus::Loaded));

        session.step(0.1).unwrap();
        assert!(session.world_mut().handle("shot").is_none());
        assert_eq!(
            session.host.prefab_status(BALL),
            Some(PrefabStatus::Unloaded)
        );
        session.stop();
    }

    #[test]
    fn a_fast_prefab_of_the_scene_takes_precedence_over_the_project_list() {
        let assets = TempAssets::new(&ball_files(SPAWN_ONCE));
        let mut session = start_heavy(
            BALL_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        assert_eq!(
            session.host.prefab_status(BALL),
            Some(PrefabStatus::Resident)
        );
        assert!(spawned_ball(&mut session).is_some());
        assert!(session.heavy.pending.is_empty());
        session.stop();
    }

    #[test]
    fn a_reply_of_a_superseded_load_is_discarded() {
        let assets = TempAssets::new(&ball_files(SPAWN_ONCE));
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        let current = session.heavy.pending[BALL];
        session.apply_heavy_reply(HeavyReply {
            path: BALL.to_owned(),
            load_id: current + 1,
            result: Err("устаревший ответ".to_owned()),
        });
        assert_eq!(
            session.host.prefab_status(BALL),
            Some(PrefabStatus::Loading)
        );
        assert!(session.drain_events().is_empty());

        finish_heavy_load(&mut session);
        assert_eq!(session.host.prefab_status(BALL), Some(PrefabStatus::Loaded));
        session.stop();
    }

    #[test]
    fn dropping_play_does_not_wait_for_a_heavy_load_in_progress() {
        let assets = TempAssets::new(&ball_files(SPAWN_ONCE));
        let mut session = start_heavy(
            HEAVY_SCENE,
            &assets,
            &heavy_catalog(&["/prefabs/ball.rveprefab"]),
        );
        session.step(0.1).unwrap();
        assert!(session.heavy.pending.contains_key(BALL));
        drop(session);
    }
}

#[cfg(test)]
mod scene_switch_tests {
    use super::*;
    use engine_gui::document::UiDocument;
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::SceneDocument;
    use engine_script::PrefabStatus;
    use std::path::PathBuf;

    const PLAYER: &str = "local Script = {}\nfunction Script:on_destroy()\n  rve.log(\"player destroy\")\nend\nreturn Script\n";
    const ENEMY: &str = "local Script = {}\nfunction Script:on_destroy()\n  rve.log(\"enemy destroy\")\nend\nreturn Script\n";
    const BOSS: &str = "local Script = {}\nreturn Script\n";

    /// Стартовая сцена: сохраняемый игрок со скриптом, обычный враг и ящик с динамическим телом.
    const START: &str = "[[assets]]
path = \"player.lua\"
[[assets]]
path = \"enemy.lua\"
[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"player\"\nkeep_on_load = true\n[[objects.lite_scripts]]\npath = \"player.lua\"\n[[objects]]\nid = \"enemy\"\n[[objects.lite_scripts]]\npath = \"enemy.lua\"\n[[objects]]\nid = \"crate\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.25\n[objects.rigid_body]\nkind = \"dynamic\"\n";

    /// Сцена замены: новый босс с телом и скриптом.
    const NEXT: &str = "[[assets]]
path = \"boss.lua\"
[[objects]]\nid = \"camera_b\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"boss\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\n[objects.rigid_body]\nkind = \"dynamic\"\n[[objects.lite_scripts]]\npath = \"boss.lua\"\n";

    /// Сцена с id игрока: совпадение с сохраняемым объектом должно отвергаться.
    const CLASH: &str = "[[objects]]\nid = \"camera_x\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"player\"\n";

    fn sources(path: &str) -> Result<String, String> {
        match path {
            "player.lua" => Ok(PLAYER.to_owned()),
            "enemy.lua" => Ok(ENEMY.to_owned()),
            "boss.lua" => Ok(BOSS.to_owned()),
            other => Err(format!("нет скрипта {other}")),
        }
    }

    /// Ассеты без файлов: геометрия и аниматоры тестовых сцен не используют диск.
    struct EmptyAssets {
        root: PathBuf,
        resources: ResourceSystem,
    }

    impl EmptyAssets {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "rve-play-switch-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&root).unwrap();
            let resources = ResourceSystem::start(ResourceConfig {
                root: root.clone(),
                source_mode: SourceMode::Loose,
                worker_count: 1,
                ..ResourceConfig::default()
            })
            .unwrap();
            Self { root, resources }
        }

        fn assets(&self) -> Assets {
            Assets::with_resources(self.resources.handle())
        }
    }

    impl Drop for EmptyAssets {
        fn drop(&mut self) {
            let _ = self.resources.shutdown();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn scene_switch_assets_have_isolated_lifetimes() {
        let first = EmptyAssets::new();
        let second = EmptyAssets::new();
        assert_ne!(first.root, second.root);
        assert!(first.root.is_dir());
        drop(second);
        assert!(first.root.is_dir());
    }

    fn start_session() -> PlaySession {
        let document = SceneDocument::parse("levels/a.rvescene", START).unwrap();
        PlaySession::start(&document, None, sources).unwrap()
    }

    fn prepared(path: &str, text: &str, assets: &Assets) -> Result<PlayScene, String> {
        let world = World::from_document(&SceneDocument::parse(path, text).unwrap()).unwrap();
        PlayScene::prepare(path, world, PlayPrefabs::default(), sources, assets)
    }

    fn object_names(session: &PlaySession) -> Vec<String> {
        let mut names: Vec<String> = session
            .world
            .objects()
            .iter()
            .map(|object| object.id.clone())
            .collect();
        names.sort();
        names
    }

    fn messages(session: &mut PlaySession) -> Vec<String> {
        session
            .drain_events()
            .into_iter()
            .map(|event| event.message)
            .collect()
    }

    #[test]
    fn play_switch_replaces_nonpersistent_objects_and_keeps_the_persistent_script() {
        let files = EmptyAssets::new();
        let assets = files.assets();
        let mut session = start_session();
        let player = session.world.handle("player").unwrap();
        // Первый тик запускает экземпляры стартовой сцены: только запущенные получают on_destroy.
        session.tick().unwrap();
        session
            .replace_scene(prepared("levels/b.rvescene", NEXT, &assets).unwrap())
            .unwrap();
        session.tick().unwrap();

        assert_eq!(object_names(&session), ["boss", "camera_b", "player"]);
        assert_eq!(session.world.handle("player"), Some(player));
        assert_eq!(session.host.current_scene(), "levels/b.rvescene");
        let events = messages(&mut session);
        assert_eq!(
            events
                .iter()
                .filter(|message| *message == "enemy destroy")
                .count(),
            1,
            "обычный экземпляр уничтожен один раз: {events:?}"
        );
        assert!(
            !events.iter().any(|message| message == "player destroy"),
            "{events:?}"
        );
    }

    #[test]
    fn play_switch_replaces_the_navigation_mesh_only_after_success() {
        const NAV: &str = r#"
local Script = {}
local function height()
  local failure
  for _, y in ipairs({0, 50}) do
    local path, reason = rve.nav.find_path({x=0, y=y, z=0}, {x=1, y=y, z=0})
    if path then return tostring(y) end
    failure = reason
  end
  return failure
end
function Script:on_start() rve.log("nav start " .. height()) end
function Script:on_destroy() rve.log("nav destroy " .. height()) end
return Script
"#;
        fn text(y: f32, extra: &str) -> String {
            format!(
                "[navigation]\n[[assets]]\npath = \"scripts/nav.lua\"\n\
                 [[objects]]\nid = \"camera_n\"\n[objects.camera]\n\
                 [[objects]]\nid = \"floor\"\n[objects.transform]\nposition = [0.0, {y:?}, 0.0]\n\
                 [objects.collider]\nshape = \"box\"\nhalf_extents = [4.0, 0.5, 4.0]\noffset = [0.0, -0.5, 0.0]\n\
                 [[objects]]\nid = \"probe\"\n[[objects.lite_scripts]]\npath = \"scripts/nav.lua\"\n{extra}"
            )
        }
        let files = EmptyAssets::new();
        let assets = files.assets();
        let scene = |name: &str, text: &str, baked: bool| {
            let document = SceneDocument::parse(name, text).unwrap();
            let world = World::from_document(&document).unwrap();
            if baked {
                let inputs = engine_nav_scene::NavInputs {
                    world: &world,
                    models: &[],
                    terrain: &|_| None,
                };
                let path = files.root.join(name).with_extension("rvenav");
                let mut file = std::fs::File::create(path).unwrap();
                engine_nav_scene::bake(inputs, &mut file, &|| false).unwrap();
            }
            let mut scene = PlayScene::prepare(
                name,
                world,
                PlayPrefabs::default(),
                |_| Ok(NAV.to_owned()),
                &assets,
            )
            .unwrap();
            let loaded = scene.load_navigation(&files.resources.handle(), &Default::default());
            assert_eq!(loaded.is_ok(), baked, "{name}: {loaded:?}");
            scene
        };
        let mut session = start_session();
        session.tick().unwrap();
        let mut switch = |scene: PlayScene| {
            let replaced = session.replace_scene(scene).is_ok();
            session.tick().unwrap();
            let mut found = messages(&mut session);
            found.retain(|message| message.starts_with("nav "));
            (replaced, found)
        };
        let missing = "[[objects.heavy_scripts]]\nname = \"Missing\"\n";
        assert_eq!(
            switch(scene("a.rvescene", &text(0.0, ""), true)),
            (true, vec!["nav start 0".to_owned()])
        );
        assert_eq!(
            switch(scene("rejected.rvescene", &text(50.0, missing), true)),
            (false, Vec::new())
        );
        assert_eq!(
            switch(scene("b.rvescene", &text(50.0, ""), true)),
            (
                true,
                vec!["nav destroy 0".to_owned(), "nav start 50".to_owned()]
            )
        );
        assert_eq!(
            switch(scene("missing.rvescene", &text(0.0, ""), false)),
            (
                true,
                vec![
                    "nav destroy 50".to_owned(),
                    "nav start unavailable".to_owned()
                ]
            )
        );
    }

    #[test]
    fn play_switch_with_an_id_clash_is_refused_and_leaves_the_session_unchanged() {
        let files = EmptyAssets::new();
        let assets = files.assets();
        let mut session = start_session();
        let error = session
            .replace_scene(prepared("levels/clash.rvescene", CLASH, &assets).unwrap())
            .unwrap_err();
        assert!(error.contains("совпадает"), "{error}");
        assert_eq!(
            object_names(&session),
            ["camera", "crate", "enemy", "player"]
        );
        assert_eq!(session.host.current_scene(), "levels/a.rvescene");
        assert!(session.drain_ui_detach().is_empty());
        assert!(session.drain_ui_images().is_empty());
        assert!(
            !messages(&mut session)
                .iter()
                .any(|message| message == "enemy destroy")
        );
    }

    #[test]
    fn failed_play_replacement_does_not_register_candidate_ui() {
        const UI_PROBE: &str = r#"
local Script = {}
function Script:on_update()
  self.step = (self.step or 0) + 1
  if self.step == 1 then
    local ok = pcall(rve.ui.open, "ui/existing.rveui")
    rve.log_info("editor existing ui " .. tostring(ok))
  elseif self.step == 2 then
    local ok = pcall(rve.ui.open, "ui/new.rveui")
    rve.log_info("editor new ui " .. tostring(ok))
    local existing = pcall(rve.ui.open, "ui/existing.rveui")
    rve.log_info("editor existing ui after " .. tostring(existing))
  end
end
return Script
"#;
        const EXISTING_UI: &str = "[[assets]]\npath = \"ui/existing.png\"\n[canvas]\n";
        const NEW_UI: &str = "[[assets]]\npath = \"ui/new.png\"\n[canvas]\n";
        const UI_BYTES: &[u8] = &[255, 255, 255, 255];

        let files = EmptyAssets::new();
        let assets = files.assets();
        let start_document = SceneDocument::parse(
            "levels/ui_start.rvescene",
            "[[assets]]\npath = \"scripts/ui_probe.lua\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"ui_probe\"\n[[objects.lite_scripts]]\npath = \"scripts/ui_probe.lua\"\n",
        )
        .unwrap();
        let start_world = World::from_document(&start_document).unwrap();
        let mut start_prefabs = PlayPrefabs::default();
        start_prefabs.ui.documents.insert(
            "ui/existing.rveui".to_owned(),
            Arc::new(UiDocument::parse("ui/existing.rveui", EXISTING_UI).unwrap()),
        );
        start_prefabs.ui.images.insert(
            "ui/existing.png".to_owned(),
            Arc::new(UiImageData {
                size: [1, 1],
                rgba: UI_BYTES.to_vec(),
            }),
        );
        let mut session = PlaySession::start_with_world_and_physics(
            &start_document,
            start_world,
            None,
            &InputSettings::default(),
            |_| Ok(UI_PROBE.to_owned()),
            start_prefabs,
            Vec::new(),
            &PhysicsSettings::default(),
            AudioConfig::default(),
            AnimationBridge::default(),
        )
        .unwrap();
        session.tick().unwrap();
        assert!(
            messages(&mut session)
                .iter()
                .any(|message| message == "editor existing ui true")
        );

        let candidate_text = "[[assets]]\npath = \"ui/new.rveui\"\n[[objects]]\nid = \"camera_new\"\n[objects.camera]\n[[objects]]\nid = \"bad_script\"\n[[objects.heavy_scripts]]\nname = \"MissingUiScript\"\n";
        let candidate_world = World::from_document(
            &SceneDocument::parse("levels/ui_candidate.rvescene", candidate_text).unwrap(),
        )
        .unwrap();
        let mut candidate_prefabs = PlayPrefabs::default();
        candidate_prefabs.ui.documents.insert(
            "ui/new.rveui".to_owned(),
            Arc::new(UiDocument::parse("ui/new.rveui", NEW_UI).unwrap()),
        );
        candidate_prefabs.ui.images.insert(
            "ui/new.png".to_owned(),
            Arc::new(UiImageData {
                size: [1, 1],
                rgba: UI_BYTES.to_vec(),
            }),
        );
        let candidate = PlayScene::prepare(
            "levels/ui_candidate.rvescene",
            candidate_world,
            candidate_prefabs,
            |_| Err("no lite source is needed".to_owned()),
            &assets,
        )
        .unwrap();
        let error = session.replace_scene(candidate).unwrap_err();
        assert!(error.contains("MissingUiScript"), "{error}");
        assert_eq!(object_names(&session), ["camera", "ui_probe"]);
        assert_eq!(session.host.current_scene(), "levels/ui_start.rvescene");

        session.tick().unwrap();
        let messages = messages(&mut session);
        assert!(
            messages
                .iter()
                .any(|message| message == "editor new ui false"),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|message| message == "editor existing ui after true"),
            "the candidate document is absent and the existing UI still opens: {messages:?}"
        );
        session.stop();
    }

    #[test]
    fn play_switch_follows_physics_of_removed_and_added_bodies() {
        let files = EmptyAssets::new();
        let assets = files.assets();
        let mut session = start_session();
        let crate_object = session.world.handle("crate").unwrap();
        let bound = |session: &PlaySession, object| {
            session
                .physics
                .as_ref()
                .unwrap()
                .sync
                .bindings()
                .iter()
                .any(|binding| binding.object == object)
        };
        assert!(bound(&session, crate_object));

        session
            .replace_scene(prepared("levels/b.rvescene", NEXT, &assets).unwrap())
            .unwrap();
        session.tick().unwrap();

        let boss = session.world.handle("boss").unwrap();
        assert!(bound(&session, boss), "тело босса вставлено в физику Play");
        assert!(!bound(&session, crate_object), "тело ящика снято с физики");
    }

    #[test]
    fn play_switch_registers_the_fast_prefabs_of_the_target_scene_before_it_spawns_them() {
        let files = EmptyAssets::new();
        let assets = files.assets();
        let mut session = start_session();
        let path = "prefabs/y.rveprefab";
        let mut prefabs = PlayPrefabs::default();
        prefabs.catalog.insert(
            path,
            PrefabSpec {
                kind: PrefabKind::Fast,
                max_instances: None,
            },
        );
        let template = PrefabTemplate::load(&VirtualPath::parse(path).unwrap(), &mut |_| {
            Ok("[[objects]]\nid = \"root\"\n".to_owned())
        })
        .unwrap();
        prefabs
            .templates
            .insert(path.to_owned(), Arc::new(template));
        let world = World::from_document(&SceneDocument::parse("levels/b.rvescene", NEXT).unwrap())
            .unwrap();
        let scene =
            PlayScene::prepare("levels/b.rvescene", world, prefabs, sources, &assets).unwrap();

        session.replace_scene(scene).unwrap();

        assert_eq!(
            session.host.prefab_status(path),
            Some(PrefabStatus::Resident)
        );
        assert_eq!(session.host.current_scene(), "levels/b.rvescene");
    }
}
