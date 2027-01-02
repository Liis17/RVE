mod decals;
mod foliage;
use crate::game_ui::{PreparedUi, UiImageData, load_ui};
use crate::pipeline::{GpuSceneTable, SkinLevel, TerrainResourceKey};
use crate::prefabs::LoadError;
pub(crate) use decals::DecalSource;
use engine_animation::PaletteRemap;
use engine_assets::lit::{LitMap, LitTexture, SLOTS};
use engine_assets::{Assets, Model, ModelAnimation, ModelMaterial, TextureData};
use engine_files::VirtualPath;
use engine_nav::NavMap;
use engine_physics::{
    ModelGeometry, ModelMesh as PhysicsModelMesh, PhysicsSceneDesc, PhysicsSceneSync, ShapeCache,
    StepDriver,
};
use engine_project::PhysicsSettings;
use engine_render::{
    AlphaMode, EnvironmentSource, Material, MaterialId, MeshId, NormalMipChain,
    ParticleEmitterDesc, RenderError, Renderer, ShaderId, SurfaceLighting, SurfaceProperty,
    SurfacePropertyKind, SurfaceShaderSource, SurfaceTextureFallback, TerrainId, TextureColorSpace,
    TextureId, TextureRole, TreeSurface,
};
use engine_resources::{ResourceErrorKind, ResourceHandle, SourceMode};
use engine_scene::prefab::PREFAB_EXTENSION;
use engine_scene::{
    AnimatorComponent, EnvironmentComponent, LiteScript, LodGroup, LodMode, LodSphere,
    MIX_SNAPSHOT_EXTENSION, MaterialAlphaMode, MaterialAsset, MaterialOverride, MeshRenderer,
    ObjectHandle, ParticleEmitterComponent, PrefabTemplate, ProjectorComponent, SceneDocument,
    SceneError, ShaderAsset, ShaderColorSpace, ShaderLighting, ShaderPropertyKind,
    SoundEventCatalog, TextureFallback, World, expand, precision_warnings,
};
use engine_scene::{CameraSettings, CubeLut, PostProcessSettings, resolve_post_process};
use engine_scene_render::billboard::Billboard;
use engine_scene_render::particle_emitter_desc;
use engine_scene_render::ribbon::RibbonMaterials;
use engine_scene_render::{
    TerrainImage, TerrainLayerImages, TerrainLayerMaps, create_model_mesh, create_scene_part,
    model_alpha_mode, model_tree_surface, terrain_chunk_data, terrain_layer_maps,
    terrain_publish_group, terrain_render_desc,
};
use engine_script::{PrefabCatalog, PrefabKind, PrefabSpec};
use engine_terrain::{Terrain, TerrainChunk, TerrainDesc};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

// Retain the legacy headless path while the complete scene fits both thresholds.
const MAX_EAGER_CHUNKS: usize = engine_terrain::MAX_FAR_CHUNKS;

/// Ресурсы одного объекта с мешом: уровни LOD (модель и текстура) и замена материала.
#[derive(Clone, Debug)]
pub(crate) struct ObjectModel {
    pub lod_thresholds: Vec<f32>,
    pub levels: Vec<(String, Option<String>)>,
    pub leaf_collision_levels: Vec<usize>,
    /// Сфера модели уровня 0 для выбора LOD по экранному размеру; `None` — группа не использует
    /// этот режим или у модели нет вершин.
    pub sphere: Option<LodSphere>,
    pub material: Option<MaterialOverride>,
    /// Per-FBX-part `.rvemat` paths; `None` retains the FBX material.
    pub material_slots: Vec<Option<String>>,
    /// Объект имеет `animator`: его модель получает скиннинг, если у модели есть скелет.
    pub animated: bool,
    pub skin: Option<Arc<SkinPlan>>,
}

#[derive(Clone, Debug)]
pub(crate) struct SkinPlan {
    pub joints: usize,
    pub levels: Vec<SkinPartPlan>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SkinPartPlan {
    pub parts: engine_scene_render::character::ModelParts,
    pub remap: Option<Arc<PaletteRemap>>,
}

fn skin_plan(
    models: &HashMap<String, Model>,
    levels: &[(String, Option<String>)],
) -> Option<Arc<SkinPlan>> {
    let base = &levels.first()?.0;
    let skeleton = models[base].skeleton.as_ref()?;
    let mut plans = Vec::with_capacity(levels.len());
    for (index, (path, _)) in levels.iter().enumerate() {
        let model = &models[path];
        let remap = if index == 0 {
            None
        } else if let Some(remap) = model
            .skeleton
            .as_ref()
            .and_then(|lod| PaletteRemap::new(skeleton, lod))
        {
            Some(Arc::new(remap))
        } else {
            log::warn!(
                "[animation] {path}: кости уровня LOD {index} не найдены в {base}; уровень рисуется без скиннинга"
            );
            plans.push(SkinPartPlan::default());
            continue;
        };
        plans.push(SkinPartPlan {
            parts: engine_scene_render::character::ModelParts::new(model),
            remap,
        });
    }
    Some(Arc::new(SkinPlan {
        joints: skeleton.joints.len(),
        levels: plans,
    }))
}

pub(crate) struct PreparedRenderAssets {
    pub models: HashMap<String, Model>,
    pub textures: HashMap<String, TextureData>,
    pub material_assets: HashMap<String, Result<MaterialAsset, String>>,
    pub shader_assets: HashMap<String, Result<ShaderAsset, String>>,
    pub environments: HashMap<String, Arc<EnvironmentSource>>,
    /// Клипы из `animator.clips`, по виртуальному пути файла.
    pub clips: HashMap<String, Arc<Vec<ModelAnimation>>>,
    /// Объекты сцены с мешами и их хендлы.
    pub objects: Vec<(ObjectHandle, ObjectModel)>,
    /// Быстрые префабы по пути. Элемент `i` относится к объекту шаблона `i`; `None` — у объекта
    /// нет меша.
    pub prefabs: BTreeMap<String, Vec<Option<ObjectModel>>>,
    /// Эмиттеры частиц объектов сцены; создаются при загрузке сцены.
    pub particles: Vec<(ObjectHandle, ParticleSource)>,
    /// Эмиттеры быстрых префабов по пути. Элемент `i` относится к объекту шаблона `i`.
    pub prefab_particles: BTreeMap<String, Vec<Option<ParticleSource>>>,
    pub decals: Vec<(ObjectHandle, DecalSource)>,
    pub prefab_decals: BTreeMap<String, Vec<(usize, DecalSource)>>,
    /// Пути картинок проекторов сцены; без графики списки пусты.
    pub projectors: Vec<(ObjectHandle, String)>,
    /// Картинки проекторов быстрых префабов по пути и номеру объекта шаблона.
    pub prefab_projectors: BTreeMap<String, Vec<(usize, String)>>,
    /// Материалы лент объектов сцены.
    pub ribbons: Vec<(ObjectHandle, RibbonPaths)>,
    /// Материалы лент быстрых префабов по пути, см. [`template_ribbon_paths`].
    pub prefab_ribbons: BTreeMap<String, Vec<Option<RibbonPaths>>>,
    /// Картинки UI сцены (включая быстрые префабы) для загрузки в GPU при старте.
    pub ui_images: BTreeMap<String, Arc<UiImageData>>,
    /// Исходники `.glsl` экранных шейдеров камер по пути. Заполняются только для игрового клиента:
    /// headless-сервер шейдеры не читает.
    pub screen_shaders: BTreeMap<String, String>,
    /// 3D LUT цветокоррекции камер по каноническому пути `.cube`. Как и экранные шейдеры,
    /// читаются только игровым клиентом.
    pub color_luts: BTreeMap<String, CubeLut>,
    /// CPU terrain data and resampled layer maps, keyed by virtual path.
    pub terrains: BTreeMap<String, PreparedTerrain>,
    /// Mip-цепочки normal map, построенные при подготовке (в потоке загрузки).
    pub normal_chains: NormalChains,
}

/// Данные аниматоров без вершин и текстур, в том числе на сервере.
#[derive(Clone, Debug, Default)]
pub(crate) struct AnimationAssets {
    pub models: HashMap<String, Arc<Model>>,
    pub clips: HashMap<String, Arc<Vec<ModelAnimation>>>,
}

impl AnimationAssets {
    pub fn prepare<'a>(
        objects: impl Iterator<Item = &'a ObjectModel>,
        models: &HashMap<String, Model>,
        clips: HashMap<String, Arc<Vec<ModelAnimation>>>,
    ) -> Self {
        let mut result = Self {
            models: HashMap::new(),
            clips,
        };
        for object in objects.filter(|object| object.animated) {
            let Some((path, _)) = object.levels.first() else {
                continue;
            };
            result.models.entry(path.clone()).or_insert_with(|| {
                let model = &models[path];
                Arc::new(Model {
                    skeleton: model.skeleton.clone(),
                    animations: model.animations.clone(),
                    ..empty_model()
                })
            });
        }
        result
    }
}

impl PreparedRenderAssets {
    pub(crate) fn cpu_table(&self) -> GpuSceneTable {
        let animation = AnimationAssets::prepare(
            self.objects
                .iter()
                .map(|(_, object)| object)
                .chain(self.prefabs.values().flatten().flatten()),
            &self.models,
            self.clips.clone(),
        );
        GpuSceneTable {
            server_terrains: self
                .terrains
                .values()
                .filter_map(|p| match &p.terrain {
                    Ground::Server(s) => Some(s.source.clone()),
                    _ => None,
                })
                .collect(),
            full_terrains: self.full_terrains(),
            animation_models: animation.models,
            animation_clips: animation.clips,
            ..Default::default()
        }
    }

    pub(crate) fn full_terrains(&self) -> HashMap<String, engine_script::TerrainSnapshot> {
        self.terrains
            .iter()
            .filter_map(|(path, prepared)| {
                if let Ground::Server(initial) = &prepared.terrain {
                    return Some((path.clone(), initial.samples.clone()));
                }
                let Ground::Full(terrain) = &prepared.terrain else {
                    return None;
                };
                Some((
                    path.clone(),
                    engine_script::TerrainSnapshot::Full(terrain.clone()),
                ))
            })
            .collect()
    }
}

/// Пути `.rvemat` лент объекта: `[spline_mesh, trail_renderer]`.
pub(crate) type RibbonPaths = [Option<String>; 2];

/// `None`, если ни у одной ленты объекта нет своего материала.
fn ribbon_paths(
    spline_mesh: Option<&engine_scene::SplineMeshComponent>,
    trail: Option<&engine_scene::TrailRendererComponent>,
) -> Option<RibbonPaths> {
    let paths = [
        spline_mesh.and_then(|mesh| mesh.material.as_ref()),
        trail.and_then(|trail| trail.material.as_ref()),
    ]
    .map(|path| path.map(|path| path.as_str().to_owned()));
    paths.iter().any(Option::is_some).then_some(paths)
}

/// Материалы лент по объектам шаблона; пустой список, если лент с материалами нет.
pub(crate) fn template_ribbon_paths(template: &PrefabTemplate) -> Vec<Option<RibbonPaths>> {
    let paths = template
        .objects()
        .iter()
        .map(|object| ribbon_paths(object.spline_mesh.as_ref(), object.trail_renderer.as_ref()))
        .collect::<Vec<_>>();
    if paths.iter().all(Option::is_none) {
        return Vec::new();
    }
    paths
}

pub(crate) enum Ground {
    Full(Arc<Terrain>),
    Server(Box<crate::server_terrain::Initial>),
    Streaming(Box<crate::terrain_stream::Initial>),
}

impl Ground {
    fn desc(&self) -> &TerrainDesc {
        match self {
            Self::Full(terrain) => terrain.desc(),
            Self::Server(initial) => initial.source.desc(),
            Self::Streaming(initial) => &initial.source.desc,
        }
    }
}

pub(crate) struct PreparedTerrain {
    pub terrain: Ground,
    pub layer_maps: TerrainLayerMaps,
    pub disabled_foliage: HashSet<u8>,
    /// Far billboards by foliage type id.
    pub billboards: HashMap<u8, Billboard>,
}

#[derive(Default)]
pub(crate) struct PreparedMaterialAssets {
    pub models: HashMap<String, Model>,
    pub textures: HashMap<String, TextureData>,
    pub material_assets: HashMap<String, Result<MaterialAsset, String>>,
    pub shader_assets: HashMap<String, Result<ShaderAsset, String>>,
    pub normal_chains: NormalChains,
}

/// Mip-цепочки normal map для текстур, которые могут занять слот `normal_texture` встроенного
/// Lit. Строятся при подготовке; ключи совпадают с ключами загрузки в `upload_material_texture`
/// и `TextureSources`: модельные — путь модели и индекс текстуры, сценовые — путь. Текстура без
/// цепочки (например, назначенная скриптом через `set_material`) строится на render thread.
///
/// Цепочка выдаётся один раз ([`NormalChains::take`]): после создания GPU-текстуры она уходит из
/// подготовленных ресурсов и не живёт всю сессию. Повторное создание (после выселения из кэша)
/// идёт по inline-пути.
#[derive(Default)]
pub(crate) struct NormalChains {
    pub(crate) cooked: Cooked,
    slots: Mutex<NormalChainSlots>,
}

#[derive(Default)]
struct NormalChainSlots {
    models: HashMap<String, HashMap<usize, NormalMipChain>>,
    scene: HashMap<String, NormalMipChain>,
}

impl NormalChains {
    /// Забирает цепочку из подготовленных ресурсов; повторный запрос вернёт `None`.
    pub(crate) fn take(
        &self,
        model_path: &str,
        source: &MaterialTextureSource,
    ) -> Option<NormalMipChain> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        match source {
            MaterialTextureSource::Cooked(_) => None,
            MaterialTextureSource::Model(index) => slots.models.get_mut(model_path)?.remove(index),
            MaterialTextureSource::Scene(path) => slots.scene.remove(path),
        }
    }

    /// Строит цепочки для кандидатов: индексы normal-текстур мешей моделей и пути normal-текстур
    /// материалов сцены (переопределения и `.rvemat` без шейдера). Кандидаты — надмножество
    /// того, что выберет загрузка: лишняя цепочка стоит памяти, пропущенная даёт только
    /// построение на render thread. Ошибка построения пропускает текстуру: загрузка повторит
    /// построение и вернёт её ошибку, как и раньше. `None` — подготовка прервана через `stop`.
    pub(crate) fn build(
        enabled: bool,
        models: &HashMap<String, Model>,
        textures: &HashMap<String, TextureData>,
        scene_paths: &BTreeSet<String>,
        stop: &dyn Fn() -> bool,
    ) -> Option<Self> {
        if !enabled {
            return Some(Self::default());
        }
        let mut chains = NormalChainSlots::default();
        for (model_path, model) in models {
            let indices = model
                .meshes
                .iter()
                .filter_map(|mesh| mesh.material.normal_texture)
                .collect::<BTreeSet<_>>();
            for index in indices {
                if stop() {
                    return None;
                }
                let Some(texture) = model.textures.get(index) else {
                    continue;
                };
                if let Some(chain) = build_normal_chain(model_path, texture) {
                    chains
                        .models
                        .entry(model_path.clone())
                        .or_default()
                        .insert(index, chain);
                }
            }
        }
        for path in scene_paths {
            if stop() {
                return None;
            }
            let Some(texture) = textures.get(path) else {
                continue;
            };
            if let Some(chain) = build_normal_chain(path, texture) {
                chains.scene.insert(path.clone(), chain);
            }
        }
        Some(Self {
            slots: Mutex::new(chains),
            ..Self::default()
        })
    }
}

fn build_normal_chain(owner: &str, texture: &TextureData) -> Option<NormalMipChain> {
    match NormalMipChain::build(texture.width, texture.height, &texture.rgba) {
        Ok(chain) => Some(chain),
        Err(error) => {
            log::warn!(
                "[material] {owner}: mip-цепочка normal map не построена: {error}; цепочка строится при загрузке"
            );
            None
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MaterialAssetView<'a> {
    pub models: &'a HashMap<String, Model>,
    pub textures: &'a HashMap<String, TextureData>,
    pub material_assets: &'a HashMap<String, Result<MaterialAsset, String>>,
    pub shader_assets: &'a HashMap<String, Result<ShaderAsset, String>>,
    normal_chains: &'a NormalChains,
    fallback: Option<&'a PreparedRenderAssets>,
}

impl<'a> MaterialAssetView<'a> {
    pub(crate) fn from_scene(assets: &'a PreparedRenderAssets) -> Self {
        Self {
            models: &assets.models,
            textures: &assets.textures,
            material_assets: &assets.material_assets,
            shader_assets: &assets.shader_assets,
            normal_chains: &assets.normal_chains,
            fallback: None,
        }
    }

    pub(crate) fn from_prefab(
        assets: &'a PreparedMaterialAssets,
        fallback: Option<&'a PreparedRenderAssets>,
    ) -> Self {
        Self {
            models: &assets.models,
            textures: &assets.textures,
            material_assets: &assets.material_assets,
            shader_assets: &assets.shader_assets,
            normal_chains: &assets.normal_chains,
            fallback,
        }
    }

    fn normal_chain(
        &self,
        model_path: &str,
        source: &MaterialTextureSource,
    ) -> Option<NormalMipChain> {
        self.normal_chains.take(model_path, source).or_else(|| {
            self.fallback
                .and_then(|assets| assets.normal_chains.take(model_path, source))
        })
    }

    fn model(&self, path: &str) -> Option<&'a Model> {
        self.models
            .get(path)
            .or_else(|| self.fallback.and_then(|assets| assets.models.get(path)))
    }

    fn texture(&self, path: &str) -> Option<&'a TextureData> {
        self.textures
            .get(path)
            .or_else(|| self.fallback.and_then(|assets| assets.textures.get(path)))
    }

    fn material_asset(&self, path: &str) -> Option<&'a Result<MaterialAsset, String>> {
        self.material_assets.get(path).or_else(|| {
            self.fallback
                .and_then(|assets| assets.material_assets.get(path))
        })
    }

    fn shader_asset(&self, path: &str) -> Option<&'a Result<ShaderAsset, String>> {
        self.shader_assets.get(path).or_else(|| {
            self.fallback
                .and_then(|assets| assets.shader_assets.get(path))
        })
    }
}

/// Эмиттер частиц объекта: параметры сцены и путь текстуры, уже загруженной в `textures`.
pub(crate) struct ParticleSource {
    pub emitter: ParticleEmitterComponent,
    pub texture: Option<String>,
}

/// Быстрые префабы сцены: шаблоны для регистрации в скриптах и лимиты создания.
#[derive(Default)]
pub(crate) struct PreparedPrefabs {
    pub templates: BTreeMap<String, Arc<PrefabTemplate>>,
    pub catalog: PrefabCatalog,
}

pub(crate) struct PreparedScene {
    pub world: World,
    pub sound_events: SoundEventCatalog,
    pub name: String,
    pub sources: BTreeMap<String, String>,
    pub render_assets: PreparedRenderAssets,
    pub physics_shapes: ShapeCache,
    /// Навигационная сетка; `None`, если сцена её не использует или файл непригоден.
    pub navigation: Option<Arc<NavMap>>,
    pub prefabs: PreparedPrefabs,
    /// Документы `.rveui` сцены и быстрых префабов с их ассетами.
    pub ui: PreparedUi,
    /// Хэш раскрытого документа сцены без рельефа; для сети — [`Self::network_scene_hash`].
    scene_hash: [u8; 32],
}

impl PreparedScene {
    /// Хэш сцены вместе с рельефом физики для проверки совместимости клиента и сервера.
    /// Считается по запросу: одиночная игра не хеширует высоты.
    #[cfg(test)]
    pub(crate) fn network_scene_hash(&self) -> Result<[u8; 32], String> {
        self.network_scene_hash_until(&|| false)
    }
    pub(crate) fn network_scene_hash_until(
        &self,
        stop: &dyn Fn() -> bool,
    ) -> Result<[u8; 32], String> {
        if self
            .render_assets
            .terrains
            .values()
            .all(|t| !matches!(t.terrain, Ground::Streaming(_)))
        {
            let terrain = engine_physics::streamed_terrain_digest(
                &self.world,
                &self.physics_shapes,
                |path, c| {
                    let Ground::Server(initial) = &self.render_assets.terrains.get(path)?.terrain
                    else {
                        return None;
                    };
                    initial.source.field(c)
                },
                stop,
            )?;
            return Ok(engine_network::replication::scene_hash_with_terrain(
                self.scene_hash,
                terrain,
            ));
        }
        let mut indices = Default::default();
        let terrain = engine_physics::terrain_digest_with(
            &self.world,
            &self.physics_shapes,
            |path, coord| {
                let Some(Ground::Streaming(initial)) =
                    self.render_assets.terrains.get(path).map(|t| &t.terrain)
                else {
                    return Err(engine_physics::PhysicsSceneError::MissingTerrain(
                        path.to_owned(),
                    ));
                };
                initial.network_shape(coord, &mut indices)
            },
        )
        .map_err(|error| error.to_string())?;
        Ok(engine_network::replication::scene_hash_with_terrain(
            self.scene_hash,
            terrain,
        ))
    }

    /// Геометрия моделей для коллайдеров мешей. Её используют и построение физики сцены, и
    /// вставка тел spawn-объектов, поэтому строится она один раз.
    pub(crate) fn physics_geometry(&self) -> Vec<ModelGeometry> {
        self.render_assets
            .models
            .iter()
            .map(|(path, model)| model_geometry(path, model))
            .collect()
    }

    pub(crate) fn build_physics(
        &self,
        geometry: &[ModelGeometry],
        settings: &PhysicsSettings,
    ) -> Result<(StepDriver, PhysicsSceneSync), String> {
        let mut desc = PhysicsSceneDesc::from_world(
            &self.world,
            geometry,
            Vec3::from_array(settings.gravity),
            settings.fixed_hz,
            settings.max_substeps as usize,
        )
        .map_err(|error| error.to_string())?;
        desc.collision_matrix = settings.collision_matrix.masks;
        desc.build_with_terrains(&self.world, &mut self.physics_shapes.clone())
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
fn load_scene(
    resources: &ResourceHandle,
    assets: &Assets,
    scene_path: &str,
    graphical: bool,
) -> Result<PreparedScene, String> {
    load_scene_with_physics(
        resources,
        assets,
        scene_path,
        graphical,
        &PhysicsSettings::default(),
    )
}

#[cfg(test)]
pub(crate) fn load_scene_with_physics(
    resources: &ResourceHandle,
    assets: &Assets,
    scene_path: &str,
    graphical: bool,
    physics: &PhysicsSettings,
) -> Result<PreparedScene, String> {
    load_scene_interruptible(resources, assets, scene_path, graphical, physics, &|| false)
        .map_err(load_error_text)
}

/// Текст ошибки для вызовов без прерывания: их `interrupted` всегда ложный.
pub(crate) fn load_error_text(error: LoadError) -> String {
    match error {
        LoadError::Interrupted => "подготовка сцены прервана".to_owned(),
        LoadError::Failed(message) => message,
    }
}

/// Синхронная CPU-фаза загрузки сцены с точками отмены между крупными операциями.
pub(crate) fn load_scene_interruptible(
    resources: &ResourceHandle,
    assets: &Assets,
    scene_path: &str,
    graphical: bool,
    physics: &PhysicsSettings,
    interrupted: &dyn Fn() -> bool,
) -> Result<PreparedScene, LoadError> {
    check_scene_interrupted(interrupted)?;
    let contents = classify_scene_load(read_utf8(resources, scene_path), interrupted)?;
    let document = classify_scene_load(
        SceneDocument::parse(scene_path, &contents).map_err(|error| error.to_string()),
        interrupted,
    )?;
    check_scene_interrupted(interrupted)?;
    let expansion = classify_scene_load(
        expand(&document, &mut |path| load_prefab(resources, path))
            .map_err(|error| error.to_string()),
        interrupted,
    )?;
    check_scene_interrupted(interrupted)?;
    let instanced = expansion.prefabs;
    let mut expanded = expansion.document;
    let scene_hash = engine_network::replication::scene_hash(&expanded);
    let prefabs = classify_scene_load(
        load_fast_prefabs(resources, &mut expanded, &instanced),
        interrupted,
    )?;
    let templates = prefabs
        .templates
        .iter()
        .map(|(path, template)| (path.as_str(), template.as_ref()));
    for warning in precision_warnings(&expanded, templates, &instanced) {
        log::warn!("[scene] {warning}");
    }
    check_scene_interrupted(interrupted)?;
    let ui = classify_scene_load(
        load_ui(
            resources,
            assets,
            expanded.assets.iter().map(|asset| &asset.path),
        ),
        interrupted,
    )?;
    check_scene_interrupted(interrupted)?;
    let mut world = classify_scene_load(
        World::from_document(&expanded).map_err(|error| error.to_string()),
        interrupted,
    )?;
    let mut sound_events = SoundEventCatalog::default();
    for path in world.asset_paths() {
        let path = path.as_str();
        if !Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rvesound"))
        {
            continue;
        }
        check_scene_interrupted(interrupted)?;
        let source = classify_scene_load(read_utf8(resources, &format!("/{path}")), interrupted)?;
        classify_scene_load(sound_events.parse_and_insert(path, &source), interrupted)?;
    }
    let mut mix_paths = world
        .asset_paths()
        .iter()
        .filter(|path| {
            Path::new(path.as_str())
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(MIX_SNAPSHOT_EXTENSION))
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    for (_, event) in sound_events.iter() {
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
        check_scene_interrupted(interrupted)?;
        let label = format!("/{}", path.as_str());
        let source = match read_utf8(resources, &label) {
            Ok(source) => source,
            Err(_) if interrupted() => return Err(LoadError::Interrupted),
            Err(error) => {
                let message = format!("{label}: {error}");
                log::warn!("{message}");
                sound_events.insert_mix_failure(path.as_str(), message);
                continue;
            }
        };
        check_scene_interrupted(interrupted)?;
        if let Err(error) = sound_events.parse_mix_and_insert(path.as_str(), &source) {
            log::warn!("{error}");
            sound_events.insert_mix_failure(path.as_str(), error);
        }
    }
    classify_scene_load(
        world
            .resolve_physics_materials(&mut |path: &VirtualPath| {
                read_utf8(resources, &format!("/{}", path.as_str()))
            })
            .map_err(|error| error.to_string()),
        interrupted,
    )?;
    let mut prepared = prepare_scene_with_loaders_interruptible(
        resources,
        assets,
        scene_path,
        world,
        prefabs,
        scene_hash,
        graphical,
        physics,
        interrupted,
        &mut |path: &str| assets.load_model(path).map_err(|error| error.to_string()),
        &mut |path: &str| assets.load_texture(path).map_err(|error| error.to_string()),
    )?;
    prepared.sound_events = sound_events;
    check_scene_interrupted(interrupted)?;
    prepared.navigation = load_navigation(resources, scene_path, &prepared);
    check_scene_interrupted(interrupted)?;
    prepared.render_assets.ui_images = ui.images.clone();
    prepared.ui = ui;
    Ok(prepared)
}

fn check_scene_interrupted(interrupted: &dyn Fn() -> bool) -> Result<(), LoadError> {
    if interrupted() {
        Err(LoadError::Interrupted)
    } else {
        Ok(())
    }
}

fn classify_scene_load<T>(
    result: Result<T, String>,
    interrupted: &dyn Fn() -> bool,
) -> Result<T, LoadError> {
    match result {
        Ok(value) => {
            check_scene_interrupted(interrupted)?;
            Ok(value)
        }
        Err(_) if interrupted() => Err(LoadError::Interrupted),
        Err(error) => Err(LoadError::Failed(error)),
    }
}

/// Раскрывает каждый `.rveprefab` из `[[assets]]` сцены в шаблон для spawn. Ассеты шаблонов
/// добавляются в список ассетов сцены: звук и сборка видят их так же, как ассеты сцены.
///
/// Префаб с камерой, светом или окружением не регистрируется для spawn, но это не ошибка
/// загрузки: он может быть экземпляром сцены. Если такой префаб объявлен только в `[[assets]]`,
/// пишется один Warn. Ошибки чтения и разбора шаблона остаются ошибками загрузки.
fn load_fast_prefabs(
    resources: &ResourceHandle,
    document: &mut SceneDocument,
    instanced: &[VirtualPath],
) -> Result<PreparedPrefabs, String> {
    let fast = document
        .assets
        .iter()
        .filter(|asset| is_prefab_path(&asset.path))
        .map(|asset| (asset.path.clone(), asset.max_instances))
        .collect::<Vec<_>>();
    let mut prefabs = PreparedPrefabs::default();
    for (path, max_instances) in fast {
        let template = load_prefab_template(resources, &path)?;
        if let Err(error) = template.check_spawnable() {
            if !instanced.contains(&path) {
                log::warn!(
                    "префаб {} объявлен в [[assets]], не используется экземплярами и не может быть заспавнен: {error}",
                    path.as_str()
                );
            }
            continue;
        }
        for asset in template.assets() {
            if !document.assets.iter().any(|known| known.path == asset.path) {
                document.assets.push(asset.clone());
            }
        }
        prefabs.catalog.insert(
            path.as_str(),
            PrefabSpec {
                kind: PrefabKind::Fast,
                max_instances,
            },
        );
        prefabs
            .templates
            .insert(path.as_str().to_owned(), Arc::new(template));
    }
    Ok(prefabs)
}

fn is_prefab_path(path: &VirtualPath) -> bool {
    Path::new(path.as_str())
        .extension()
        .is_some_and(|extension| extension == PREFAB_EXTENSION)
}

/// Префаб читается через тот же `ResourceHandle`, что и сцена, поэтому dev и release
/// загружают его одинаково.
fn load_prefab(
    resources: &ResourceHandle,
    path: &VirtualPath,
) -> Result<SceneDocument, SceneError> {
    let label = format!("/{}", path.as_str());
    let text = read_utf8(resources, &label).map_err(|message| SceneError {
        source: label.clone(),
        object_id: None,
        message,
    })?;
    SceneDocument::parse_prefab(label, &text)
}

/// Ресурсы объектов сцены и шаблонов префабов, собранные за один проход. Модели и текстуры
/// общие: объект сцены и префаб с одним FBX загружают его один раз.
#[derive(Default)]
struct RenderAssetSet {
    graphical: bool,
    cooked: Cooked,
    models: HashMap<String, Model>,
    textures: HashMap<String, TextureData>,
    material_paths: BTreeSet<String>,
    material_assets: HashMap<String, Result<MaterialAsset, String>>,
    shader_assets: HashMap<String, Result<ShaderAsset, String>>,
    environments: HashMap<String, Arc<EnvironmentSource>>,
    clips: HashMap<String, Arc<Vec<ModelAnimation>>>,
    lite_paths: BTreeSet<String>,
    /// Normal-текстуры переопределений материала объектов (кандидаты для mip-цепочек).
    normal_scene_paths: BTreeSet<String>,
}

/// Компоненты объекта, из которых готовятся его ресурсы. Одинаковы для объекта мира и для
/// объекта шаблона префаба.
struct ObjectParts<'a> {
    environment: Option<&'a EnvironmentComponent>,
    mesh_renderer: Option<&'a MeshRenderer>,
    lod_group: Option<&'a LodGroup>,
    animator: Option<&'a AnimatorComponent>,
    lite_scripts: &'a [LiteScript],
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn prepare_scene_with_model_loader(
    resources: &ResourceHandle,
    assets: &Assets,
    scene_path: &str,
    world: World,
    prefabs: PreparedPrefabs,
    scene_hash: [u8; 32],
    graphical: bool,
    load_model: impl FnMut(&str) -> Result<Model, String>,
) -> Result<PreparedScene, String> {
    prepare_scene_with_loaders_interruptible(
        resources,
        assets,
        scene_path,
        world,
        prefabs,
        scene_hash,
        graphical,
        &engine_project::PhysicsSettings::default(),
        &|| false,
        load_model,
        |path: &str| assets.load_texture(path).map_err(|error| error.to_string()),
    )
    .map_err(load_error_text)
}

#[allow(clippy::too_many_arguments)]
fn prepare_scene_with_loaders_interruptible(
    resources: &ResourceHandle,
    assets: &Assets,
    scene_path: &str,
    mut world: World,
    prefabs: PreparedPrefabs,
    scene_hash: [u8; 32],
    graphical: bool,
    physics: &PhysicsSettings,
    interrupted: &dyn Fn() -> bool,
    mut load_model: impl FnMut(&str) -> Result<Model, String>,
    mut load_texture: impl FnMut(&str) -> Result<TextureData, String>,
) -> Result<PreparedScene, LoadError> {
    check_scene_interrupted(interrupted)?;
    // Пути файлов камер собираются до изменения мира; каждый файл читается один раз.
    let cameras = world
        .objects()
        .iter()
        .filter_map(|object| {
            let camera = object.camera.as_ref()?;
            Some((
                object.handle,
                camera
                    .settings
                    .as_ref()
                    .map(|path| path.as_str().to_owned()),
                camera
                    .post_process
                    .as_ref()
                    .map(|path| path.as_str().to_owned()),
            ))
        })
        .collect::<Vec<_>>();
    let mut loaded_settings = HashMap::<String, CameraSettings>::new();
    for path in cameras
        .iter()
        .filter_map(|(_, settings, _)| settings.as_ref())
    {
        check_scene_interrupted(interrupted)?;
        if !loaded_settings.contains_key(path) {
            let source = classify_scene_load(read_utf8(resources, path), interrupted)?;
            let settings = classify_scene_load(
                CameraSettings::parse(path, &source).map_err(|error| error.to_string()),
                interrupted,
            )?;
            loaded_settings.insert(path.clone(), settings);
        }
    }
    let mut loaded_post_process = HashMap::<String, PostProcessSettings>::new();
    for path in cameras.iter().filter_map(|(_, _, post)| post.as_ref()) {
        check_scene_interrupted(interrupted)?;
        if !loaded_post_process.contains_key(path) {
            let source = classify_scene_load(read_utf8(resources, path), interrupted)?;
            let settings = classify_scene_load(
                PostProcessSettings::parse(path, &source).map_err(|error| error.to_string()),
                interrupted,
            )?;
            loaded_post_process.insert(path.clone(), settings);
        }
    }
    for (handle, settings_path, _) in &cameras {
        if let Some(path) = settings_path {
            world
                .set_camera_asset_settings(*handle, loaded_settings[path])
                .map_err(|error| LoadError::Failed(error.to_string()))?;
        }
    }
    for (handle, _, post_path) in &cameras {
        // Файл постобработки побеждает; без него действует устаревший блок [color].
        let camera_settings = world.camera_settings(*handle).copied().unwrap_or_default();
        let post_file = post_path.as_ref().map(|path| &loaded_post_process[path]);
        world
            .set_post_process(*handle, resolve_post_process(&camera_settings, post_file))
            .map_err(|error| LoadError::Failed(error.to_string()))?;
    }

    let mut set = RenderAssetSet {
        graphical,
        ..Default::default()
    };
    let mut objects = Vec::new();
    let mut particles = Vec::new();
    let mut projectors = Vec::new();
    for object in world.objects() {
        check_scene_interrupted(interrupted)?;
        let parts = ObjectParts {
            environment: object.environment.as_ref(),
            mesh_renderer: object.mesh_renderer.as_ref(),
            lod_group: object.lod_group.as_ref(),
            animator: object.animator.as_ref(),
            lite_scripts: &object.lite_scripts,
        };
        if let Some(model) = set.add_object_interruptible(
            assets,
            scene_path,
            parts,
            &mut load_model,
            &mut load_texture,
            interrupted,
        )? {
            objects.push((object.handle, model));
        }
        if let Some(source) = set.add_particle_interruptible(
            scene_path,
            object.particle_emitter.as_ref(),
            &mut load_texture,
            interrupted,
        )? {
            particles.push((object.handle, source));
        }
        if let Some(image) = set.add_projector_interruptible(
            scene_path,
            object.projector.as_ref(),
            &mut load_texture,
            interrupted,
        )? {
            projectors.push((object.handle, image));
        }
    }
    let ribbons = world
        .objects()
        .iter()
        .filter_map(|object| {
            let paths = ribbon_paths(object.spline_mesh.as_ref(), object.trail_renderer.as_ref());
            Some((object.handle, paths?))
        })
        .collect();
    let mut prefab_objects = BTreeMap::new();
    let mut prefab_particles = BTreeMap::new();
    let mut prefab_projectors = BTreeMap::new();
    let mut prefab_ribbons = BTreeMap::new();
    for (path, template) in &prefabs.templates {
        let mut levels = Vec::with_capacity(template.objects().len());
        let mut emitters = Vec::with_capacity(template.objects().len());
        let mut images = Vec::new();
        for (index, object) in template.objects().iter().enumerate() {
            check_scene_interrupted(interrupted)?;
            let parts = ObjectParts {
                environment: object.environment.as_ref(),
                mesh_renderer: object.mesh_renderer.as_ref(),
                lod_group: object.lod_group.as_ref(),
                animator: object.animator.as_ref(),
                lite_scripts: &object.lite_scripts,
            };
            levels.push(set.add_object_interruptible(
                assets,
                scene_path,
                parts,
                &mut load_model,
                &mut load_texture,
                interrupted,
            )?);
            emitters.push(set.add_particle_interruptible(
                scene_path,
                object.particle_emitter.as_ref(),
                &mut load_texture,
                interrupted,
            )?);
            if let Some(image) = set.add_projector_interruptible(
                scene_path,
                object.projector.as_ref(),
                &mut load_texture,
                interrupted,
            )? {
                images.push((index, image));
            }
        }
        prefab_objects.insert(path.clone(), levels);
        prefab_particles.insert(path.clone(), emitters);
        prefab_projectors.insert(path.clone(), images);
        let ribbons = template_ribbon_paths(template);
        if !ribbons.is_empty() {
            prefab_ribbons.insert(path.clone(), ribbons);
        }
    }

    // Все объявленные `.rvemat` готовятся, а не только слоты: скрипт назначает их через set_material.
    for path in world.asset_paths() {
        if path.as_str().to_ascii_lowercase().ends_with(".rvemat") {
            set.material_paths.insert(path.as_str().to_owned());
        }
    }
    set.load_surface_assets_interruptible(
        assets,
        resources,
        scene_path,
        interrupted,
        &mut load_texture,
    )?;
    let mut decals = Vec::new();
    if graphical {
        for object in world.objects() {
            if let Some(decal) = &object.decal {
                check_scene_interrupted(interrupted)?;
                decals.push((
                    object.handle,
                    set.decal_source(&object.id, decal)
                        .map_err(LoadError::Failed)?,
                ));
            }
        }
    }
    let mut prefab_decals = BTreeMap::new();
    for (path, template) in &prefabs.templates {
        check_scene_interrupted(interrupted)?;
        prefab_decals.insert(
            path.clone(),
            set.template_decals(template).map_err(LoadError::Failed)?,
        );
    }
    let mut terrains = prepare_terrain_assets(
        resources,
        &mut world,
        &mut set,
        &mut load_model,
        &mut load_texture,
        interrupted,
        graphical,
        physics,
    )?;
    check_scene_interrupted(interrupted)?;
    set.normal_scene_paths.retain(|path| {
        !set.cooked
            .scene
            .contains_key(&(path.clone(), LitMap::Normal))
    });
    let mut normal_chains = NormalChains::build(
        graphical,
        &set.models,
        &set.textures,
        &set.normal_scene_paths,
        interrupted,
    )
    .ok_or(LoadError::Interrupted)?;
    check_scene_interrupted(interrupted)?;

    normal_chains.cooked = set.cooked;

    let RenderAssetSet {
        graphical: _,
        cooked: _,
        models,
        textures,
        material_assets,
        shader_assets,
        environments,
        clips,
        lite_paths,
        material_paths: _,
        normal_scene_paths: _,
    } = set;
    let mut sources = BTreeMap::new();
    for path in lite_paths {
        check_scene_interrupted(interrupted)?;
        sources.insert(
            path.clone(),
            classify_scene_load(read_utf8(resources, &path), interrupted)?,
        );
    }

    let mut physics_shapes = ShapeCache::default();
    for (path, terrain) in &mut terrains {
        check_scene_interrupted(interrupted)?;
        if !world.objects().iter().any(|object| {
            object
                .terrain
                .as_ref()
                .is_some_and(|component| component.collides && component.terrain.as_str() == path)
        }) {
            continue;
        }
        match &mut terrain.terrain {
            Ground::Full(full) => physics_shapes
                .insert_terrain(path, full)
                .map_err(|error| LoadError::Failed(error.to_string()))?,
            Ground::Server(initial) => {
                physics_shapes.insert_terrain_index(path, initial.source.index.clone());
                physics_shapes.set_streamed_chunks(path, std::mem::take(&mut initial.shapes));
            }
            Ground::Streaming(initial) => {
                if let Some(far) = &initial.far {
                    physics_shapes.insert_streamed_terrain(path, far);
                } else {
                    physics_shapes.insert_regional_terrain(path, &initial.source.desc);
                }
                physics_shapes.set_streamed_chunks(path, std::mem::take(&mut initial.shapes));
            }
        }
    }

    Ok(PreparedScene {
        physics_shapes,
        navigation: None,
        world,
        sound_events: SoundEventCatalog::default(),
        name: scene_path.to_owned(),
        sources,
        ui: PreparedUi::default(),
        scene_hash,
        render_assets: PreparedRenderAssets {
            screen_shaders: BTreeMap::new(),
            color_luts: BTreeMap::new(),
            terrains,
            models,
            textures,
            material_assets,
            shader_assets,
            environments,
            clips,
            objects,
            prefabs: prefab_objects,
            particles,
            prefab_particles,
            decals,
            prefab_decals,
            projectors,
            prefab_projectors,
            ribbons,
            prefab_ribbons,
            ui_images: BTreeMap::new(),
            normal_chains,
        },
        prefabs,
    })
}

fn check_navigation_hash(resources: &ResourceHandle) -> bool {
    *resources.source_mode() != SourceMode::Registry
}

/// Открывает `.rvenav` рядом со сценой: малую сетку читает целиком, плитки большой подгружаются по
/// запросам. Непригодная сетка не мешает загрузке: в лог идёт
/// предупреждение, а запросы пути возвращают ошибку. Хеш входов сверяется только с исходными
/// файлами проекта; в релизной сборке его гарантирует `rve-build`.
fn load_navigation(
    resources: &ResourceHandle,
    scene_path: &str,
    prepared: &PreparedScene,
) -> Option<Arc<NavMap>> {
    prepared.world.navigation()?;
    let sidecar = engine_nav_scene::sidecar_path(Path::new(scene_path))?;
    let sidecar = sidecar.to_string_lossy();
    let load = || -> Result<NavMap, String> {
        let expected = if !check_navigation_hash(resources) {
            None
        } else {
            let assets = &prepared.render_assets;
            let models = engine_nav_scene::collider_models(&prepared.world)
                .iter()
                .filter_map(|path| Some(model_geometry(path, assets.models.get(path)?)))
                .collect::<Vec<_>>();
            let hash = engine_nav_scene::input_hash_with_digests(
                engine_nav_scene::NavInputs {
                    world: &prepared.world,
                    models: &models,
                    terrain: &|path| match &assets.terrains.get(path)?.terrain {
                        Ground::Full(full) => Some(full),
                        Ground::Streaming(_) | Ground::Server(_) => None,
                    },
                },
                &|path| match &assets.terrains.get(path)?.terrain {
                    Ground::Streaming(initial) => initial.nav,
                    Ground::Server(initial) => Some(initial.source.nav),
                    Ground::Full(_) => None,
                },
            )
            .map_err(|error| error.to_string())?;
            Some(hash)
        };
        engine_nav_scene::open_resource(resources, &sidecar, expected)
            .map_err(|error| error.to_string())
    };
    match load() {
        Ok(map) => Some(Arc::new(map)),
        Err(error) => {
            log::warn!(
                "[navigation] {sidecar}: {error}; bake the scene in the editor to use path queries"
            );
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_terrain_assets(
    resources: &ResourceHandle,
    world: &mut World,
    set: &mut RenderAssetSet,
    load_model: &mut impl FnMut(&str) -> Result<Model, String>,
    load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    interrupted: &dyn Fn() -> bool,
    graphical: bool,
    physics: &PhysicsSettings,
) -> Result<BTreeMap<String, PreparedTerrain>, LoadError> {
    let mut manifests = BTreeMap::new();
    for object in world.objects() {
        if let Some(component) = &object.terrain {
            manifests
                .entry(component.terrain.as_str().to_owned())
                .or_insert_with(|| component.terrain.clone());
        }
    }

    // Headless validates each terrain PNG once per scene, without retaining its pixels.
    let mut headless_sizes = HashMap::new();
    let mut prepared = BTreeMap::new();
    let resource_count = manifests.len();
    // Preflight the *whole* scene before opening any terrain texture or chunk.
    let mut eager_chunks = 0usize;
    let mut descriptions = Vec::with_capacity(resource_count);
    for (path, manifest_path) in manifests {
        check_scene_interrupted(interrupted)?;
        let label = format!("/{}", manifest_path.as_str());
        let stem = TerrainDesc::manifest_stem(&manifest_path)
            .map_err(|_| LoadError::Failed(format!("{label}: invalid terrain manifest path")))?;
        let journal_path = format!("{stem}.chunks/.save-journal");
        match resources
            .stat(format!("/{journal_path}"))
            .and_then(|request| request.wait())
        {
            Ok(_) => {
                return Err(LoadError::Failed(format!(
                    "{label}: незавершённое сохранение тирейна, откройте проект в редакторе"
                )));
            }
            Err(error) if error.kind() == ResourceErrorKind::NotFound => {}
            Err(error) => {
                return Err(LoadError::Failed(format!("/{journal_path}: {error}")));
            }
        }

        let source = read_utf8(resources, &label).map_err(LoadError::Failed)?;
        let desc = TerrainDesc::from_toml(&source)
            .map_err(|error| LoadError::Failed(format!("{label}: {error}")))?;
        if !graphical {
            eager_chunks += desc.chunks.len();
        } else if desc.chunks.len() > engine_terrain::MAX_FAR_CHUNKS {
            let legacy = TerrainDesc::far_path(&manifest_path)
                .map_err(|e| LoadError::Failed(format!("{label}: {e}")))?;
            if world.asset_paths().contains(&legacy) {
                return Err(LoadError::Failed(format!(
                    "{label}: remove the explicit /{legacy} dependency and save RVTF v2 regions in the editor"
                )));
            }
        }
        descriptions.push((path, manifest_path, label, desc));
    }
    let mut server = None;
    if !graphical {
        let counts = descriptions
            .iter()
            .map(|(path, _, _, desc)| (path.as_str(), desc.chunks.len()))
            .collect::<BTreeMap<_, _>>();
        let mut bodies = 0usize;
        for object in world.objects() {
            let Some(component) = &object.terrain else {
                continue;
            };
            if !component.collides || world.active_in_hierarchy(object.handle) != Some(true) {
                continue;
            }
            match engine_physics::object_world_transform(world, object.handle) {
                Ok(_) => bodies += counts[component.terrain.as_str()],
                Err(engine_physics::PhysicsSceneError::OutsideWorld(_)) => continue,
                Err(error) => return Err(LoadError::Failed(error.to_string())),
            }
        }
        if eager_chunks > MAX_EAGER_CHUNKS || bodies > engine_physics::MAX_TERRAIN_BODIES {
            let geometry = set
                .models
                .iter()
                .map(|(path, model)| model_geometry(path, model))
                .collect::<Vec<_>>();
            let mut initial = PhysicsSceneDesc::from_world(
                world,
                &geometry,
                Vec3::from_array(physics.gravity),
                physics.fixed_hz,
                physics.max_substeps as usize,
            )
            .map_err(|e| LoadError::Failed(e.to_string()))?;
            initial.collision_matrix = physics.collision_matrix.masks;
            server = Some(crate::server_terrain::Startup::new(initial));
        }
    }
    for (path, manifest_path, label, desc) in descriptions {
        check_scene_interrupted(interrupted)?;
        let prepared_maps = if graphical {
            set.cooked.terrain(
                &Assets::with_resources(resources.clone()),
                &path,
                &desc,
                load_texture,
                interrupted,
            )?
        } else {
            None
        };
        let layer_maps = if let Some(maps) = prepared_maps {
            maps
        } else {
            let layer_paths = desc
                .layers
                .iter()
                .flat_map(|layer| {
                    [
                        Some(layer.albedo.as_str()),
                        layer.normal.as_deref(),
                        layer.height.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                })
                .collect::<BTreeSet<_>>();
            let mut size = [0; 2];
            for texture_path in layer_paths {
                check_scene_interrupted(interrupted)?;
                let [w, h] = if let Some(texture) = set.textures.get(texture_path) {
                    [texture.width, texture.height]
                } else if let Some(&dimensions) = headless_sizes.get(texture_path) {
                    dimensions
                } else {
                    let texture = classify_scene_load(
                        load_texture(texture_path).map_err(|e| format!("{texture_path}: {e}")),
                        interrupted,
                    )?;
                    let dimensions = [texture.width, texture.height];
                    if graphical {
                        set.textures.insert(texture_path.to_owned(), texture);
                    } else {
                        headless_sizes.insert(texture_path.to_owned(), dimensions);
                    }
                    dimensions
                };
                size = [size[0].max(w), size[1].max(h)];
                if graphical {
                    engine_assets::lit::terrain_map_bytes(size, desc.layers.len(), [false; 3])
                        .map_err(|e| LoadError::Failed(format!("{label}: {e}")))?;
                }
            }

            if !graphical {
                TerrainLayerMaps {
                    size,
                    layers: Vec::new(),
                    warnings: Vec::new(),
                }
            } else {
                let image = |texture_path: &str| -> Result<TerrainImage<'_>, LoadError> {
                    let texture = set.textures.get(texture_path).ok_or_else(|| {
                        LoadError::Failed(format!(
                            "{label}: terrain texture {texture_path} was not loaded"
                        ))
                    })?;
                    Ok(TerrainImage {
                        size: [texture.width, texture.height],
                        rgba: &texture.rgba,
                    })
                };
                let layers = desc
                    .layers
                    .iter()
                    .map(|layer| {
                        Ok(TerrainLayerImages {
                            albedo: image(&layer.albedo)?,
                            normal: layer.normal.as_deref().map(image).transpose()?,
                            height: layer.height.as_deref().map(image).transpose()?,
                        })
                    })
                    .collect::<Result<Vec<_>, LoadError>>()?;
                terrain_layer_maps(&layers)
                    .map_err(|error| LoadError::Failed(format!("{label}: {error}")))?
            }
        };
        check_scene_interrupted(interrupted)?;
        for warning in &layer_maps.warnings {
            log::warn!("[terrain] {label}: {warning}");
        }
        let (disabled_foliage, billboards) = if graphical && !desc.chunks.is_empty() {
            foliage::prepare(
                resources,
                &desc,
                &mut |ty, error| {
                    log::warn!(
                        "[terrain] {label}: foliage type {} ({}): {error}; skipped",
                        ty.id,
                        ty.name
                    )
                },
                set,
                load_model,
                load_texture,
                interrupted,
            )?
        } else {
            Default::default()
        };
        let terrain = if let Some(server) = &mut server {
            Ground::Server(server.prepare(resources, manifest_path, desc, world, interrupted)?)
        } else if graphical && !desc.chunks.is_empty() {
            let frame = world.build_frame().0;
            let components = world
                .objects()
                .iter()
                .filter_map(|o| o.terrain.as_ref())
                .filter(|t| t.terrain.as_str() == path)
                .collect::<Vec<_>>();
            if desc.chunks.len() > engine_terrain::MAX_FAR_CHUNKS {
                let lod = desc
                    .render
                    .clone()
                    .unwrap_or_default()
                    .resolve(desc.cell_size)
                    .lod_base_distance;
                let mut extra_draws = 0;
                let mut billboards = false;
                let mut enabled = false;
                for ty in &desc.foliage_types {
                    if ty.kind.is_none() || ty.density == 0. || disabled_foliage.contains(&ty.id) {
                        continue;
                    }
                    enabled = true;
                    if let Some(model) = ty
                        .model
                        .as_deref()
                        .and_then(|p| set.models.get(p.trim_start_matches('/')))
                    {
                        extra_draws += model.meshes.len();
                        if ty.has_billboards() {
                            billboards = true;
                            extra_draws += model.meshes.len() + 1;
                        }
                    }
                }
                engine_render::TerrainHierarchyBudget::for_scene(resource_count, components.len())
                    .preflight(desc.chunks.len(), lod, layer_maps.size, desc.layers.len(), enabled.then_some((extra_draws, billboards)))
                    .map_err(|e| LoadError::Failed(format!("{label}: RVTF v2: {e}; reduce terrain placements or material and foliage costs")))?;
            }
            let collides = components.iter().any(|t| t.collides);
            let moving = if collides {
                let geometry = set
                    .models
                    .iter()
                    .map(|(path, model)| model_geometry(path, model))
                    .collect::<Vec<_>>();
                let mut bodies = PhysicsSceneDesc::from_world(world, &geometry, Vec3::ZERO, 60, 1)
                    .map_err(|e| LoadError::Failed(e.to_string()))?;
                bodies.collision_matrix = physics.collision_matrix.masks;
                let mut moving = Vec::new();
                for t in frame.terrains.iter().filter(|t| {
                    t.path.as_str() == path
                        && world
                            .object(t.object)
                            .and_then(|o| o.terrain.as_ref())
                            .is_some_and(|c| c.collides)
                }) {
                    let origin = glam::DVec3::from_array(t.position.to_meters());
                    for mut body in bodies.terrain_demand_for_layer(Some(u32::from(t.layer))) {
                        let bounds = &mut body.bounds;
                        bounds.min = (bounds.min.map(f64::next_down).map(f64::next_down) - origin)
                            .map(f64::next_down);
                        bounds.max = (bounds.max.map(f64::next_up).map(f64::next_up) - origin)
                            .map(f64::next_up);
                        moving.push(body);
                    }
                }
                moving
            } else {
                Vec::new()
            };
            let instances = || frame.terrains.iter().filter(|t| t.path.as_str() == path);
            let camera = frame.world_camera.position;
            let start = crate::terrain_stream::Start {
                cameras: instances()
                    .map(|t| crate::terrain_stream::camera_in_terrain(camera, t.position))
                    .collect(),
                // Bounds above are already local to each colliding placement.
                origins: vec![[0.; 3]],
                distances: components.iter().map(|t| t.stream_distance).collect(),
                moving: &moving,
                collides,
                disabled: &disabled_foliage,
                far: f64::from(frame.camera.far),
                maps: &layer_maps,
                resources: resource_count,
                nav: world.navigation().is_some() && check_navigation_hash(resources),
            };
            Ground::Streaming(Box::new(crate::terrain_stream::Initial::load(
                resources,
                &manifest_path,
                desc,
                start,
                interrupted,
            )?))
        } else {
            let mut chunks = Vec::with_capacity(desc.chunks.len());
            for &coord in &desc.chunks {
                check_scene_interrupted(interrupted)?;
                let chunk_path = TerrainDesc::chunk_path(&manifest_path, coord)
                    .map_err(|error| LoadError::Failed(format!("{label}: {error}")))?;
                let chunk_label = format!("/{}", chunk_path.as_str());
                let bytes = resources
                    .read_all(&chunk_label)
                    .map_err(|error| LoadError::Failed(format!("{chunk_label}: {error}")))?
                    .wait()
                    .map_err(|error| LoadError::Failed(format!("{chunk_label}: {error}")))?;
                let chunk = TerrainChunk::decode(&bytes, coord)
                    .map_err(|error| LoadError::Failed(format!("{chunk_label}: {error}")))?;
                chunks.push(chunk);
            }
            let terrain = Terrain::from_parts(desc, chunks)
                .map_err(|error| LoadError::Failed(format!("{label}: {error}")))?;

            Ground::Full(Arc::new(terrain))
        };
        prepared.insert(
            path,
            PreparedTerrain {
                terrain,
                layer_maps,
                disabled_foliage,
                billboards,
            },
        );
    }
    Ok(prepared)
}

#[derive(Default)]
pub(crate) struct Cooked {
    checked: HashSet<String>,
    verified: HashSet<(String, [u8; 32])>,
    bytes: usize,
    entries: usize,
    scene: HashMap<(String, LitMap), [u8; 32]>,
    model: HashMap<(String, usize), [u8; 32]>,
    payloads: HashMap<[u8; 32], LitTexture>,
}
impl Cooked {
    #[cfg(test)]
    pub(crate) fn insert_test_model(&mut self, path: &str, index: usize, t: LitTexture) {
        let hash = [index as u8; 32];
        self.model.insert((path.to_owned(), index), hash);
        self.payloads.insert(hash, t);
    }

    pub(crate) fn get(
        &self,
        path: &str,
        source: &MaterialTextureSource,
        map: Option<LitMap>,
    ) -> Option<([u8; 32], &LitTexture)> {
        let map = map?;
        let id = match source {
            MaterialTextureSource::Model(_) => None,
            MaterialTextureSource::Cooked(i) => self.model.get(&(path.to_owned(), *i)),
            MaterialTextureSource::Scene(s) => self.scene.get(&(s.clone(), map)),
        }?;
        Some((*id, self.payloads.get(id)?))
    }

    fn terrain(
        &mut self,
        assets: &Assets,
        path: &str,
        desc: &TerrainDesc,
        load: &mut impl FnMut(&str) -> Result<TextureData, String>,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<TerrainLayerMaps>, LoadError> {
        use engine_scene_render::TerrainLayerMap;
        check_scene_interrupted(stop)?;
        let Some(table) = classify_scene_load(
            assets.lit_manifest(path, engine_assets::lit::MAX_LIT_ENTRIES - self.entries),
            stop,
        )?
        else {
            return Ok(None);
        };
        let invalid =
            || LoadError::Failed(format!("/{path}: terrain map table does not match layers"));
        let meta = table.terrain.ok_or_else(invalid)?;
        if !meta
            .layers
            .iter()
            .map(|(id, h, _)| (*id, *h))
            .eq(desc.layers.iter().map(|l| (l.id, l.height.is_some())))
        {
            return Err(invalid());
        }
        self.entries += table.entries.len();
        let mut records = table.entries.iter();
        let mut layers = Vec::new();
        for (layer, (_, has_height, mean)) in desc.layers.iter().zip(meta.layers) {
            let mut next = || {
                check_scene_interrupted(stop)?;
                let entry = records.next().ok_or_else(invalid)?;
                classify_scene_load(
                    self.verify(&table.owner, entry, |limit| {
                        assets.lit_payload(&table.owner, entry, limit)
                    })
                    .map_err(|e| format!("/{path} layer {} {:?}: {e}", layer.id, entry.map)),
                    stop,
                )?;
                let t = &self.payloads[&entry.hash];
                if [t.width(), t.height()] != meta.size {
                    return Err(invalid());
                }
                Ok(t.clone())
            };
            let cooked = engine_render::CookedLayer {
                albedo: next()?,
                normal: meta.bc5.then(&mut next).transpose()?,
                height: next()?,
                has_height,
                mean,
            };
            check_scene_interrupted(stop)?;
            layers.push(classify_scene_load(
                TerrainLayerMap::from_cooked(cooked, layer.normal.as_deref(), |source| {
                    load(source).map_err(|e| format!("/{path} {source}: {e}"))
                }),
                stop,
            )?);
        }
        Ok(Some(TerrainLayerMaps {
            size: meta.size,
            layers,
            warnings: vec![],
        }))
    }

    fn verify(
        &mut self,
        owner: &str,
        entry: &engine_assets::lit::Entry,
        read: impl FnOnce(usize) -> Result<LitTexture, String>,
    ) -> Result<(), String> {
        use engine_assets::lit::MAX_LIT_BYTES as MAX_BYTES;
        let key = (owner.to_owned(), entry.hash);
        let existing = self.payloads.get(&entry.hash);
        if existing.is_some_and(|t| t.map().vk_format() != entry.map.vk_format()) {
            return Err(format!("{owner}: incompatible {:?} Lit payload", entry.map));
        }
        if !self.verified.contains(&key) {
            let t = read(if existing.is_some() {
                MAX_BYTES
            } else {
                MAX_BYTES - self.bytes
            })?;
            if existing.is_none() {
                self.bytes += t.blocks().len();
                self.payloads.insert(entry.hash, t);
            }
            self.verified.insert(key);
        }
        Ok(())
    }

    fn read(
        &mut self,
        assets: &Assets,
        path: &str,
        stop: &dyn Fn() -> bool,
        model: bool,
    ) -> Result<Option<Model>, LoadError> {
        // An optional foliage type can fail after loading its model. Another type may
        // retry that same immutable table, without consuming the entry budget twice.
        let first = self.checked.insert(path.to_owned());
        if !first && !model {
            return Ok(None);
        }
        check_scene_interrupted(stop)?;
        let remaining = engine_assets::lit::MAX_LIT_ENTRIES - if first { self.entries } else { 0 };
        let Some(table) = classify_scene_load(assets.lit_manifest(path, remaining), stop)? else {
            return Ok(None);
        };
        if first {
            self.entries += table.entries.len();
        }
        let loaded = if model {
            Some(classify_scene_load(
                assets
                    .lit_model(path, &table.entries, stop)
                    .map_err(|e| e.to_string()),
                stop,
            )?)
        } else {
            None
        };
        for (i, entry) in table.entries.iter().enumerate() {
            check_scene_interrupted(stop)?;
            if !model && entry.part != 0 {
                return Err(LoadError::Failed(format!("{path}: invalid Lit scene slot")));
            }
            classify_scene_load(
                self.verify(&table.owner, entry, |limit| {
                    assets.lit_payload(&table.owner, entry, limit)
                }),
                stop,
            )?;
            if loaded.is_some() {
                self.model.insert((path.to_owned(), i), entry.hash);
            } else {
                self.scene.insert((path.to_owned(), entry.map), entry.hash);
            }
        }
        Ok(loaded)
    }
}

impl RenderAssetSet {
    fn covered(
        &mut self,
        assets: &Assets,
        path: &str,
        map: Option<LitMap>,
        stop: &dyn Fn() -> bool,
    ) -> Result<bool, LoadError> {
        if !self.graphical {
            return Ok(false);
        }
        let Some(map) = map else { return Ok(false) };
        self.cooked.read(assets, path, stop, false)?;
        Ok(self.cooked.scene.contains_key(&(path.to_owned(), map)))
    }

    /// Готовит ресурсы одного объекта: HDR-окружение, модели уровней LOD, текстуры материалов и
    /// Lua-исходники. Возвращает модель только для объекта с мешом.
    fn add_object_interruptible(
        &mut self,
        assets: &Assets,
        scene_path: &str,
        parts: ObjectParts<'_>,
        load_model: &mut impl FnMut(&str) -> Result<Model, String>,
        load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<Option<ObjectModel>, LoadError> {
        if interrupted() {
            return Err(LoadError::Interrupted);
        }
        if let Some(path) = parts
            .environment
            .and_then(|environment| environment.hdr.as_ref())
        {
            let key = path.as_str().to_owned();
            if let std::collections::hash_map::Entry::Vacant(entry) = self.environments.entry(key) {
                let image = assets
                    .load_hdr(entry.key())
                    .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?;
                entry.insert(Arc::new(EnvironmentSource::Equirect {
                    width: image.width,
                    height: image.height,
                    rgb: image.rgb,
                }));
            }
        }
        if let Some(animator) = parts.animator {
            for path in &animator.clips {
                if interrupted() {
                    return Err(LoadError::Interrupted);
                }
                if !self.clips.contains_key(path.as_str()) {
                    let animations = assets
                        .load_animations(&format!("/{}", path.as_str()))
                        .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?;
                    self.clips
                        .insert(path.as_str().to_owned(), Arc::new(animations));
                }
            }
        }
        let mut model_object = None;
        if let Some(mesh) = parts.mesh_renderer {
            let mut levels = vec![(
                mesh.model.as_str().to_owned(),
                mesh.texture.as_ref().map(|path| path.as_str().to_owned()),
            )];
            if let Some(group) = parts.lod_group {
                for level in &group.levels {
                    let model_path = VirtualPath::parse(&level.model)
                        .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?
                        .as_str()
                        .to_owned();
                    let texture_path = level
                        .texture
                        .as_deref()
                        .or_else(|| mesh.texture.as_ref().map(|path| path.as_str()));
                    let replacement_texture = texture_path
                        .map(|path| {
                            VirtualPath::parse(path)
                                .map(|path| path.as_str().to_owned())
                                .map_err(|error| {
                                    LoadError::Failed(format!("{scene_path}: {error}"))
                                })
                        })
                        .transpose()?;
                    levels.push((model_path, replacement_texture));
                }
            }
            let material = mesh.material.clone();
            if let Some(path) = material
                .as_ref()
                .and_then(|material| material.normal_texture.as_ref())
            {
                self.normal_scene_paths.insert(path.as_str().to_owned());
            }
            for path in mesh.materials.iter().flatten() {
                self.material_paths.insert(path.as_str().to_owned());
            }
            for (model_path, _) in &levels {
                if interrupted() {
                    return Err(LoadError::Interrupted);
                }
                if !self.models.contains_key(model_path) {
                    let model = if self.graphical
                        && let Some(m) = self.cooked.read(assets, model_path, interrupted, true)?
                    {
                        m
                    } else {
                        load_model(model_path)
                            .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?
                    };
                    if interrupted() {
                        return Err(LoadError::Interrupted);
                    }
                    self.models.insert(model_path.clone(), model);
                }
            }
            let scene_texture_paths = levels
                .iter()
                .filter_map(|(_, texture)| texture.clone().map(|p| (p, LitMap::Base)))
                .chain(material.iter().flat_map(|material| {
                    [
                        material.metallic_roughness_texture.as_ref(),
                        material.normal_texture.as_ref(),
                        material.emissive_texture.as_ref(),
                        material.occlusion_texture.as_ref(),
                    ]
                    .into_iter()
                    .zip(&SLOTS[1..])
                    .filter_map(|(p, m)| p.map(|p| (p.as_str().to_owned(), *m)))
                }))
                .collect::<Vec<_>>();
            for (path, map) in scene_texture_paths {
                if self.covered(assets, &path, Some(map), interrupted)? {
                    continue;
                }
                if interrupted() {
                    return Err(LoadError::Interrupted);
                }
                if let std::collections::hash_map::Entry::Vacant(entry) = self.textures.entry(path)
                {
                    let texture = load_texture(entry.key())
                        .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?;
                    if interrupted() {
                        return Err(LoadError::Interrupted);
                    }
                    entry.insert(texture);
                }
            }
            let base = &self.models[mesh.model.as_str()];
            let lod_thresholds: Vec<_> = base
                .lods
                .iter()
                .filter(|_| parts.lod_group.is_none())
                .map(|lod| lod.screen_size)
                .collect();
            let sphere = (!lod_thresholds.is_empty()
                || parts
                    .lod_group
                    .is_some_and(|group| group.mode == LodMode::ScreenSize))
            .then(|| base.bounds())
            .flatten()
            .map(|(min, max)| LodSphere::from_bounds(min, max));
            model_object = Some(ObjectModel {
                skin: parts
                    .animator
                    .and_then(|_| skin_plan(&self.models, &levels)),
                lod_thresholds,
                leaf_collision_levels: levels
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (path, _))| {
                        self.models[path]
                            .meshes
                            .iter()
                            .any(|m| {
                                m.material
                                    .tree
                                    .and_then(|t| t.fall)
                                    .is_some_and(|fall| fall.collisions)
                            })
                            .then_some(index)
                    })
                    .collect(),
                levels,
                sphere,
                material,
                material_slots: mesh
                    .materials
                    .iter()
                    .map(|path| path.as_ref().map(|path| path.as_str().to_owned()))
                    .collect(),
                animated: parts.animator.is_some(),
            });
        }
        for script in parts.lite_scripts {
            self.lite_paths.insert(script.path.as_str().to_owned());
        }
        Ok(model_object)
    }

    /// Загружает текстуру эмиттера частиц объекта, если он есть.
    fn add_particle_interruptible(
        &mut self,
        scene_path: &str,
        emitter: Option<&ParticleEmitterComponent>,
        load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<Option<ParticleSource>, LoadError> {
        let Some(emitter) = emitter else {
            return Ok(None);
        };
        if interrupted() {
            return Err(LoadError::Interrupted);
        }
        let texture = emitter
            .texture
            .as_ref()
            .map(|path| path.as_str().to_owned());
        if let Some(path) = &texture {
            self.add_texture(scene_path, path, load_texture, interrupted)?;
        }
        Ok(Some(ParticleSource {
            emitter: emitter.clone(),
            texture,
        }))
    }

    /// Загружает картинку проектора и возвращает её путь. Без графики файл не читается.
    fn add_projector_interruptible(
        &mut self,
        scene_path: &str,
        projector: Option<&ProjectorComponent>,
        load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<Option<String>, LoadError> {
        let Some(image) = projector.and_then(|projector| projector.image.as_ref()) else {
            return Ok(None);
        };
        if !self.graphical {
            return Ok(None);
        }
        if interrupted() {
            return Err(LoadError::Interrupted);
        }
        let path = image.as_str().to_owned();
        self.add_texture(scene_path, &path, load_texture, interrupted)?;
        Ok(Some(path))
    }

    fn add_texture(
        &mut self,
        scene_path: &str,
        path: &str,
        load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(), LoadError> {
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.textures.entry(path.to_owned())
        {
            let data = load_texture(entry.key())
                .map_err(|error| LoadError::Failed(format!("{scene_path}: {error}")))?;
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            entry.insert(data);
        }
        Ok(())
    }

    fn load_surface_assets_interruptible(
        &mut self,
        assets: &Assets,
        resources: &ResourceHandle,
        owner: &str,
        interrupted: &dyn Fn() -> bool,
        load_texture: &mut impl FnMut(&str) -> Result<TextureData, String>,
    ) -> Result<(), LoadError> {
        let mut shader_paths = BTreeSet::new();
        for path in &self.material_paths {
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            let parsed = read_utf8(resources, &format!("/{path}"))
                .and_then(|source| {
                    MaterialAsset::parse(format!("/{path}"), &source)
                        .map_err(|error| error.to_string())
                })
                .map_err(|error| format!("{owner}: {error}"));
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            if let Ok(material) = &parsed
                && let Some(shader) = &material.shader
            {
                shader_paths.insert(shader.as_str().to_owned());
            }
            self.material_assets.insert(path.clone(), parsed);
        }
        for path in &shader_paths {
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            let parsed = read_utf8(resources, &format!("/{path}"))
                .and_then(|source| {
                    ShaderAsset::parse(format!("/{path}"), &source)
                        .map_err(|error| error.to_string())
                })
                .map_err(|error| format!("{owner}: {error}"));
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            self.shader_assets.insert(path.clone(), parsed);
        }
        let mut texture_paths = BTreeSet::new();
        for material in self
            .material_assets
            .values()
            .filter_map(|result| result.as_ref().ok())
        {
            let schema = match &material.shader {
                Some(path) => match self
                    .shader_assets
                    .get(path.as_str())
                    .and_then(|result| result.as_ref().ok())
                {
                    Some(shader) => shader.layout(),
                    None => continue,
                },
                None => engine_scene::ShaderSchema::lit(),
            };
            let resolved = material.resolve(&schema);
            // Без шейдера normal-слот — встроенный Lit, его текстура может стать Normal.
            if material.shader.is_none()
                && let Some(Some((path, _))) = resolved.textures.get(2)
            {
                self.normal_scene_paths.insert(path.as_str().to_owned());
            }
            texture_paths.extend(
                resolved
                    .textures
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, v)| {
                        v.map(|(path, _)| {
                            (
                                path.as_str().to_owned(),
                                if material.shader.is_none() {
                                    SLOTS.get(i).copied()
                                } else {
                                    None
                                },
                            )
                        })
                    }),
            );
        }
        for (path, map) in texture_paths {
            if self.covered(assets, &path, map, interrupted)? {
                continue;
            }
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            if self.textures.contains_key(&path) {
                continue;
            }
            match load_texture(&path) {
                Ok(texture) => {
                    if interrupted() {
                        return Err(LoadError::Interrupted);
                    }
                    self.textures.insert(path, texture);
                }
                Err(error) => {
                    log::error!("[material] {owner}: texture dependency /{path}: {error}");
                }
            }
        }
        Ok(())
    }
}

/// A missing or undecodable optional height file disables POM and selects uniform wetting.
/// Other material dependencies and actual device/upload errors retain normal error handling.
pub(crate) fn available_height(
    source: Option<&MaterialTextureSource>,
    loaded: impl FnOnce(&str) -> bool,
) -> Option<&MaterialTextureSource> {
    match source {
        Some(MaterialTextureSource::Scene(path)) if !loaded(path) => None,
        _ => source,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MaterialTextureSource {
    Cooked(usize),
    Model(usize),
    Scene(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedMaterial {
    pub(crate) base_color: [f32; 3],
    pub(crate) metallic: f32,
    pub(crate) roughness: f32,
    pub(crate) emissive: [f32; 3],
    pub(crate) opacity: f32,
    pub(crate) alpha_mode: AlphaMode,
    pub(crate) double_sided: bool,
    pub(crate) base_color_texture: Option<MaterialTextureSource>,
    pub(crate) metallic_roughness_texture: Option<MaterialTextureSource>,
    pub(crate) normal_texture: Option<MaterialTextureSource>,
    pub(crate) emissive_texture: Option<MaterialTextureSource>,
    pub(crate) occlusion_texture: Option<MaterialTextureSource>,
    /// Отдельные карты встроенного Lit из `.rvemat`; у FBX-материалов отсутствуют.
    pub(crate) roughness_texture: Option<MaterialTextureSource>,
    pub(crate) metallic_texture: Option<MaterialTextureSource>,
    pub(crate) height_texture: Option<MaterialTextureSource>,
    pub(crate) height_scale: f32,
    pub(crate) wetness: f32,
    pub(crate) ripple_strength: f32,
    pub(crate) normal_scale: f32,
    pub(crate) occlusion_strength: f32,
    pub(crate) shader_path: Option<String>,
    pub(crate) shader_source: Option<SurfaceShaderSource>,
    pub(crate) user_values: [[f32; 4]; 16],
    pub(crate) texture_scales: [f32; 8],
    pub(crate) user_texture_sources: [Option<ResolvedUserTexture>; 8],
    /// Шейдер деревьев: свойство меша, поэтому назначенный Lit-материал его сохраняет.
    pub(crate) tree: Option<TreeSurface>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedUserTexture {
    pub(crate) path: String,
    pub(crate) color_space: TextureColorSpace,
}

/// GPU-кэши сцены, которые переживают загрузку: текстуры, шейдеры и запасной материал. Render thread
/// забирает их, чтобы заменять материалы объектов без повторной загрузки текстур.
#[derive(Default)]
pub(crate) struct MaterialUploadCaches {
    pub(crate) textures: GpuTextureCache<TextureId>,
    pub(crate) shaders: HashMap<String, Result<ShaderId, String>>,
    pub(crate) error_material: Option<MaterialId>,
    ownership: MaterialResourceOwnership<MaterialId, TextureId, ShaderId>,
}

pub(crate) struct GpuTextureCache<T> {
    cooked: HashMap<[u8; 32], T>,
    model: HashMap<(String, usize, TextureColorSpace, TextureRole), T>,
    scene: HashMap<(String, TextureColorSpace, TextureRole), T>,
}

impl<T> Default for GpuTextureCache<T> {
    fn default() -> Self {
        Self {
            cooked: HashMap::new(),
            model: HashMap::new(),
            scene: HashMap::new(),
        }
    }
}

pub(crate) struct MaterialResourceDependencies<T, S> {
    textures: HashSet<T>,
    shader: Option<S>,
}

pub(crate) type MaterialDependencyMap =
    HashMap<MaterialId, MaterialResourceDependencies<TextureId, ShaderId>>;

struct MaterialResourceOwnership<M, T, S> {
    materials: HashMap<M, MaterialResourceDependencies<T, S>>,
    texture_refs: HashMap<T, usize>,
    shader_refs: HashMap<S, usize>,
    scene_textures: HashMap<u64, HashSet<T>>,
    scene_texture_refs: HashMap<T, usize>,
}

impl<M, T, S> Default for MaterialResourceOwnership<M, T, S> {
    fn default() -> Self {
        Self {
            materials: HashMap::new(),
            texture_refs: HashMap::new(),
            shader_refs: HashMap::new(),
            scene_textures: HashMap::new(),
            scene_texture_refs: HashMap::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct MaterialResourceReleases<T: Eq + Hash, S: Eq + Hash> {
    textures: HashSet<T>,
    shaders: HashSet<S>,
}

impl<M, T, S> MaterialResourceOwnership<M, T, S>
where
    M: Copy + Eq + Hash,
    T: Copy + Eq + Hash,
    S: Copy + Eq + Hash,
{
    fn retain_material(&mut self, material: M, dependencies: MaterialResourceDependencies<T, S>) {
        if self.materials.contains_key(&material) {
            return;
        }
        for texture in &dependencies.textures {
            *self.texture_refs.entry(*texture).or_default() += 1;
        }
        if let Some(shader) = dependencies.shader {
            *self.shader_refs.entry(shader).or_default() += 1;
        }
        self.materials.insert(material, dependencies);
    }

    fn release_materials(
        &mut self,
        materials: impl IntoIterator<Item = M>,
    ) -> MaterialResourceReleases<T, S> {
        let mut released = MaterialResourceReleases::default();
        for material in materials {
            let Some(dependencies) = self.materials.remove(&material) else {
                continue;
            };
            for texture in dependencies.textures {
                let exhausted = if let Some(refs) = self.texture_refs.get_mut(&texture) {
                    *refs = refs.saturating_sub(1);
                    *refs == 0
                } else {
                    false
                };
                if exhausted {
                    self.texture_refs.remove(&texture);
                    if !self.scene_texture_refs.contains_key(&texture) {
                        released.textures.insert(texture);
                    }
                }
            }
            if let Some(shader) = dependencies.shader {
                let exhausted = if let Some(refs) = self.shader_refs.get_mut(&shader) {
                    *refs = refs.saturating_sub(1);
                    *refs == 0
                } else {
                    false
                };
                if exhausted {
                    self.shader_refs.remove(&shader);
                    released.shaders.insert(shader);
                }
            }
        }
        released
    }

    fn retain_scene_textures(&mut self, owner: u64, textures: HashSet<T>) {
        if textures.is_empty() || self.scene_textures.contains_key(&owner) {
            return;
        }
        for texture in &textures {
            *self.scene_texture_refs.entry(*texture).or_default() += 1;
        }
        self.scene_textures.insert(owner, textures);
    }

    fn release_scene_textures(
        &mut self,
        owners: impl IntoIterator<Item = u64>,
    ) -> MaterialResourceReleases<T, S> {
        let mut released = MaterialResourceReleases::default();
        for owner in owners {
            let Some(textures) = self.scene_textures.remove(&owner) else {
                continue;
            };
            for texture in textures {
                let exhausted = if let Some(refs) = self.scene_texture_refs.get_mut(&texture) {
                    *refs = refs.saturating_sub(1);
                    *refs == 0
                } else {
                    false
                };
                if exhausted {
                    self.scene_texture_refs.remove(&texture);
                    if !self.texture_refs.contains_key(&texture) {
                        released.textures.insert(texture);
                    }
                }
            }
        }
        released
    }

    fn keeps_texture(&self, texture: T) -> bool {
        self.texture_refs.contains_key(&texture) || self.scene_texture_refs.contains_key(&texture)
    }

    fn keeps_shader(&self, shader: S) -> bool {
        self.shader_refs.contains_key(&shader)
    }
}

impl<T> GpuTextureCache<T>
where
    T: Copy + Eq + Hash,
{
    pub(crate) fn ids(&self) -> HashSet<T> {
        self.model
            .values()
            .chain(self.scene.values())
            .chain(self.cooked.values())
            .copied()
            .collect()
    }

    fn remove_id(&mut self, id: T) {
        self.cooked.retain(|_, v| *v != id);
        self.model.retain(|_, cached| *cached != id);
        self.scene.retain(|_, cached| *cached != id);
    }
}

impl<T: Eq + Hash, S: Eq + Hash> Default for MaterialResourceReleases<T, S> {
    fn default() -> Self {
        Self {
            textures: HashSet::new(),
            shaders: HashSet::new(),
        }
    }
}

impl MaterialUploadCaches {
    pub(crate) fn retain_materials(
        &mut self,
        dependencies: HashMap<MaterialId, MaterialResourceDependencies<TextureId, ShaderId>>,
    ) {
        for (material, dependencies) in dependencies {
            self.ownership.retain_material(material, dependencies);
        }
    }

    pub(crate) fn retain_scene_textures(&mut self, owner: u64, textures: HashSet<TextureId>) {
        self.ownership.retain_scene_textures(owner, textures);
    }

    pub(crate) fn release_materials(
        &mut self,
        renderer: &mut Renderer,
        materials: impl IntoIterator<Item = MaterialId>,
    ) {
        let released = self.ownership.release_materials(materials);
        self.destroy_released_resources(renderer, released);
    }

    pub(crate) fn release_scene_textures(
        &mut self,
        renderer: &mut Renderer,
        owners: impl IntoIterator<Item = u64>,
    ) {
        let released = self.ownership.release_scene_textures(owners);
        self.destroy_released_resources(renderer, released);
    }

    fn destroy_released_resources(
        &mut self,
        renderer: &mut Renderer,
        released: MaterialResourceReleases<TextureId, ShaderId>,
    ) {
        for texture in released.textures {
            match renderer.destroy_texture(texture) {
                Ok(()) => self.textures.remove_id(texture),
                Err(error) => log::error!("текстура материала не уничтожена: {error}"),
            }
        }
        for shader in released.shaders {
            let path = self.shaders.iter().find_map(|(path, result)| {
                result
                    .as_ref()
                    .ok()
                    .filter(|cached| **cached == shader)
                    .map(|_| path.clone())
            });
            let Some(path) = path else { continue };
            match renderer.destroy_surface_shader(shader) {
                Ok(()) => {
                    self.shaders.remove(&path);
                }
                Err(error) => log::error!("шейдер материала /{path} не уничтожен: {error}"),
            }
        }
    }

    pub(crate) fn prune_unowned(&mut self, renderer: &mut Renderer) {
        let textures = self
            .textures
            .ids()
            .into_iter()
            .filter(|texture| !self.ownership.keeps_texture(*texture))
            .collect::<Vec<_>>();
        for texture in textures {
            match renderer.destroy_texture(texture) {
                Ok(()) => self.textures.remove_id(texture),
                Err(error) => log::error!("текстура материала не уничтожена: {error}"),
            }
        }

        let shaders = self
            .shaders
            .iter()
            .filter_map(|(path, result)| match result {
                Ok(shader) if self.ownership.keeps_shader(*shader) => None,
                Ok(_) | Err(_) => Some(path.clone()),
            })
            .collect::<Vec<_>>();
        for path in shaders {
            let destroy = match self.shaders.get(&path) {
                Some(Ok(shader)) => match renderer.destroy_surface_shader(*shader) {
                    Ok(()) => true,
                    Err(error) => {
                        log::error!("шейдер материала /{path} не уничтожен: {error}");
                        false
                    }
                },
                Some(Err(_)) => true,
                None => false,
            };
            if destroy {
                self.shaders.remove(&path);
            }
        }
    }
}

/// Возвращает GPU-ресурс из кэша или создаёт его один раз.
fn get_or_insert_gpu<K, T>(
    cache: &mut HashMap<K, T>,
    key: K,
    create: impl FnOnce() -> Result<T, RenderError>,
) -> Result<T, RenderError>
where
    K: Eq + Hash,
    T: Copy,
{
    if let Some(&texture) = cache.get(&key) {
        return Ok(texture);
    }
    let texture = create()?;
    cache.insert(key, texture);
    Ok(texture)
}

pub(crate) fn resolve_material(
    model: &ModelMaterial,
    replacement_texture: Option<&str>,
    override_material: Option<&MaterialOverride>,
) -> ResolvedMaterial {
    let override_texture = |path: Option<&engine_files::VirtualPath>| {
        path.map(|path| MaterialTextureSource::Scene(path.as_str().to_owned()))
    };
    ResolvedMaterial {
        base_color: override_material
            .and_then(|material| material.base_color)
            .unwrap_or(model.base_color),
        metallic: override_material
            .and_then(|material| material.metallic)
            .unwrap_or(model.metallic),
        roughness: override_material
            .and_then(|material| material.roughness)
            .unwrap_or(model.roughness),
        emissive: override_material
            .and_then(|material| material.emissive)
            .unwrap_or(model.emissive),
        opacity: override_material
            .and_then(|material| material.opacity)
            .unwrap_or(model.opacity),
        alpha_mode: match override_material.and_then(|material| material.alpha_mode) {
            Some(MaterialAlphaMode::Opaque) => AlphaMode::Opaque,
            Some(MaterialAlphaMode::Mask) => AlphaMode::Mask {
                cutoff: override_material
                    .and_then(|material| material.alpha_cutoff)
                    .unwrap_or(0.5),
            },
            Some(MaterialAlphaMode::Blend) => AlphaMode::Blend,
            None => model_alpha_mode(model.alpha_mode),
        },
        double_sided: override_material
            .and_then(|material| material.double_sided)
            .unwrap_or(model.double_sided),
        base_color_texture: replacement_texture
            .map(|path| MaterialTextureSource::Scene(path.to_owned()))
            .or_else(|| {
                model
                    .base_color_texture
                    .map(MaterialTextureSource::Model)
                    .or_else(|| model.lit_slots[0].map(MaterialTextureSource::Cooked))
            }),
        metallic_roughness_texture: override_texture(
            override_material.and_then(|material| material.metallic_roughness_texture.as_ref()),
        )
        .or_else(|| {
            model
                .metallic_roughness_texture
                .map(MaterialTextureSource::Model)
                .or_else(|| model.lit_slots[1].map(MaterialTextureSource::Cooked))
        }),
        normal_texture: override_texture(
            override_material.and_then(|material| material.normal_texture.as_ref()),
        )
        .or_else(|| {
            model
                .normal_texture
                .map(MaterialTextureSource::Model)
                .or_else(|| model.lit_slots[2].map(MaterialTextureSource::Cooked))
        }),
        emissive_texture: override_texture(
            override_material.and_then(|material| material.emissive_texture.as_ref()),
        )
        .or_else(|| {
            model
                .emissive_texture
                .map(MaterialTextureSource::Model)
                .or_else(|| model.lit_slots[3].map(MaterialTextureSource::Cooked))
        }),
        occlusion_texture: override_texture(
            override_material.and_then(|material| material.occlusion_texture.as_ref()),
        )
        .or_else(|| {
            model
                .occlusion_texture
                .map(MaterialTextureSource::Model)
                .or_else(|| model.lit_slots[4].map(MaterialTextureSource::Cooked))
        }),
        roughness_texture: None,
        metallic_texture: None,
        height_texture: None,
        height_scale: 0.0,
        wetness: 0.0,
        ripple_strength: 0.0,
        normal_scale: override_material
            .and_then(|material| material.normal_scale)
            .unwrap_or(model.normal_scale),
        occlusion_strength: override_material
            .and_then(|material| material.occlusion_strength)
            .unwrap_or(model.occlusion_strength),
        shader_path: None,
        shader_source: None,
        user_values: [[0.0; 4]; 16],
        texture_scales: [1.0; 8],
        user_texture_sources: std::array::from_fn(|_| None),
        tree: model_tree_surface(model),
    }
}

pub(crate) fn resolve_material_asset(
    model: &ModelMaterial,
    material_path: &str,
    material: &MaterialAsset,
    shader_asset: Option<&ShaderAsset>,
    replacement_texture: Option<&str>,
    override_material: Option<&MaterialOverride>,
) -> Result<ResolvedMaterial, String> {
    if material.shader.is_some() && shader_asset.is_none() {
        return Err(format!(
            "surface shader для /{material_path} отсутствует или повреждён"
        ));
    }
    let schema = shader_asset
        .map(ShaderAsset::layout)
        .unwrap_or_else(engine_scene::ShaderSchema::lit);
    let values = material.resolve(&schema);
    for warning in &values.warnings {
        log::warn!("[material] /{material_path}: {warning}");
    }
    let alpha = match values.alpha.mode {
        MaterialAlphaMode::Opaque => AlphaMode::Opaque,
        MaterialAlphaMode::Mask => AlphaMode::Mask {
            cutoff: values.alpha.cutoff,
        },
        MaterialAlphaMode::Blend => AlphaMode::Blend,
    };
    let mut resolved = if schema.builtin_lit {
        let lit = values
            .lit
            .ok_or_else(|| "встроенная Lit-схема не разрешила значения".to_owned())?;
        let mut result = resolve_material(&ModelMaterial::default(), None, None);
        result.tree = model_tree_surface(model);
        result.base_color = lit.base_color;
        result.metallic = lit.metallic;
        result.roughness = lit.roughness;
        result.emissive = lit.emissive;
        result.opacity = lit.opacity;
        result.normal_scale = lit.normal_scale;
        result.occlusion_strength = lit.occlusion_strength;
        result.alpha_mode = alpha;
        result.double_sided = values.double_sided;
        let source = |slot: usize| {
            values.textures[slot]
                .as_ref()
                .map(|(path, _)| MaterialTextureSource::Scene(path.as_str().to_owned()))
        };
        result.base_color_texture = replacement_texture
            .map(|path| MaterialTextureSource::Scene(path.to_owned()))
            .or_else(|| source(0));
        result.metallic_roughness_texture = source(1);
        result.normal_texture = source(2);
        result.emissive_texture = source(3);
        result.occlusion_texture = source(4);
        result.roughness_texture = source(5);
        result.metallic_texture = source(6);
        result.height_texture = source(7);
        result.height_scale = lit.height_scale;
        result.wetness = lit.wetness;
        result.ripple_strength = lit.ripple_strength;
        if let Some(override_material) = override_material {
            result.base_color = override_material.base_color.unwrap_or(result.base_color);
            result.metallic = override_material.metallic.unwrap_or(result.metallic);
            result.roughness = override_material.roughness.unwrap_or(result.roughness);
            result.emissive = override_material.emissive.unwrap_or(result.emissive);
            result.opacity = override_material.opacity.unwrap_or(result.opacity);
            result.alpha_mode = match override_material.alpha_mode {
                Some(MaterialAlphaMode::Opaque) => AlphaMode::Opaque,
                Some(MaterialAlphaMode::Mask) => AlphaMode::Mask {
                    cutoff: override_material
                        .alpha_cutoff
                        .unwrap_or(values.alpha.cutoff),
                },
                Some(MaterialAlphaMode::Blend) => AlphaMode::Blend,
                None => result.alpha_mode,
            };
            result.double_sided = override_material
                .double_sided
                .unwrap_or(result.double_sided);
            result.metallic_roughness_texture = override_material
                .metallic_roughness_texture
                .as_ref()
                .map(|path| MaterialTextureSource::Scene(path.as_str().to_owned()))
                .or(result.metallic_roughness_texture);
            result.normal_texture = override_material
                .normal_texture
                .as_ref()
                .map(|path| MaterialTextureSource::Scene(path.as_str().to_owned()))
                .or(result.normal_texture);
            result.emissive_texture = override_material
                .emissive_texture
                .as_ref()
                .map(|path| MaterialTextureSource::Scene(path.as_str().to_owned()))
                .or(result.emissive_texture);
            result.occlusion_texture = override_material
                .occlusion_texture
                .as_ref()
                .map(|path| MaterialTextureSource::Scene(path.as_str().to_owned()))
                .or(result.occlusion_texture);
            result.normal_scale = override_material
                .normal_scale
                .unwrap_or(result.normal_scale);
            result.occlusion_strength = override_material
                .occlusion_strength
                .unwrap_or(result.occlusion_strength);
        }
        result
    } else {
        let shader = shader_asset.expect("custom shader presence validated above");
        let source = surface_shader_source(shader);
        let mut result = resolve_material(&ModelMaterial::default(), None, None);
        result.alpha_mode = alpha;
        result.double_sided = values.double_sided;
        result.shader_path = material
            .shader
            .as_ref()
            .map(|path| path.as_str().to_owned());
        result.user_values = values.uniforms;
        result.user_texture_sources = std::array::from_fn(|slot| {
            values.textures[slot]
                .as_ref()
                .map(|(path, color_space)| ResolvedUserTexture {
                    path: path.as_str().to_owned(),
                    color_space: match color_space {
                        ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                        ShaderColorSpace::Linear => TextureColorSpace::Linear,
                    },
                })
        });
        result.shader_source = Some(source);
        result
    };
    resolved.texture_scales = values.texture_scales;
    // Lit material assets form the base; MeshRenderer.texture and the legacy override are applied
    // above. User surface shaders intentionally ignore both legacy mechanisms.
    if schema.builtin_lit {
        resolved.base_color_texture = replacement_texture
            .map(|path| MaterialTextureSource::Scene(path.to_owned()))
            .or(resolved.base_color_texture);
    }
    Ok(resolved)
}

pub(crate) fn surface_shader_source(shader: &ShaderAsset) -> SurfaceShaderSource {
    let schema = shader.layout();
    SurfaceShaderSource {
        lighting: match shader.lighting {
            ShaderLighting::Lit => SurfaceLighting::Lit,
            ShaderLighting::Unlit => SurfaceLighting::Unlit,
        },
        properties: schema
            .properties
            .into_iter()
            .map(|layout| {
                let property = layout.property;
                SurfaceProperty {
                    name: property.name,
                    kind: match property.kind {
                        ShaderPropertyKind::Float => SurfacePropertyKind::Float,
                        ShaderPropertyKind::Vec2 => SurfacePropertyKind::Vec2,
                        ShaderPropertyKind::Vec3 => SurfacePropertyKind::Vec3,
                        ShaderPropertyKind::Vec4 => SurfacePropertyKind::Vec4,
                        ShaderPropertyKind::Color => SurfacePropertyKind::Color,
                        ShaderPropertyKind::Texture => SurfacePropertyKind::Texture,
                    },
                    slot: layout.slot,
                    color_space: property.color_space.map(|space| match space {
                        ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                        ShaderColorSpace::Linear => TextureColorSpace::Linear,
                    }),
                    fallback: match property.fallback.unwrap_or_default() {
                        TextureFallback::White => SurfaceTextureFallback::White,
                        TextureFallback::Black => SurfaceTextureFallback::Black,
                        TextureFallback::Normal => SurfaceTextureFallback::Normal,
                    },
                }
            })
            .collect(),
        code: shader.code.clone(),
    }
}

pub(crate) fn read_utf8(resources: &ResourceHandle, path: &str) -> Result<String, String> {
    let bytes = resources
        .read_all(path)
        .map_err(|error| format!("{path}: {error}"))?
        .wait()
        .map_err(|error| format!("{path}: {error}"))?;
    String::from_utf8(bytes).map_err(|error| format!("{path}: исходник должен быть UTF-8: {error}"))
}

/// Геометрия модели для коллайдеров мешей; одинакова для сцены и для тяжёлых префабов.
/// Листва деревьев в неё не входит.
pub(crate) fn model_geometry(path: &str, model: &Model) -> ModelGeometry {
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
                    .map(|vertex| Vec3::from_array(vertex.position))
                    .collect(),
                indices: mesh.indices.clone(),
            })
            .collect(),
    }
}

/// Шаблон префаба, прочитанный через ресурсы, с разрешёнными физическими материалами; ошибки
/// чтения и разбора остаются текстом.
pub(crate) fn load_prefab_template(
    resources: &ResourceHandle,
    path: &VirtualPath,
) -> Result<PrefabTemplate, String> {
    let mut template = PrefabTemplate::load(path, &mut |child: &VirtualPath| {
        read_utf8(resources, &format!("/{}", child.as_str()))
    })
    .map_err(|error| error.to_string())?;
    template
        .resolve_physics_materials(&mut |child: &VirtualPath| {
            read_utf8(resources, &format!("/{}", child.as_str()))
        })
        .map_err(|error| error.to_string())?;
    Ok(template)
}

/// CPU-ресурсы шаблона тяжёлого префаба: то же, что для объектов сцены.
pub(crate) struct PreparedTemplate {
    pub clips: HashMap<String, Arc<Vec<ModelAnimation>>>,
    pub models: HashMap<String, Model>,
    pub textures: HashMap<String, TextureData>,
    pub material_assets: HashMap<String, Result<MaterialAsset, String>>,
    pub shader_assets: HashMap<String, Result<ShaderAsset, String>>,
    /// Элемент `i` относится к объекту шаблона `i`; `None` — у объекта нет меша.
    pub levels: Vec<Option<ObjectModel>>,
    /// Эмиттеры объектов шаблона; элемент `i` относится к объекту `i`.
    pub particles: Vec<Option<ParticleSource>>,
    pub decals: Vec<(usize, DecalSource)>,
    pub projectors: Vec<(usize, String)>,
    pub sources: BTreeMap<String, String>,
    /// `.rveui` шаблона и их ассеты: регистрируются в скриптах и загружаются в GPU при `PrefabReady`.
    pub ui: PreparedUi,
    pub normal_chains: NormalChains,
}

/// Готовит модели, текстуры и Lua-исходники шаблона. `stop` проверяется перед каждым объектом,
/// моделью и исходником: прерванная подготовка возвращает ошибку, а не частичный результат.
pub(crate) fn prepare_template(
    resources: &ResourceHandle,
    assets: &Assets,
    label: &str,
    template: &PrefabTemplate,
    build_normal_chains: bool,
    stop: &dyn Fn() -> bool,
) -> Result<PreparedTemplate, String> {
    const STOPPED: &str = "подготовка префаба прервана";
    let mut set = RenderAssetSet {
        graphical: build_normal_chains,
        ..Default::default()
    };
    let mut levels = Vec::with_capacity(template.objects().len());
    let mut particles = Vec::with_capacity(template.objects().len());
    let mut projectors = Vec::new();
    let mut load_texture =
        |path: &str| assets.load_texture(path).map_err(|error| error.to_string());
    let prefab_error = |error| match error {
        LoadError::Interrupted => STOPPED.to_owned(),
        LoadError::Failed(message) => message,
    };
    for (index, object) in template.objects().iter().enumerate() {
        if stop() {
            return Err(STOPPED.to_owned());
        }
        let parts = ObjectParts {
            environment: object.environment.as_ref(),
            mesh_renderer: object.mesh_renderer.as_ref(),
            lod_group: object.lod_group.as_ref(),
            animator: object.animator.as_ref(),
            lite_scripts: &object.lite_scripts,
        };
        levels.push(
            set.add_object_interruptible(
                assets,
                label,
                parts,
                &mut |path| assets.load_model(path).map_err(|error| error.to_string()),
                &mut load_texture,
                stop,
            )
            .map_err(prefab_error)?,
        );
        particles.push(
            set.add_particle_interruptible(
                label,
                object.particle_emitter.as_ref(),
                &mut load_texture,
                stop,
            )
            .map_err(prefab_error)?,
        );
        if let Some(image) = set
            .add_projector_interruptible(label, object.projector.as_ref(), &mut load_texture, stop)
            .map_err(prefab_error)?
        {
            projectors.push((index, image));
        }
    }
    if stop() {
        return Err(STOPPED.to_owned());
    }
    for asset in template.assets() {
        if asset
            .path
            .as_str()
            .to_ascii_lowercase()
            .ends_with(".rvemat")
        {
            set.material_paths.insert(asset.path.as_str().to_owned());
        }
    }
    set.load_surface_assets_interruptible(assets, resources, label, stop, &mut load_texture)
        .map_err(prefab_error)?;
    let decals = set.template_decals(template)?;
    set.normal_scene_paths.retain(|path| {
        !set.cooked
            .scene
            .contains_key(&(path.clone(), LitMap::Normal))
    });
    let mut normal_chains = NormalChains::build(
        build_normal_chains,
        &set.models,
        &set.textures,
        &set.normal_scene_paths,
        stop,
    )
    .ok_or_else(|| STOPPED.to_owned())?;
    normal_chains.cooked = set.cooked;

    let RenderAssetSet {
        graphical: _,
        cooked: _,
        models,
        textures,
        material_assets,
        shader_assets,
        environments: _,
        clips,
        lite_paths,
        material_paths: _,
        normal_scene_paths: _,
    } = set;
    let mut sources = BTreeMap::new();
    for path in lite_paths {
        if stop() {
            return Err(STOPPED.to_owned());
        }
        sources.insert(path.clone(), read_utf8(resources, &path)?);
    }
    let ui = load_ui(
        resources,
        assets,
        template.assets().iter().map(|asset| &asset.path),
    )?;
    Ok(PreparedTemplate {
        clips,
        models,
        textures,
        material_assets,
        shader_assets,
        levels,
        particles,
        decals,
        projectors,
        sources,
        ui,
        normal_chains,
    })
}

/// Создание экранных шейдеров; шов для тестов без GPU. Реализован для [`Renderer`].
pub(crate) trait ScreenShaderGpu {
    type Shader: Copy;

    fn create_screen_shader(&mut self, source: &str) -> Result<Self::Shader, RenderError>;
}

impl ScreenShaderGpu for Renderer {
    type Shader = engine_render::ScreenShaderId;

    fn create_screen_shader(&mut self, source: &str) -> Result<Self::Shader, RenderError> {
        Renderer::create_screen_shader(self, source)
    }
}

/// Создаёт экранные шейдеры по исходникам. Ошибка компиляции записывается в лог, шейдер
/// пропускается, сцена продолжает работать.
pub(crate) fn upload_screen_shaders<G: ScreenShaderGpu>(
    gpu: &mut G,
    sources: &BTreeMap<String, String>,
) -> HashMap<String, G::Shader> {
    let mut ids = HashMap::with_capacity(sources.len());
    for (path, source) in sources {
        match gpu.create_screen_shader(source) {
            Ok(id) => {
                ids.insert(path.clone(), id);
            }
            Err(error) => log::error!("экранный шейдер /{path} пропущен: {error}"),
        }
    }
    ids
}

/// Пути `.glsl` экранных шейдеров всех камер мира без повторов; префабные камеры раскрыты в мир.
pub(crate) fn screen_shader_paths(world: &World) -> BTreeSet<String> {
    world
        .objects()
        .iter()
        .filter_map(|object| object.camera.as_ref())
        .flat_map(|camera| &camera.screen_shaders)
        .map(|shader| shader.shader.as_str().to_owned())
        .collect()
}

/// Читает исходники экранных шейдеров камер. Файл, который не читается или не UTF-8, пропускается
/// с записью в лог, как и ошибка компиляции.
pub(crate) fn load_screen_shader_sources(
    resources: &ResourceHandle,
    world: &World,
) -> BTreeMap<String, String> {
    let mut sources = BTreeMap::new();
    for path in screen_shader_paths(world) {
        match read_utf8(resources, &path) {
            Ok(source) => {
                sources.insert(path, source);
            }
            Err(error) => log::error!("экранный шейдер не прочитан: {error}"),
        }
    }
    sources
}

/// Создание LUT цветокоррекции; шов для тестов без GPU. Реализован для [`Renderer`].
pub(crate) trait ColorLutGpu {
    type Lut: Copy;

    fn create_color_lut(&mut self, lut: &CubeLut) -> Result<Self::Lut, RenderError>;
}

impl ColorLutGpu for Renderer {
    type Lut = engine_render::ColorLutId;

    fn create_color_lut(&mut self, lut: &CubeLut) -> Result<Self::Lut, RenderError> {
        Renderer::create_color_lut(self, lut.size(), lut.texels())
    }
}

/// Создаёт LUT по разобранным файлам. Ошибка записывается в лог, LUT пропускается, и камера
/// рисуется без неё, как с пропущенным экранным шейдером.
pub(crate) fn upload_color_luts<G: ColorLutGpu>(
    gpu: &mut G,
    luts: &BTreeMap<String, CubeLut>,
) -> HashMap<String, G::Lut> {
    let mut ids = HashMap::with_capacity(luts.len());
    for (path, lut) in luts {
        match gpu.create_color_lut(lut) {
            Ok(id) => {
                ids.insert(path.clone(), id);
            }
            Err(error) => log::error!("LUT /{path} пропущена: {error}"),
        }
    }
    ids
}

/// Канонические пути LUT цветокоррекции всех камер мира без повторов.
pub(crate) fn color_lut_paths(world: &World) -> BTreeSet<String> {
    world
        .objects()
        .iter()
        .filter_map(|object| object.post_process.as_ref())
        .filter_map(|post| post.color_grading.lut_path())
        .map(|path| path.as_str().to_owned())
        .collect()
}

/// Читает и разбирает LUT камер. Файл, который не читается или не разбирается, пропускается с
/// записью в лог: `rve-build` проверяет LUT при сборке, а в разработке сцена продолжает работать.
pub(crate) fn load_color_luts(
    resources: &ResourceHandle,
    world: &World,
) -> BTreeMap<String, CubeLut> {
    let mut luts = BTreeMap::new();
    for path in color_lut_paths(world) {
        let parsed = read_utf8(resources, &path).and_then(|source| {
            CubeLut::parse(format!("/{path}"), &source).map_err(|error| error.to_string())
        });
        match parsed {
            Ok(lut) => {
                luts.insert(path, lut);
            }
            Err(error) => log::error!("LUT не загружена: {error}"),
        }
    }
    luts
}

/// Как загрузка сцены отдаёт частицы объектов: эмиттеры создаются сразу, как при старте, либо
/// отдаются описаниями, которые замена сцены создаёт по финальному хендлу объекта.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SceneParticles {
    Emitters,
    Descriptions,
}

trait SceneUploadCleanupGpu {
    type Mesh: Copy + Eq + Hash;
    type Material: Copy + Eq + Hash;
    type Skin: Copy + Eq + Hash;
    type ScreenShader: Copy + Eq + Hash;
    type ColorLut: Copy + Eq + Hash;
    type Particle: Copy + Eq + Hash;
    type UiTexture: Copy + Eq + Hash;
    type Texture: Copy + Eq + Hash;
    type SurfaceShader: Copy + Eq + Hash;
    type Terrain: Copy + Eq + Hash;

    fn destroy_mesh(&mut self, id: Self::Mesh) -> Result<(), String>;
    fn destroy_material(&mut self, id: Self::Material) -> Result<(), String>;
    fn destroy_skin(&mut self, id: Self::Skin) -> Result<(), String>;
    fn destroy_screen_shader(&mut self, id: Self::ScreenShader) -> Result<(), String>;
    fn destroy_color_lut(&mut self, id: Self::ColorLut) -> Result<(), String>;
    fn destroy_particle(&mut self, id: Self::Particle) -> Result<(), String>;
    fn destroy_ui_texture(&mut self, id: Self::UiTexture) -> Result<(), String>;
    fn destroy_texture(&mut self, id: Self::Texture) -> Result<(), String>;
    fn destroy_surface_shader(&mut self, id: Self::SurfaceShader) -> Result<(), String>;
    fn destroy_terrain(&mut self, id: Self::Terrain) -> Result<(), String>;
}

impl SceneUploadCleanupGpu for Renderer {
    type Mesh = MeshId;
    type Material = MaterialId;
    type Skin = engine_render::SkinId;
    type ScreenShader = engine_render::ScreenShaderId;
    type ColorLut = engine_render::ColorLutId;
    type Particle = engine_render::ParticleEmitterId;
    type UiTexture = engine_render::UiTextureId;
    type Texture = TextureId;
    type SurfaceShader = ShaderId;
    type Terrain = TerrainId;

    fn destroy_mesh(&mut self, id: Self::Mesh) -> Result<(), String> {
        Renderer::destroy_mesh(self, id).map_err(|error| error.to_string())
    }

    fn destroy_material(&mut self, id: Self::Material) -> Result<(), String> {
        Renderer::destroy_material(self, id).map_err(|error| error.to_string())
    }

    fn destroy_skin(&mut self, id: Self::Skin) -> Result<(), String> {
        Renderer::destroy_skin_instance(self, id).map_err(|error| error.to_string())
    }

    fn destroy_screen_shader(&mut self, id: Self::ScreenShader) -> Result<(), String> {
        Renderer::destroy_screen_shader(self, id).map_err(|error| error.to_string())
    }

    fn destroy_color_lut(&mut self, id: Self::ColorLut) -> Result<(), String> {
        Renderer::destroy_color_lut(self, id).map_err(|error| error.to_string())
    }

    fn destroy_particle(&mut self, id: Self::Particle) -> Result<(), String> {
        Renderer::destroy_particle_emitter(self, id).map_err(|error| error.to_string())
    }

    fn destroy_ui_texture(&mut self, id: Self::UiTexture) -> Result<(), String> {
        Renderer::free_ui_texture(self, id).map_err(|error| error.to_string())
    }

    fn destroy_texture(&mut self, id: Self::Texture) -> Result<(), String> {
        Renderer::destroy_texture(self, id).map_err(|error| error.to_string())
    }

    fn destroy_surface_shader(&mut self, id: Self::SurfaceShader) -> Result<(), String> {
        Renderer::destroy_surface_shader(self, id).map_err(|error| error.to_string())
    }

    fn destroy_terrain(&mut self, id: Self::Terrain) -> Result<(), String> {
        Renderer::destroy_terrain(self, id).map_err(|error| error.to_string())
    }
}

struct SceneUploadResources<G: SceneUploadCleanupGpu> {
    meshes: HashSet<G::Mesh>,
    materials: HashSet<G::Material>,
    skins: HashSet<G::Skin>,
    screen_shaders: HashSet<G::ScreenShader>,
    color_luts: HashSet<G::ColorLut>,
    particles: HashSet<G::Particle>,
    ui_textures: HashSet<G::UiTexture>,
    textures: HashSet<G::Texture>,
    surface_shaders: HashSet<G::SurfaceShader>,
    terrains: HashSet<G::Terrain>,
}

impl<G: SceneUploadCleanupGpu> Default for SceneUploadResources<G> {
    fn default() -> Self {
        Self {
            meshes: HashSet::new(),
            materials: HashSet::new(),
            skins: HashSet::new(),
            screen_shaders: HashSet::new(),
            color_luts: HashSet::new(),
            particles: HashSet::new(),
            ui_textures: HashSet::new(),
            textures: HashSet::new(),
            surface_shaders: HashSet::new(),
            terrains: HashSet::new(),
        }
    }
}

impl<G: SceneUploadCleanupGpu> SceneUploadResources<G> {
    fn rollback(&mut self, gpu: &mut G) {
        for id in self.particles.drain() {
            if let Err(error) = gpu.destroy_particle(id) {
                log::error!("failed to release partially uploaded scene particle: {error}");
            }
        }
        for id in self.terrains.drain() {
            if let Err(error) = gpu.destroy_terrain(id) {
                log::error!("failed to release partially uploaded scene terrain: {error}");
            }
        }
        for id in self.skins.drain() {
            if let Err(error) = gpu.destroy_skin(id) {
                log::error!("failed to release partially uploaded scene skin: {error}");
            }
        }
        for id in self.materials.drain() {
            if let Err(error) = gpu.destroy_material(id) {
                log::error!("failed to release partially uploaded scene material: {error}");
            }
        }
        for id in self.meshes.drain() {
            if let Err(error) = gpu.destroy_mesh(id) {
                log::error!("failed to release partially uploaded scene mesh: {error}");
            }
        }
        for id in self.screen_shaders.drain() {
            if let Err(error) = gpu.destroy_screen_shader(id) {
                log::error!("failed to release partially uploaded scene screen shader: {error}");
            }
        }
        for id in self.color_luts.drain() {
            if let Err(error) = gpu.destroy_color_lut(id) {
                log::error!("failed to release partially uploaded scene color LUT: {error}");
            }
        }
        for id in self.ui_textures.drain() {
            if let Err(error) = gpu.destroy_ui_texture(id) {
                log::error!("failed to release partially uploaded scene UI texture: {error}");
            }
        }
        for id in self.surface_shaders.drain() {
            if let Err(error) = gpu.destroy_surface_shader(id) {
                log::error!("failed to release partially uploaded scene surface shader: {error}");
            }
        }
        for id in self.textures.drain() {
            if let Err(error) = gpu.destroy_texture(id) {
                log::error!("failed to release partially uploaded scene texture: {error}");
            }
        }
    }
}

fn remove_new_cached_textures<T: Copy + Eq + Hash>(
    cache: &mut GpuTextureCache<T>,
    original: &HashSet<T>,
) -> HashSet<T> {
    let created = cache
        .ids()
        .difference(original)
        .copied()
        .collect::<HashSet<_>>();
    for id in &created {
        cache.remove_id(*id);
    }
    created
}

fn restore_shader_cache<S: Copy + Eq + Hash>(
    cache: &mut HashMap<String, Result<S, String>>,
    original_paths: &HashSet<String>,
) -> HashSet<S> {
    let created = cache
        .values()
        .filter_map(|shader| shader.as_ref().ok())
        .copied()
        .collect::<HashSet<_>>();
    let original = cache
        .iter()
        .filter(|(path, _)| original_paths.contains(*path))
        .filter_map(|(_, shader)| shader.as_ref().ok())
        .copied()
        .collect::<HashSet<_>>();
    cache.retain(|path, _| original_paths.contains(path));
    created.difference(&original).copied().collect()
}

#[allow(clippy::too_many_arguments)]
fn rollback_scene_upload<G: SceneUploadCleanupGpu>(
    gpu: &mut G,
    original_textures: &HashSet<G::Texture>,
    original_shader_paths: &HashSet<String>,
    original_error_material: Option<G::Material>,
    texture_cache: &mut GpuTextureCache<G::Texture>,
    shader_cache: &mut HashMap<String, Result<G::SurfaceShader, String>>,
    material_cache: &HashMap<String, G::Material>,
    error_material: &mut Option<G::Material>,
    created: &mut SceneUploadResources<G>,
) {
    created.materials.extend(material_cache.values().copied());
    if let Some(material) = *error_material
        && Some(material) != original_error_material
    {
        created.materials.insert(material);
    }
    if let Some(material) = original_error_material {
        created.materials.remove(&material);
    }
    created.textures = remove_new_cached_textures(texture_cache, original_textures);
    created.surface_shaders = restore_shader_cache(shader_cache, original_shader_paths);
    created.rollback(gpu);
    *error_material = original_error_material;
}

pub(crate) fn upload_scene(
    renderer: &mut Renderer,
    assets: &PreparedRenderAssets,
    caches: &mut MaterialUploadCaches,
    particles: SceneParticles,
    cache_owner: u64,
) -> Result<GpuSceneTable, RenderError> {
    let original_textures = caches.textures.ids();
    let original_shader_paths = caches.shaders.keys().cloned().collect::<HashSet<_>>();
    let original_error_material = caches.error_material;
    let mut gpu_models: HashMap<String, Vec<(MeshId, MaterialId)>> = HashMap::new();
    let mut texture_cache = std::mem::take(&mut caches.textures);
    let mut shader_cache = std::mem::take(&mut caches.shaders);
    let mut material_cache = HashMap::<String, MaterialId>::new();
    let mut error_material = caches.error_material.take();
    let mut created = SceneUploadResources::<Renderer>::default();
    let mut material_dependencies = MaterialDependencyMap::new();
    let mut scene_texture_dependencies = HashSet::new();
    let material_assets = MaterialAssetView::from_scene(assets);
    // Модели уровней объектов с `animator` загружаются со скином; мосту нужны только модели уровня 0.
    let skinned_paths = skinned_model_paths(assets);

    let result = (|| -> Result<GpuSceneTable, RenderError> {
        for (path, model) in &assets.models {
            let skinned = skinned_paths.contains(path.as_str()) && model.skeleton.is_some();
            let mut gpu_meshes = Vec::with_capacity(model.meshes.len());
            for (part, mesh) in model.meshes.iter().enumerate() {
                let mesh_id = create_scene_part(renderer, model, part, skinned)?;
                created.meshes.insert(mesh_id);
                let resolved = resolve_material(&mesh.material, None, None);
                let material_id = upload_resolved_material(
                    renderer,
                    &resolved,
                    path,
                    model,
                    material_assets,
                    &mut texture_cache,
                    &mut material_cache,
                    None,
                    Some(&mut material_dependencies),
                )?;
                gpu_meshes.push((mesh_id, material_id));
            }
            gpu_models.insert(path.clone(), gpu_meshes);
        }

        let mut table = GpuSceneTable {
            environments: assets.environments.clone(),
            ui_scene_owners: HashSet::from([0]),
            material_sources: assets
                .objects
                .iter()
                .map(|(handle, object)| (*handle, object.clone()))
                .collect(),
            material_templates: assets
                .prefabs
                .iter()
                .map(|(path, models)| (path.clone(), models.clone()))
                .collect(),
            ..assets.cpu_table()
        };
        table.terrains = upload_terrain_resources(
            renderer,
            assets,
            cache_owner,
            &mut created,
            &gpu_models,
            &mut texture_cache,
            &mut shader_cache,
            &mut material_cache,
            &mut error_material,
            &mut material_dependencies,
            &mut table.terrain_streams,
            &mut table.terrain_meshes,
            &mut scene_texture_dependencies,
        )?;
        for (path, levels) in &table.terrain_meshes {
            if levels.iter().flatten().any(|(mesh, _)| {
                renderer
                    .leaf_source(*mesh)
                    .is_some_and(|s| s.settings.collisions)
            }) {
                table.leaf_collision_terrains.insert(table.terrains[path].1);
            }
        }
        for (path, image) in &assets.ui_images {
            let texture = renderer.create_ui_texture(image.size[0], image.size[1], &image.rgba)?;
            created.ui_textures.insert(texture);
            table.ui_images.insert(path.clone(), texture);
        }
        table.screen_shaders = upload_screen_shaders(renderer, &assets.screen_shaders);
        created
            .screen_shaders
            .extend(table.screen_shaders.values().copied());
        table.color_luts = upload_color_luts(renderer, &assets.color_luts);
        created
            .color_luts
            .extend(table.color_luts.values().copied());
        for (handle, object) in &assets.objects {
            let levels = upload_object_levels(
                renderer,
                material_assets,
                &gpu_models,
                &mut texture_cache,
                &mut shader_cache,
                &mut material_cache,
                &mut error_material,
                Some(&mut material_dependencies),
                object,
            )?;
            if let Some(plan) = &object.skin {
                let mut skins = Vec::with_capacity(levels.len());
                for (level, meshes) in plan.levels.iter().zip(&levels) {
                    let mut instances = Vec::with_capacity(meshes.len());
                    for (&skinned, (mesh_id, _)) in level.parts.skinned.iter().zip(meshes) {
                        instances.push(if skinned {
                            let instance = renderer.create_skin_instance(*mesh_id)?;
                            created.skins.insert(instance);
                            Some(instance)
                        } else {
                            None
                        });
                    }
                    skins.push(SkinLevel {
                        instances,
                        remap: level.remap.clone(),
                    });
                }
                table.skin_instances.insert(*handle, skins);
                table.joint_counts.insert(*handle, plan.joints as u32);
            }
            table.by_object.insert(*handle, levels);
        }
        for (path, objects) in &assets.prefabs {
            let mut templates = Vec::with_capacity(objects.len());
            for object in objects {
                templates.push(match object {
                    Some(object) => upload_object_levels(
                        renderer,
                        material_assets,
                        &gpu_models,
                        &mut texture_cache,
                        &mut shader_cache,
                        &mut material_cache,
                        &mut error_material,
                        Some(&mut material_dependencies),
                        object,
                    )?,
                    None => Vec::new(),
                });
            }
            table.prefabs.insert(path.clone(), templates);
        }
        for (object, source) in &assets.decals {
            let material = source.upload(renderer, material_assets, &mut texture_cache)?;
            if let Some(texture) = material.texture {
                scene_texture_dependencies.insert(texture);
                table.texture_owners.insert(*object, cache_owner);
            }
            table.decals.insert(*object, material);
        }
        for (path, sources) in &assets.prefab_decals {
            let mut decals = Vec::with_capacity(sources.len());
            for (index, source) in sources {
                let material = source.upload(renderer, material_assets, &mut texture_cache)?;
                if let Some(texture) = material.texture {
                    scene_texture_dependencies.insert(texture);
                    table
                        .template_texture_owners
                        .insert(path.clone(), cache_owner);
                }
                decals.push((*index, material));
            }
            table.decal_templates.insert(path.clone(), decals);
        }
        for (object, path) in &assets.projectors {
            let texture = color_texture(renderer, material_assets, &mut texture_cache, path)?;
            scene_texture_dependencies.insert(texture);
            table.texture_owners.insert(*object, cache_owner);
            table.projectors.insert(*object, texture);
        }
        for (path, images) in &assets.prefab_projectors {
            let mut textures = Vec::with_capacity(images.len());
            for (index, image) in images {
                let texture = color_texture(renderer, material_assets, &mut texture_cache, image)?;
                scene_texture_dependencies.insert(texture);
                table
                    .template_texture_owners
                    .insert(path.clone(), cache_owner);
                textures.push((*index, texture));
            }
            table.projector_templates.insert(path.clone(), textures);
        }
        for (handle, source) in &assets.particles {
            let desc = particle_desc(renderer, material_assets, &mut texture_cache, source)?;
            if let Some(texture) = desc.texture {
                scene_texture_dependencies.insert(texture);
                table.texture_owners.insert(*handle, cache_owner);
            }
            match particles {
                SceneParticles::Emitters => {
                    let emitter = renderer.create_particle_emitter(desc)?;
                    created.particles.insert(emitter);
                    table.particles.insert(*handle, emitter);
                }
                SceneParticles::Descriptions => {
                    table.particle_descs.insert(*handle, desc);
                }
            }
        }
        for (path, sources) in &assets.prefab_particles {
            let mut descs = Vec::with_capacity(sources.len());
            for source in sources {
                let desc = match source {
                    Some(source) => Some(particle_desc(
                        renderer,
                        material_assets,
                        &mut texture_cache,
                        source,
                    )?),
                    None => None,
                };
                if let Some(texture) = desc.as_ref().and_then(|desc| desc.texture) {
                    scene_texture_dependencies.insert(texture);
                    table
                        .template_texture_owners
                        .insert(path.clone(), cache_owner);
                }
                descs.push(desc);
            }
            table.particle_templates.insert(path.clone(), descs);
        }
        let mut upload_ribbons = |paths: &RibbonPaths| {
            upload_ribbon_materials(
                renderer,
                material_assets,
                paths,
                &mut texture_cache,
                &mut shader_cache,
                &mut material_cache,
                &mut error_material,
                &mut material_dependencies,
            )
        };
        for (handle, paths) in &assets.ribbons {
            table.ribbons.insert(*handle, upload_ribbons(paths)?);
        }
        for (path, objects) in &assets.prefab_ribbons {
            let materials = objects
                .iter()
                .map(|paths| paths.as_ref().map(&mut upload_ribbons).transpose())
                .collect::<Result<Vec<_>, _>>()?;
            table.ribbon_templates.insert(path.clone(), materials);
        }
        Ok(table)
    })();
    match result {
        Ok(table) => {
            let table_materials = table
                .by_object
                .values()
                .chain(table.prefabs.values().flatten())
                .chain(table.terrain_meshes.values())
                .flat_map(|levels| levels.iter().flatten().map(|(_, material)| *material))
                .chain(table.ribbon_material_ids())
                .collect::<HashSet<_>>();
            material_dependencies.retain(|material, _| table_materials.contains(material));
            caches.textures = texture_cache;
            caches.shaders = shader_cache;
            caches.error_material = error_material;
            caches.retain_materials(material_dependencies);
            caches.retain_scene_textures(cache_owner, scene_texture_dependencies);
            Ok(table)
        }
        Err(error) => {
            rollback_scene_upload(
                renderer,
                &original_textures,
                &original_shader_paths,
                original_error_material,
                &mut texture_cache,
                &mut shader_cache,
                &material_cache,
                &mut error_material,
                &mut created,
            );
            caches.textures = texture_cache;
            caches.shaders = shader_cache;
            caches.error_material = error_material;
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_terrain_resources(
    renderer: &mut Renderer,
    assets: &PreparedRenderAssets,
    cache_owner: u64,
    created: &mut SceneUploadResources<Renderer>,
    gpu_models: &HashMap<String, Vec<(MeshId, MaterialId)>>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    dependencies: &mut MaterialDependencyMap,
    streams: &mut HashMap<TerrainResourceKey, crate::terrain_stream::Seed>,
    terrain_meshes: &mut HashMap<String, crate::pipeline::GpuLevels>,
    texture_dependencies: &mut HashSet<TextureId>,
) -> Result<HashMap<String, (TerrainResourceKey, TerrainId)>, RenderError> {
    let mut terrains = HashMap::new();
    for (path, prepared) in &assets.terrains {
        let desc = prepared.terrain.desc();
        if desc.chunks.is_empty() {
            continue;
        }

        let mut layer_descs = Vec::with_capacity(desc.layers.len());
        let mut render_desc = terrain_render_desc(
            desc,
            &prepared.layer_maps,
            match &prepared.terrain {
                Ground::Full(_) => desc.chunks.len() as u32,
                Ground::Streaming(initial) => initial.slots(),
                Ground::Server(_) => unreachable!("headless table"),
            },
            &mut layer_descs,
        )
        .map_err(|error| RenderError::InvalidTerrain(format!("{path}: {error}")))?;
        let key = TerrainResourceKey {
            owner: cache_owner,
            path: path.clone(),
        };
        let levels = foliage::upload(
            renderer,
            assets,
            &key,
            prepared,
            &mut render_desc.foliage_types,
            gpu_models,
            texture_cache,
            shader_cache,
            material_cache,
            error_material,
            dependencies,
            texture_dependencies,
            created,
        )?;
        terrain_meshes.insert(path.clone(), levels);
        let far;
        if let Ground::Streaming(initial) = &prepared.terrain
            && let Some(legacy) = &initial.far
        {
            far = engine_scene_render::terrain_far_chunk_data(desc, legacy)
                .map_err(RenderError::InvalidTerrain)?;
            render_desc.far_chunks = &far;
        }
        let id = if let Ground::Streaming(initial) = &prepared.terrain
            && let Some((h, budget)) = &initial.hierarchy
        {
            renderer.create_terrain_hierarchy(
                &render_desc,
                engine_scene_render::terrain_hierarchy_config(h, *budget),
            )
        } else {
            renderer.create_terrain(&render_desc)
        }
        .map_err(|error| RenderError::InvalidTerrain(format!("{path}: {error}")))?;
        created.terrains.insert(id);

        let full = match &prepared.terrain {
            Ground::Streaming(initial) => {
                streams.insert(key.clone(), initial.upload(renderer, id)?);
                terrains.insert(path.clone(), (key, id));
                continue;
            }
            Ground::Full(full) => full,
            Ground::Server(_) => unreachable!("headless table"),
        };
        let changed = terrain_publish_group(full, &desc.chunks);
        let buffers = changed
            .iter()
            .map(|coord| {
                terrain_chunk_data(full, *coord)
                    .map_err(|error| RenderError::InvalidTerrain(format!("{path}: {error}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let chunks = buffers
            .iter()
            .map(|buffer| (buffer.coord, buffer.render_data()))
            .collect::<Vec<_>>();
        renderer
            .set_terrain_chunks(id, &chunks)
            .map_err(|error| RenderError::InvalidTerrain(format!("{path}: {error}")))?;
        terrains.insert(path.clone(), (key, id));
    }
    Ok(terrains)
}

/// Пути моделей всех уровней LOD у объектов сцены с `animator`.
fn skinned_model_paths(assets: &PreparedRenderAssets) -> HashSet<&str> {
    assets
        .objects
        .iter()
        .map(|(_, object)| object)
        .chain(assets.prefabs.values().flatten().flatten())
        .filter(|object| object.animated)
        .flat_map(|object| object.levels.iter())
        .map(|(path, _)| path.as_str())
        .collect()
}

/// Описание эмиттера с GPU-текстурой; текстура кэшируется вместе с текстурами сцены.
pub(crate) fn particle_desc(
    renderer: &mut Renderer,
    assets: MaterialAssetView<'_>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    source: &ParticleSource,
) -> Result<ParticleEmitterDesc, RenderError> {
    let texture = source
        .texture
        .as_ref()
        .map(|path| color_texture(renderer, assets, texture_cache, path))
        .transpose()?;
    Ok(particle_emitter_desc(&source.emitter, texture))
}

fn color_texture_key(path: &str) -> (String, TextureColorSpace, TextureRole) {
    (path.to_owned(), TextureColorSpace::Srgb, TextureRole::Color)
}

/// sRGB-текстура из PNG для частиц и проекторов, общая для всех объектов с этим путём. Сжатая
/// Lit-текстура того же PNG лежит в кэше отдельно.
pub(crate) fn color_texture(
    renderer: &mut Renderer,
    assets: MaterialAssetView<'_>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    path: &str,
) -> Result<TextureId, RenderError> {
    let data = assets.textures.get(path).ok_or(RenderError::InvalidState(
        "CPU-текстура отсутствует в таблице GPU-ресурсов",
    ))?;
    get_or_insert_gpu(&mut texture_cache.scene, color_texture_key(path), || {
        renderer.create_texture_with_color_space(
            data.width,
            data.height,
            &data.rgba,
            TextureColorSpace::Srgb,
        )
    })
}

/// Уровни LOD объекта. Без замены материала и текстуры переиспользуются меши модели; иначе для
/// каждой части берётся материал с заменами, одинаковые материалы создаются один раз.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_object_levels(
    renderer: &mut Renderer,
    assets: MaterialAssetView<'_>,
    gpu_models: &HashMap<String, Vec<(MeshId, MaterialId)>>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    mut material_dependencies: Option<&mut MaterialDependencyMap>,
    object: &ObjectModel,
) -> Result<Vec<Vec<(MeshId, MaterialId)>>, RenderError> {
    let mut levels = Vec::with_capacity(object.levels.len());
    for (model_path, replacement_texture) in &object.levels {
        let model_meshes = gpu_models.get(model_path).ok_or({
            RenderError::InvalidState("CPU-модель отсутствует в таблице GPU-ресурсов")
        })?;
        if object.material.is_none()
            && replacement_texture.is_none()
            && !object.material_slots.iter().any(Option::is_some)
        {
            levels.push(model_meshes.clone());
            continue;
        }
        let model = assets.model(model_path).ok_or({
            RenderError::InvalidState("CPU-модель отсутствует в таблице подготовленных ресурсов")
        })?;
        let mut draws = Vec::with_capacity(model_meshes.len());
        for (part_index, (source_mesh, (mesh_id, default_material))) in
            model.meshes.iter().zip(model_meshes).enumerate()
        {
            let slot = object
                .material_slots
                .get(part_index)
                .and_then(Option::as_ref);
            if slot.is_none() && object.material.is_none() && replacement_texture.is_none() {
                draws.push((*mesh_id, *default_material));
                continue;
            }
            let material_id = match slot {
                Some(path) => upload_material_slot(
                    renderer,
                    assets,
                    path,
                    &source_mesh.material,
                    replacement_texture.as_deref(),
                    object.material.as_ref(),
                    model_path,
                    model,
                    texture_cache,
                    shader_cache,
                    material_cache,
                    error_material,
                    material_dependencies.as_deref_mut(),
                )?,
                None => {
                    let resolved = resolve_material(
                        &source_mesh.material,
                        replacement_texture.as_deref(),
                        object.material.as_ref(),
                    );
                    upload_resolved_material(
                        renderer,
                        &resolved,
                        model_path,
                        model,
                        assets,
                        texture_cache,
                        material_cache,
                        None,
                        material_dependencies.as_deref_mut(),
                    )?
                }
            };
            draws.push((*mesh_id, material_id));
        }
        levels.push(draws);
    }
    Ok(levels)
}

/// Модель без геометрии для материалов, которые не принадлежат модели.
pub(crate) fn empty_model() -> Model {
    Model {
        lods: Vec::new(),
        meshes: Vec::new(),
        textures: Vec::new(),
        skeleton: None,
        animations: Vec::new(),
    }
}

/// Материалы лент объекта. Ленты не принадлежат модели, поэтому база — белый Lit без текстур.
#[allow(clippy::too_many_arguments)]
fn upload_ribbon_materials(
    renderer: &mut Renderer,
    assets: MaterialAssetView<'_>,
    paths: &RibbonPaths,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    material_dependencies: &mut MaterialDependencyMap,
) -> Result<RibbonMaterials, RenderError> {
    let model = empty_model();
    let mut upload = |path: &Option<String>| {
        path.as_ref()
            .map(|path| {
                upload_material_slot(
                    renderer,
                    assets,
                    path,
                    &ModelMaterial::default(),
                    None,
                    None,
                    "",
                    &model,
                    texture_cache,
                    shader_cache,
                    material_cache,
                    error_material,
                    Some(material_dependencies),
                )
            })
            .transpose()
    };
    let [spline_mesh, trail] = paths;
    Ok(RibbonMaterials {
        spline_mesh: upload(spline_mesh)?,
        trail: upload(trail)?,
    })
}

/// Создаёт GPU-материал или возвращает уже созданный для тех же входных данных. Короткоживущие
/// материалы записывают зависимости, чтобы вызывающий код мог освободить их вместе с материалом.
#[allow(clippy::too_many_arguments)]
fn upload_resolved_material(
    renderer: &mut Renderer,
    resolved: &ResolvedMaterial,
    model_path: &str,
    model: &Model,
    assets: MaterialAssetView<'_>,
    texture_cache: &mut GpuTextureCache<TextureId>,
    material_cache: &mut HashMap<String, MaterialId>,
    shader: Option<ShaderId>,
    material_dependencies: Option<&mut MaterialDependencyMap>,
) -> Result<MaterialId, RenderError> {
    let key = material_cache_key(model_path, resolved);
    if let Some(&material) = material_cache.get(&key) {
        return Ok(material);
    }
    let base_color_texture = upload_material_texture(
        renderer,
        Some(LitMap::Base),
        resolved.base_color_texture.as_ref(),
        TextureColorSpace::Srgb,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let metallic_roughness_texture = upload_material_texture(
        renderer,
        Some(LitMap::MetallicRoughness),
        resolved.metallic_roughness_texture.as_ref(),
        TextureColorSpace::Linear,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let normal_texture = upload_material_texture(
        renderer,
        Some(LitMap::Normal),
        resolved.normal_texture.as_ref(),
        TextureColorSpace::Linear,
        normal_texture_role(resolved),
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let emissive_texture = upload_material_texture(
        renderer,
        Some(LitMap::Emissive),
        resolved.emissive_texture.as_ref(),
        TextureColorSpace::Srgb,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let occlusion_texture = upload_material_texture(
        renderer,
        Some(LitMap::Occlusion),
        resolved.occlusion_texture.as_ref(),
        TextureColorSpace::Linear,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let roughness_texture = upload_material_texture(
        renderer,
        None,
        resolved.roughness_texture.as_ref(),
        TextureColorSpace::Linear,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let metallic_texture = upload_material_texture(
        renderer,
        None,
        resolved.metallic_texture.as_ref(),
        TextureColorSpace::Linear,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let height_texture = upload_material_texture(
        renderer,
        None,
        available_height(resolved.height_texture.as_ref(), |path| {
            assets.texture(path).is_some()
        }),
        TextureColorSpace::Linear,
        TextureRole::Color,
        model_path,
        model,
        assets,
        texture_cache,
    )?;
    let mut user_textures = [None; 8];
    for (slot, source) in resolved.user_texture_sources.iter().enumerate() {
        let Some(source) = source else { continue };
        let key = (source.path.clone(), source.color_space, TextureRole::Color);
        let data = assets.texture(&source.path).ok_or_else(|| {
            RenderError::InvalidTexture(format!(
                "ресурсная текстура /{} отсутствует или не загружена",
                source.path
            ))
        })?;
        user_textures[slot] = Some(get_or_insert_gpu(&mut texture_cache.scene, key, || {
            renderer.create_texture_with_color_space(
                data.width,
                data.height,
                &data.rgba,
                source.color_space,
            )
        })?);
    }
    let material = renderer.create_material(&Material {
        shader,
        user_values: resolved.user_values,
        texture_scales: resolved.texture_scales,
        user_textures,
        base_color: resolved.base_color,
        metallic: resolved.metallic,
        roughness: resolved.roughness,
        emissive: resolved.emissive,
        opacity: resolved.opacity,
        alpha_mode: resolved.alpha_mode,
        double_sided: resolved.double_sided,
        base_color_texture,
        metallic_roughness_texture,
        normal_texture,
        emissive_texture,
        occlusion_texture,
        roughness_texture,
        metallic_texture,
        height_texture,
        height_scale: resolved.height_scale,
        wetness: resolved.wetness,
        ripple_strength: resolved.ripple_strength,
        normal_scale: resolved.normal_scale,
        occlusion_strength: resolved.occlusion_strength,
        tree: resolved.tree,
    })?;
    if let Some(material_dependencies) = material_dependencies {
        let textures = [
            base_color_texture,
            metallic_roughness_texture,
            normal_texture,
            emissive_texture,
            occlusion_texture,
            roughness_texture,
            metallic_texture,
            height_texture,
        ]
        .into_iter()
        .flatten()
        .chain(user_textures.iter().flatten().copied())
        .collect();
        material_dependencies.insert(material, MaterialResourceDependencies { textures, shader });
    }
    material_cache.insert(key, material);
    Ok(material)
}

/// Ключ дедупликации GPU-материала: всё, что меняет результат, кроме исходника шейдера, который
/// однозначно задаётся `shader_path`. Текстуры модели адресуются индексом внутри модели,
/// поэтому путь модели входит в ключ.
fn material_cache_key(model_path: &str, resolved: &ResolvedMaterial) -> String {
    let without_source = ResolvedMaterial {
        shader_source: None,
        ..resolved.clone()
    };
    format!("{model_path}\n{without_source:?}")
}

#[allow(clippy::too_many_arguments)]
fn upload_material_slot(
    renderer: &mut Renderer,
    assets: MaterialAssetView<'_>,
    path: &str,
    model_material: &ModelMaterial,
    replacement_texture: Option<&str>,
    override_material: Option<&MaterialOverride>,
    model_path: &str,
    model: &Model,
    texture_cache: &mut GpuTextureCache<TextureId>,
    shader_cache: &mut HashMap<String, Result<ShaderId, String>>,
    material_cache: &mut HashMap<String, MaterialId>,
    error_material: &mut Option<MaterialId>,
    material_dependencies: Option<&mut MaterialDependencyMap>,
) -> Result<MaterialId, RenderError> {
    let resolved = assets
        .material_asset(path)
        .ok_or_else(|| format!("материал /{path} не был подготовлен"))
        .and_then(|result| result.as_ref().map_err(Clone::clone))
        .and_then(|material| {
            let shader = material
                .shader
                .as_ref()
                .map(|shader_path| {
                    assets
                        .shader_asset(shader_path.as_str())
                        .ok_or_else(|| format!("шейдер /{} не был подготовлен", shader_path))?
                        .as_ref()
                        .map_err(Clone::clone)
                })
                .transpose()?;
            resolve_material_asset(
                model_material,
                path,
                material,
                shader,
                replacement_texture,
                override_material,
            )
        });
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(error) => {
            log::error!("[material] /{path}: {error}; используется материал ошибки");
            return upload_error_material(renderer, error_material);
        }
    };
    let shader = if let (Some(shader_path), Some(source)) =
        (&resolved.shader_path, &resolved.shader_source)
    {
        let result = shader_cache.entry(shader_path.clone()).or_insert_with(|| {
            renderer
                .create_surface_shader(source)
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(shader) => Some(*shader),
            Err(error) => {
                log::error!(
                    "[material] /{path}: не удалось скомпилировать /{shader_path}: {error}; используется материал ошибки"
                );
                return upload_error_material(renderer, error_material);
            }
        }
    } else {
        None
    };
    match upload_resolved_material(
        renderer,
        &resolved,
        model_path,
        model,
        assets,
        texture_cache,
        material_cache,
        shader,
        material_dependencies,
    ) {
        Ok(material) => Ok(material),
        Err(error) => {
            log::error!("[material] /{path}: {error}; используется материал ошибки");
            upload_error_material(renderer, error_material)
        }
    }
}

fn upload_error_material(
    renderer: &mut Renderer,
    cached: &mut Option<MaterialId>,
) -> Result<MaterialId, RenderError> {
    if let Some(material) = cached {
        return Ok(*material);
    }
    let material = renderer.create_material(&Material {
        base_color: [1.0, 0.0, 1.0],
        ..Material::default()
    })?;
    *cached = Some(material);
    Ok(material)
}

/// Роль слота `normal_texture`: `Normal` только у встроенного Lit, пользовательский шейдер — `Color`.
pub(crate) fn normal_texture_role(resolved: &ResolvedMaterial) -> TextureRole {
    if resolved.shader_path.is_none() {
        TextureRole::Normal
    } else {
        TextureRole::Color
    }
}

#[allow(clippy::too_many_arguments)]
fn upload_material_texture(
    renderer: &mut Renderer,
    map: Option<LitMap>,
    source: Option<&MaterialTextureSource>,
    color_space: TextureColorSpace,
    role: TextureRole,
    model_path: &str,
    model: &Model,
    assets: MaterialAssetView<'_>,
    texture_cache: &mut GpuTextureCache<TextureId>,
) -> Result<Option<TextureId>, RenderError> {
    let Some(source) = source else {
        return Ok(None);
    };
    if let Some((key, t)) = assets
        .normal_chains
        .cooked
        .get(model_path, source, map)
        .or_else(|| {
            assets
                .fallback
                .and_then(|a| a.normal_chains.cooked.get(model_path, source, map))
        })
    {
        return get_or_insert_gpu(&mut texture_cache.cooked, key, || {
            renderer.create_lit_texture(t)
        })
        .map(Some);
    }
    // Цепочка забирается только при создании GPU-текстуры (промах кэша).
    let texture_id = match source {
        MaterialTextureSource::Cooked(_) => {
            return Err(RenderError::InvalidState("missing cooked Lit texture"));
        }
        MaterialTextureSource::Model(index) => {
            let key = (model_path.to_owned(), *index, color_space, role);
            let texture = model.textures.get(*index).ok_or_else(|| {
                RenderError::InvalidTexture(format!(
                    "модель {model_path:?} ссылается на отсутствующую текстуру {index}"
                ))
            })?;
            get_or_insert_gpu(&mut texture_cache.model, key, || {
                let chain = (role == TextureRole::Normal)
                    .then(|| assets.normal_chain(model_path, source))
                    .flatten();
                create_material_texture(renderer, texture, color_space, role, chain)
            })?
        }
        MaterialTextureSource::Scene(path) => {
            let key = (path.clone(), color_space, role);
            let texture = assets.texture(path).ok_or({
                RenderError::InvalidState("CPU-текстура отсутствует в таблице GPU-ресурсов")
            })?;
            get_or_insert_gpu(&mut texture_cache.scene, key, || {
                let chain = (role == TextureRole::Normal)
                    .then(|| assets.normal_chain(model_path, source))
                    .flatten();
                create_material_texture(renderer, texture, color_space, role, chain)
            })?
        }
    };
    Ok(Some(texture_id))
}

/// GPU-текстура материала: готовая mip-цепочка normal map загружается без вычислений, иначе
/// цепочка строится здесь (путь для текстур без подготовленной цепочки).
fn create_material_texture(
    renderer: &mut Renderer,
    texture: &TextureData,
    color_space: TextureColorSpace,
    role: TextureRole,
    chain: Option<NormalMipChain>,
) -> Result<TextureId, RenderError> {
    match chain {
        Some(chain) => renderer.create_texture_from_mip_chain(&chain),
        None => renderer.create_texture_with_role(
            texture.width,
            texture.height,
            &texture.rgba,
            color_space,
            role,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ColorLutGpu, CubeLut, GpuTextureCache, Ground, LoadError, MaterialAssetView,
        MaterialTextureSource, NormalChains, PreparedMaterialAssets, PreparedPrefabs,
        PreparedScene, ScreenShaderGpu, color_lut_paths, get_or_insert_gpu, load_color_luts,
        load_scene, load_screen_shader_sources, material_cache_key, normal_texture_role,
        prepare_scene_with_loaders_interruptible, prepare_scene_with_model_loader,
        resolve_material, resolve_material_asset, screen_shader_paths, upload_color_luts,
        upload_screen_shaders,
    };
    use engine_assets::{Assets, Model, ModelAlphaMode, ModelMaterial, ModelMesh, TextureData};
    use engine_files::VirtualPath;
    use engine_physics::BodyKind;
    use engine_project::PhysicsSettings;
    use engine_render::{
        AlphaMode, EnvironmentSource, RenderError, TextureColorSpace, TextureRole,
    };
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::{
        MaterialAlphaMode, MaterialAsset, MaterialOverride, PrefabTemplate, SceneDocument,
        ShaderAsset, World,
    };
    use engine_script::{
        Key, MouseButton, PrefabCatalog, PrefabKind, PrefabRequest, PrefabSpec, ScriptEventLevel,
        ScriptHost, ScriptInput, ScriptLibrary, ScriptLoadOptions, ScriptTime,
    };
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    struct TempProject(PathBuf);

    impl TempProject {
        fn new() -> Self {
            let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "rve-runtime-scene-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn write(&self, path: &str, bytes: &[u8]) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct LooseResources {
        system: ResourceSystem,
        assets: Assets,
    }

    impl LooseResources {
        fn new(root: &Path) -> Self {
            let system = ResourceSystem::start(ResourceConfig {
                root: root.to_owned(),
                source_mode: SourceMode::Loose,
                worker_count: 1,
                ..ResourceConfig::default()
            })
            .unwrap();
            let assets = Assets::with_resources(system.handle());
            Self { system, assets }
        }
    }

    impl Drop for LooseResources {
        fn drop(&mut self) {
            let _ = self.system.shutdown();
        }
    }

    struct DemoSceneReferenceProbe;

    impl rve_sdk::Script for DemoSceneReferenceProbe {}

    fn demo_scene_reference_probe(_: &rve_sdk::Params) -> Result<Box<dyn rve_sdk::Script>, String> {
        Ok(Box::new(DemoSceneReferenceProbe))
    }

    fn demo_scene_script_library() -> ScriptLibrary {
        let module = rve_sdk::script_module! {
            "SceneReferenceProbe" => demo_scene_reference_probe,
        };
        // SAFETY: the SDK macro keeps the module and descriptor table in static storage.
        unsafe { ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap()
    }

    const CAMERA_SCENE: &str = r#"
[[objects]]
id = "camera"
[objects.camera]
"#;

    fn camera_settings_scene(two_cameras: bool) -> String {
        let second = if two_cameras {
            "\n[[objects]]\nid = \"second\"\n[objects.camera]\nsettings = \"/cameras/shared.camerasettings\"\n"
        } else {
            ""
        };
        format!(
            "[[assets]]\npath = \"/cameras/shared.camerasettings\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = {two_cameras}\nsettings = \"/cameras/shared.camerasettings\"\n{second}"
        )
    }

    fn scene_with_lite_script() -> String {
        format!(
            "[[assets]]\npath = \"scripts/main.lua\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"scripted\"\n[[objects.lite_scripts]]\npath = \"scripts/main.lua\"\n"
        )
    }

    #[test]
    fn load_scene_accepts_a_scene_without_meshes_from_loose_resources() {
        let project = TempProject::new();
        project.write("scene.rvescene", CAMERA_SCENE.as_bytes());
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert!(prepared.render_assets.models.is_empty());
        assert!(prepared.render_assets.objects.is_empty());
        assert!(prepared.sources.is_empty());
    }

    #[test]
    fn load_scene_builds_the_catalog_from_declared_sound_events() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!("[[assets]]\npath = \"/audio/step.rvesound\"\n[[assets]]\npath = \"/audio/missing.rvemix\"\n{CAMERA_SCENE}").as_bytes(),
        );
        project.write(
            "audio/step.rvesound",
            b"group = \"effects\"\nmix = \"/audio/duck.rvemix\"\nroot = { clip = { path = \"/audio/step.wav\" } }\n",
        );
        project.write("audio/duck.rvemix", b"[groups.music]\nvolume_db = -8.0\n");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert!(prepared.sound_events.get("audio/step.rvesound").is_some());
        assert_eq!(
            prepared
                .sound_events
                .get_mix_shared("audio/duck.rvemix")
                .unwrap()
                .group(engine_scene::AudioGroup::Music)
                .unwrap()
                .volume_db,
            -8.0
        );
        assert!(
            prepared
                .sound_events
                .mix_failure("audio/missing.rvemix")
                .is_some()
        );

        let invalid_project = TempProject::new();
        invalid_project.write(
            "scene.rvescene",
            format!("[[assets]]\npath = \"/audio/step.rvesound\"\n{CAMERA_SCENE}").as_bytes(),
        );
        invalid_project.write("audio/step.rvesound", b"root = { unknown = {} }\n");
        let invalid_resources = LooseResources::new(invalid_project.root());
        let error = load_scene(
            &invalid_resources.system.handle(),
            &invalid_resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("audio/step.rvesound"), "{error}");
    }

    #[test]
    fn physics_scene_is_built_from_loaded_world_before_runtime_startup() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!(
                "{CAMERA_SCENE}\n[[objects]]\nid = \"body\"\n[objects.transform]\nscale = [0.0, 0.0, 0.0]\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\n"
            )
            .as_bytes(),
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();

        let geometry = prepared.physics_geometry();
        let error = prepared
            .build_physics(&geometry, &PhysicsSettings::default())
            .err()
            .expect("zero-scale collider should fail physics prebuild");
        assert!(error.contains("scale"), "{error}");
    }

    #[test]
    fn demo_game_scenes_load_and_build_physics_without_gpu() {
        let assets = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/demo-game/Assets"
        ));
        let resources = LooseResources::new(assets);
        let handle = resources.system.handle();
        for scene in [
            "/scenes/physics.rvescene",
            "/scenes/main.rvescene",
            "/scenes/second.rvescene",
            "/scenes/terrain.rvescene",
        ] {
            let prepared = load_scene(&handle, &resources.assets, scene, true)
                .unwrap_or_else(|error| panic!("{scene}: {error}"));
            let geometry = prepared.physics_geometry();
            let (driver, sync) = prepared
                .build_physics(&geometry, &PhysicsSettings::default())
                .unwrap_or_else(|error| panic!("{scene}: {error}"));
            if scene == "/scenes/terrain.rvescene" {
                let ground = prepared.world.handle("terrain").unwrap();
                assert_eq!(sync.terrain_bindings()[&ground].len(), 4);
                assert_eq!(sync.bindings().len(), 6); // Four crates, ball and player.
                assert_eq!(
                    sync.bindings()
                        .iter()
                        .filter(|body| body.kind == BodyKind::Dynamic)
                        .count(),
                    5
                );
                let streamed = &prepared.render_assets.terrains["terrain/hills.rveterrain"].terrain;
                let reference = load_scene(&handle, &resources.assets, scene, false).unwrap();
                let Ground::Full(terrain) =
                    &reference.render_assets.terrains["terrain/hills.rveterrain"].terrain
                else {
                    panic!("headless scene needs full terrain");
                };
                assert_eq!(streamed.desc(), terrain.desc());
                assert_eq!(terrain.desc().foliage_types.len(), 2);
                assert_eq!(terrain.desc().foliage_types[0].name, "Grass");
                assert_eq!(terrain.desc().foliage_types[1].name, "Bush");
                assert_eq!(prepared.world.wind().strength, 3.0);
                let controller = prepared
                    .world
                    .object_by_id("player")
                    .unwrap()
                    .character_controller
                    .as_ref()
                    .unwrap();
                let slope = |x: f64| {
                    ((terrain.height_at(x, 56.0).unwrap() - terrain.height_at(x, 56.25).unwrap())
                        / 0.25)
                        .atan()
                        .to_degrees()
                };
                assert!(slope(58.0) > 15.0 && slope(58.0) < f64::from(controller.max_slope_deg));
                assert!(slope(70.0) > f64::from(controller.max_slope_deg));
                assert!(terrain.height_at(84.0, 46.0).unwrap() > 6.9);
                let snapshot = driver.world().query_snapshot().unwrap();
                for x in [-0.1_f32, 0.1] {
                    let ray = engine_physics::Ray::new(
                        glam::Vec3::new(x, 30.0, -1.0),
                        -glam::Vec3::Y,
                        60.0,
                    )
                    .unwrap();
                    let hit = snapshot
                        .raycast(&ray, engine_physics::QueryFilter::default())
                        .unwrap()
                        .unwrap();
                    assert_eq!(sync.object_for_body(hit.body), Some(ground));
                    let height = terrain.height_at(f64::from(x) + 64.0, 63.0).unwrap();
                    assert!((hit.point.to_meters().y - height).abs() < 1e-4);
                }
                engine_script::ScriptHost::load(&prepared.world, scene, &prepared.sources, None)
                    .unwrap();
            }
        }

        let prepared =
            load_scene(&handle, &resources.assets, "/scenes/joints.rvescene", true).unwrap();
        let geometry = prepared.physics_geometry();
        let (_, mut sync) = prepared
            .build_physics(&geometry, &PhysicsSettings::default())
            .unwrap();
        let joints = sync.sync_joints(&prepared.world, false);
        assert_eq!(joints.len(), 5, "{joints:?}");
        engine_script::ScriptHost::load(
            &prepared.world,
            "/scenes/joints.rvescene",
            &prepared.sources,
            None,
        )
        .unwrap();

        let prepared =
            load_scene(&handle, &resources.assets, "/scenes/physics.rvescene", true).unwrap();
        let resolved = |id: &str| {
            prepared
                .world
                .object_by_id(id)
                .and_then(|object| object.collider.as_ref()?.resolved_material)
        };
        assert_eq!(resolved("ice-pad").map(|m| m.static_friction), Some(0.05));
        assert_eq!(resolved("rubber-ball").map(|m| m.bounciness), Some(0.9));
        let library = demo_scene_script_library();
        engine_script::ScriptHost::load(
            &prepared.world,
            "/scenes/physics.rvescene",
            &prepared.sources,
            Some(&library),
        )
        .unwrap_or_else(|error| panic!("physics scripts: {error}"));
        let geometry = prepared.physics_geometry();
        let (_, sync) = prepared
            .build_physics(&geometry, &PhysicsSettings::default())
            .unwrap();
        // 11 статических коллайдеров (с ледяной площадкой), 4 монеты-триггера, 4 ящика, ящик на льду,
        // мяч и 1 персонаж.
        let bindings = sync.bindings();
        assert_eq!(bindings.len(), 22);
        assert_eq!(
            bindings
                .iter()
                .filter(|binding| binding.kind == BodyKind::Dynamic)
                .count(),
            6
        );
        assert_eq!(
            bindings
                .iter()
                .filter(|binding| binding.character_controller.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn demo_game_fast_prefabs_register_for_spawning_and_their_scripts_load() {
        let assets = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/demo-game/Assets"
        ));
        let resources = LooseResources::new(assets);
        let handle = resources.system.handle();
        let prepared =
            load_scene(&handle, &resources.assets, "/scenes/physics.rvescene", true).unwrap();

        for path in ["prefabs/bullet.rveprefab", "prefabs/bullet_hole.rveprefab"] {
            assert!(prepared.prefabs.templates.contains_key(path), "{path}");
        }
        let hole = prepared
            .prefabs
            .catalog
            .get("prefabs/bullet_hole.rveprefab")
            .unwrap();
        assert_eq!(hole.kind, PrefabKind::Fast);
        assert_eq!(hole.max_instances, Some(100));
        let bullet = prepared
            .prefabs
            .catalog
            .get("prefabs/bullet.rveprefab")
            .unwrap();
        assert_eq!(bullet.max_instances, None);
        // Тяжёлый префаб не входит в быстрые: он грузится по rve.prefabs.load.
        assert!(
            prepared
                .prefabs
                .catalog
                .get("prefabs/tower.rveprefab")
                .is_none()
        );

        // Регистрация компилирует Lua пули и проверяет её params до старта сцены.
        let library = demo_scene_script_library();
        ScriptHost::load_with_options(
            &prepared.world,
            "/scenes/physics.rvescene",
            &prepared.sources,
            Some(&library),
            ScriptLoadOptions {
                prefabs: prepared.prefabs.catalog.clone(),
                ..ScriptLoadOptions::default()
            },
        )
        .unwrap_or_else(|error| panic!("demo prefab scripts: {error}"));
    }

    /// Стрельба и башня демо-игры как в runtime: быстрые префабы регистрируются у хоста, тяжёлые
    /// приходят из `prefabs.rveprefabs`, действия — из `project.rveproject`. Столкновение пули не
    /// моделируется: его проверяет тест скрипта пули в engine-script.
    #[test]
    fn demo_game_shooter_spawns_bullets_and_requests_the_tower_prefab() {
        let demo = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/demo-game"
        ));
        let resources = LooseResources::new(&demo.join("Assets"));
        let handle = resources.system.handle();
        let mut prepared =
            load_scene(&handle, &resources.assets, "/scenes/physics.rvescene", true).unwrap();
        let project = engine_project::ProjectSettings::parse(
            &fs::read_to_string(demo.join("project.rveproject")).unwrap(),
        )
        .unwrap();
        let heavy =
            engine_project::PrefabCatalogFile::load(demo.join("prefabs.rveprefabs")).unwrap();
        crate::add_heavy_prefabs(&mut prepared.prefabs.catalog, &heavy).unwrap();
        let library = demo_scene_script_library();
        let mut host = ScriptHost::load_with_options(
            &prepared.world,
            &prepared.name,
            &prepared.sources,
            Some(&library),
            ScriptLoadOptions {
                input: project.input,
                prefabs: prepared.prefabs.catalog.clone(),
                ..ScriptLoadOptions::default()
            },
        )
        .unwrap();
        // Канвас HUD сцены открывается скриптами: документы регистрируются, как при старте runtime.
        crate::game_ui::UiRegistry::default()
            .register(&mut host, &prepared.ui)
            .unwrap();
        for (path, template) in &prepared.prefabs.templates {
            host.register_prefab(
                &prepared.world,
                path,
                Arc::clone(template),
                &prepared.sources,
            )
            .unwrap_or_else(|error| panic!("{path}: {error}"));
        }
        // Контроллер игрока читает физику, поэтому снимок и привязки строятся как при старте runtime.
        let geometry = prepared.physics_geometry();
        let (driver, sync) = prepared.build_physics(&geometry, &project.physics).unwrap();
        let initialization =
            engine_physics::PhysicsInitialization::from_prebuilt(&driver, sync.bindings().to_vec())
                .unwrap();
        host.set_physics_snapshot_with_sync(initialization.result.snapshot, &sync);
        let errors = |host: &mut ScriptHost| -> Vec<String> {
            host.drain_events()
                .into_iter()
                .filter(|event| event.level == ScriptEventLevel::Error)
                .map(|event| event.message)
                .collect()
        };
        let time = |frame: u64| ScriptTime {
            elapsed: frame as f64 / 60.0,
            frame,
        };

        // Кнопка fire из проекта: пуля вылетает из камеры, объект получает id `bullet@N`.
        let mut fire = ScriptInput::default();
        fire.set_mouse_button(MouseButton::Left, true);
        host.set_input(fire);
        host.update(&mut prepared.world, 1.0 / 60.0, time(1));
        let fired = errors(&mut host);
        assert!(fired.is_empty(), "{fired:?}");
        let bullets = prepared
            .world
            .objects()
            .iter()
            .filter(|object| object.id.starts_with("bullet@"))
            .count();
        assert_eq!(bullets, 1);

        // Кнопка spawn_heavy из проекта: башня запрашивает загрузку тяжёлого префаба.
        let mut tower = ScriptInput::default();
        tower.set_key(Key::T, true);
        host.set_input(tower);
        host.update(&mut prepared.world, 1.0 / 60.0, time(2));
        let towers = errors(&mut host);
        assert!(towers.is_empty(), "{towers:?}");
        assert_eq!(
            host.drain_world_changes().prefab_requests,
            [PrefabRequest::Load("prefabs/tower.rveprefab".to_owned())]
        );
    }

    #[test]
    fn load_scene_reports_a_missing_lua_source_from_loose_resources() {
        let project = TempProject::new();
        project.write("scene.rvescene", scene_with_lite_script().as_bytes());
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("scripts/main.lua"));
    }

    #[test]
    fn load_scene_rejects_a_lua_source_that_is_not_utf8() {
        let project = TempProject::new();
        project.write("scene.rvescene", scene_with_lite_script().as_bytes());
        project.write("scripts/main.lua", &[0xff, 0xfe]);
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("исходник должен быть UTF-8"));
    }

    #[test]
    fn load_scene_expands_prefab_instances_through_the_resource_handle() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"/prefabs/spinner.rveprefab\"\n{CAMERA_SCENE}\n[[instances]]\nid = \"spinner1\"\nprefab = \"/prefabs/spinner.rveprefab\"\n[[instances.overrides]]\ntarget = \"blade\"\nlite_params = [{{ path = \"/scripts/spin.lua\", params = {{ speed = 2 }} }}]\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        project.write(
            "prefabs/spinner.rveprefab",
            b"[[assets]]\npath = \"/scripts/spin.lua\"\n[[objects]]\nid = \"hub\"\n[[objects]]\nid = \"blade\"\nparent = \"hub\"\n[[objects.lite_scripts]]\npath = \"/scripts/spin.lua\"\n",
        );
        project.write("scripts/spin.lua", b"return {}\n");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let blade = prepared.world.handle("spinner1.blade").unwrap();
        let object = prepared.world.object(blade).unwrap();
        assert_eq!(
            object.lite_scripts[0].params["speed"],
            engine_scene::ParamValue::Int(2)
        );
        assert!(prepared.world.handle("spinner1").is_some());
        assert!(prepared.sources.contains_key("scripts/spin.lua"));
    }

    #[test]
    fn load_scene_prepares_hdr_environment_assets_of_scene_objects() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"/environment/sky.hdr\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"sky\"\n[objects.environment]\nhdr = \"/environment/sky.hdr\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        project.write(
            "environment/sky.hdr",
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x80\x80\x80\x81\x40\x60\x80\x82",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let EnvironmentSource::Equirect { width, height, rgb } = prepared
            .render_assets
            .environments
            .get("environment/sky.hdr")
            .unwrap()
            .as_ref()
        else {
            panic!("HDR environment should be prepared as an equirectangular image");
        };
        assert_eq!((*width, *height), (2, 1));
        assert_eq!(rgb.len(), 6);
        assert!(
            prepared
                .world
                .object_by_id("sky")
                .unwrap()
                .environment
                .is_some()
        );
    }

    #[test]
    fn load_scene_reports_a_missing_prefab() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"/prefabs/gone.rveprefab\"\n{CAMERA_SCENE}\n[[instances]]\nid = \"x\"\nprefab = \"/prefabs/gone.rveprefab\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("gone.rveprefab"), "{error}");
    }

    #[test]
    fn load_scene_rejects_an_invalid_scene_from_loose_resources() {
        let project = TempProject::new();
        project.write("scene.rvescene", b"objects = [");
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("scene.rvescene"));
    }

    fn physics_material_scene() -> String {
        format!(
            "[[assets]]\npath = \"/materials/ice.rvephysmat\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"ball\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\nmaterial = \"/materials/ice.rvephysmat\"\n"
        )
    }

    #[test]
    fn declared_rvemat_without_a_slot_is_prepared_so_set_material_can_use_it() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!(
                "[[assets]]\npath = \"/materials/spare.rvemat\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"lamp\"\n[objects.point_light]\n"
            )
            .as_bytes(),
        );
        project.write("materials/spare.rvemat", b"");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert!(
            prepared
                .render_assets
                .material_assets
                .get("materials/spare.rvemat")
                .is_some_and(Result::is_ok),
            "{:?}",
            prepared
                .render_assets
                .material_assets
                .keys()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn prefab_material_view_resolves_scene_declared_materials() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!("[[assets]]\npath = \"/materials/gold.rvemat\"\n{CAMERA_SCENE}").as_bytes(),
        );
        project.write("materials/gold.rvemat", b"");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let prefab_assets = PreparedMaterialAssets::default();
        let view = MaterialAssetView::from_prefab(&prefab_assets, Some(&prepared.render_assets));

        assert!(
            view.material_asset("materials/gold.rvemat")
                .is_some_and(Result::is_ok)
        );
    }

    #[test]
    fn load_scene_resolves_collider_physics_materials_from_assets() {
        let project = TempProject::new();
        project.write("scene.rvescene", physics_material_scene().as_bytes());
        project.write(
            "materials/ice.rvephysmat",
            b"static_friction = 0.05\nbounciness = 0.9\n",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let collider = prepared
            .world
            .object_by_id("ball")
            .and_then(|object| object.collider.as_ref())
            .unwrap();
        let resolved = collider.resolved_material.unwrap();
        assert_eq!(resolved.static_friction, 0.05);
        assert_eq!(resolved.bounciness, 0.9);
    }

    #[test]
    fn load_scene_rejects_a_missing_or_invalid_physics_material() {
        let project = TempProject::new();
        project.write("scene.rvescene", physics_material_scene().as_bytes());
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("materials/ice.rvephysmat"), "{error}");

        project.write("materials/ice.rvephysmat", b"static_friction = -1.0\n");
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("static_friction"), "{error}");
    }

    #[test]
    fn load_scene_rejects_a_missing_camera_settings_asset() {
        let project = TempProject::new();
        let source = camera_settings_scene(false);
        project.write("scene.rvescene", source.as_bytes());
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("cameras/shared.camerasettings"));
    }

    #[test]
    fn load_scene_rejects_camera_settings_that_are_not_utf8_or_valid_toml() {
        let project = TempProject::new();
        let source = camera_settings_scene(false);
        project.write("scene.rvescene", source.as_bytes());
        project.write("cameras/shared.camerasettings", &[0xff, 0xfe]);
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("cameras/shared.camerasettings"));
        assert!(error.contains("UTF-8"));
        let project = TempProject::new();
        project.write("scene.rvescene", source.as_bytes());
        project.write("cameras/shared.camerasettings", b"[projection\nfov = 45");
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("cameras/shared.camerasettings"));
    }

    #[test]
    fn cameras_sharing_a_settings_asset_receive_the_same_validated_settings() {
        let project = TempProject::new();
        let source = camera_settings_scene(true);
        project.write("scene.rvescene", source.as_bytes());
        project.write(
            "cameras/shared.camerasettings",
            b"[projection]\nfov_deg = 42.0\nnear = 0.2\nfar = 250.0\n",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        for id in ["camera", "second"] {
            let world = &prepared.world;
            let handle = world.handle(id).unwrap();
            assert_eq!(
                world.camera_settings(handle).unwrap().projection.fov_deg,
                42.0
            );
            assert_eq!(world.camera_settings(handle).unwrap().projection.near, 0.2);
        }
    }

    /// Сцена с двумя камерами, которые ссылаются на общий шейдер; `broken` и `missing` — плохие пути.
    fn screen_shader_scene() -> &'static str {
        "[[assets]]\npath = \"/fx/vhs.glsl\"\n[[assets]]\npath = \"/fx/broken.glsl\"\n[[assets]]\npath = \"/fx/missing.glsl\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects.camera.screen_shaders]]\nshader = \"/fx/vhs.glsl\"\nstage = \"after_post\"\n[[objects.camera.screen_shaders]]\nshader = \"/fx/broken.glsl\"\nstage = \"before_post\"\n[[objects]]\nid = \"second\"\n[objects.camera]\n[[objects.camera.screen_shaders]]\nshader = \"/fx/vhs.glsl\"\nstage = \"after_post\"\n[[objects.camera.screen_shaders]]\nshader = \"/fx/missing.glsl\"\nstage = \"after_post\"\n"
    }

    /// Создание LUT без GPU: LUT стороны 3 отклоняется, остальные получают номер создания.
    #[derive(Default)]
    struct FakeLutGpu {
        created: Vec<u32>,
    }

    impl ColorLutGpu for FakeLutGpu {
        type Lut = usize;

        fn create_color_lut(&mut self, lut: &CubeLut) -> Result<usize, RenderError> {
            self.created.push(lut.size());
            if lut.size() == 3 {
                return Err(RenderError::InvalidConfig("тестовая ошибка LUT"));
            }
            Ok(self.created.len())
        }
    }

    fn cube_source(size: u32) -> String {
        let mut source = format!("LUT_3D_SIZE {size}\n");
        for _ in 0..size.pow(3) {
            source.push_str("0.5 0.5 0.5\n");
        }
        source
    }

    #[test]
    fn color_luts_of_camera_post_processes_are_read_once_and_bad_luts_are_skipped() {
        let project = TempProject::new();
        let camera = |id: &str, post: &str| {
            let active = id == "a";
            format!(
                "[[objects]]\nid = \"{id}\"\n[objects.camera]\nactive = {active}\npost_process = \"/post/{post}.postprocess\"\n"
            )
        };
        let scene = format!(
            "[[assets]]\npath = \"/post/film.postprocess\"\n[[assets]]\npath = \"/post/odd.postprocess\"\n[[assets]]\npath = \"/post/broken.postprocess\"\n[[assets]]\npath = \"/post/missing.postprocess\"\n{}{}{}{}{}",
            camera("a", "film"),
            camera("b", "film"),
            camera("c", "odd"),
            camera("d", "broken"),
            camera("e", "missing"),
        );
        project.write("scene.rvescene", scene.as_bytes());
        let post =
            |lut: &str| format!("[color_grading]\nenabled = true\nlut = \"/luts/{lut}.cube\"\n");
        project.write("post/film.postprocess", post("film").as_bytes());
        project.write("post/odd.postprocess", post("odd").as_bytes());
        project.write("post/broken.postprocess", post("broken").as_bytes());
        project.write("post/missing.postprocess", post("missing").as_bytes());
        project.write("luts/film.cube", cube_source(2).as_bytes());
        project.write("luts/odd.cube", cube_source(3).as_bytes());
        project.write("luts/broken.cube", b"LUT_1D_SIZE 2\n");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert_eq!(
            color_lut_paths(&prepared.world)
                .into_iter()
                .collect::<Vec<_>>(),
            [
                "luts/broken.cube",
                "luts/film.cube",
                "luts/missing.cube",
                "luts/odd.cube"
            ],
            "пути всех камер без повторов"
        );
        let luts = load_color_luts(&resources.system.handle(), &prepared.world);
        assert_eq!(
            luts.keys().map(String::as_str).collect::<Vec<_>>(),
            ["luts/film.cube", "luts/odd.cube"],
            "нечитаемая и неразборчивая LUT пропущены"
        );
        let mut gpu = FakeLutGpu::default();
        let ids = upload_color_luts(&mut gpu, &luts);
        assert_eq!(gpu.created.len(), 2, "каждый путь создаётся один раз");
        assert!(ids.contains_key("luts/film.cube"));
        assert!(
            !ids.contains_key("luts/odd.cube"),
            "ошибка GPU пропускает LUT"
        );
    }

    /// Создание шейдеров без GPU: `broken` отклоняется, остальные получают номер создания.
    #[derive(Default)]
    struct FakeScreenGpu {
        created: Vec<String>,
    }

    impl ScreenShaderGpu for FakeScreenGpu {
        type Shader = usize;

        fn create_screen_shader(&mut self, source: &str) -> Result<usize, RenderError> {
            self.created.push(source.to_owned());
            if source.contains("broken") {
                return Err(RenderError::InvalidConfig("тестовая ошибка компиляции"));
            }
            Ok(self.created.len())
        }
    }

    #[test]
    fn screen_shader_sources_are_read_once_per_path_and_bad_shaders_are_skipped() {
        let project = TempProject::new();
        project.write("scene.rvescene", screen_shader_scene().as_bytes());
        project.write(
            "fx/vhs.glsl",
            b"vec3 rve_shade(vec2 uv) { return rve_sample(uv).rgb; }",
        );
        project.write("fx/broken.glsl", b"broken");
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert_eq!(
            screen_shader_paths(&prepared.world)
                .into_iter()
                .collect::<Vec<_>>(),
            ["fx/broken.glsl", "fx/missing.glsl", "fx/vhs.glsl"],
            "пути всех камер без повторов"
        );
        let sources = load_screen_shader_sources(&resources.system.handle(), &prepared.world);
        assert_eq!(
            sources.keys().map(String::as_str).collect::<Vec<_>>(),
            ["fx/broken.glsl", "fx/vhs.glsl"],
            "нечитаемый файл пропущен"
        );
        let mut gpu = FakeScreenGpu::default();
        let ids = upload_screen_shaders(&mut gpu, &sources);
        assert_eq!(gpu.created.len(), 2, "каждый путь компилируется один раз");
        assert!(ids.contains_key("fx/vhs.glsl"));
        assert!(
            !ids.contains_key("fx/broken.glsl"),
            "ошибка компиляции пропускает шейдер"
        );
    }

    fn post_process_scene(second_camera: bool) -> String {
        let second = if second_camera {
            "\n[[objects]]\nid = \"second\"\n[objects.camera]\npost_process = \"/post/shared.postprocess\"\n"
        } else {
            ""
        };
        format!(
            "[[assets]]\npath = \"/post/shared.postprocess\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\npost_process = \"/post/shared.postprocess\"\n{second}"
        )
    }

    #[test]
    fn cameras_sharing_a_postprocess_asset_receive_its_settings_and_legacy_color_is_the_fallback() {
        let project = TempProject::new();
        project.write("scene.rvescene", post_process_scene(true).as_bytes());
        project.write(
            "post/shared.postprocess",
            b"[bloom]\nenabled = true\nintensity = 2.0\n",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        for id in ["camera", "second"] {
            let handle = prepared.world.handle(id).unwrap();
            let post = prepared.world.post_process(handle).unwrap();
            assert!(post.bloom.enabled);
            assert_eq!(post.bloom.intensity, 2.0);
        }

        // Камера без файла постобработки берёт exposure из устаревшего блока [color].
        let legacy = TempProject::new();
        legacy.write("scene.rvescene", camera_settings_scene(false).as_bytes());
        legacy.write(
            "cameras/shared.camerasettings",
            b"[color]\nexposure_ev = 1.5\ntonemapper = \"none\"\n",
        );
        let resources = LooseResources::new(legacy.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let handle = prepared.world.handle("camera").unwrap();
        let post = prepared.world.post_process(handle).unwrap();
        assert_eq!(post.exposure.ev, 1.5);
        assert_eq!(post.tonemapping.tonemapper, engine_scene::Tonemapper::None);
    }

    #[test]
    fn postprocess_file_errors_name_the_file() {
        for (bytes, expected) in [
            (&[0xff_u8, 0xfe][..], "not utf-8"),
            (&b"[bloom\nintensity = 2"[..], "bloom"),
        ] {
            let project = TempProject::new();
            project.write("scene.rvescene", post_process_scene(false).as_bytes());
            project.write("post/shared.postprocess", bytes);
            let resources = LooseResources::new(project.root());
            let error = load_scene(
                &resources.system.handle(),
                &resources.assets,
                "scene.rvescene",
                true,
            )
            .err()
            .unwrap();
            assert!(
                error.contains("post/shared.postprocess"),
                "{error} ({expected})"
            );
        }
    }

    #[test]
    fn two_objects_using_one_model_share_a_single_cached_load() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"models/quad.fbx\"\n[[assets]]\npath = \"scripts/main.lua\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"first\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n[[objects]]\nid = \"second\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n[[objects.lite_scripts]]\npath = \"scripts/main.lua\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        project.write("scripts/main.lua", b"return {}\n");
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", &scene_text).unwrap();
        let world = World::from_document(&document).unwrap();
        let load_count = Cell::new(0);
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            true,
            |path| {
                assert_eq!(path, "models/quad.fbx");
                load_count.set(load_count.get() + 1);
                Ok(Model {
                    lods: Vec::new(),
                    meshes: Vec::new(),
                    textures: Vec::new(),
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(load_count.get(), 1);
        assert_eq!(prepared.render_assets.models.len(), 1);
        assert_eq!(prepared.render_assets.objects.len(), 2);
        assert_eq!(
            prepared.sources.get("scripts/main.lua").unwrap(),
            "return {}\n"
        );
    }

    const INTERRUPTIBLE_ASSET_SCENE: &str = r#"
[[assets]]
path = "models/base.fbx"
[[assets]]
path = "models/lod.fbx"
[[assets]]
path = "textures/base.png"
[[assets]]
path = "textures/lod.png"
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects]]
id = "mesh"
[objects.mesh_renderer]
model = "models/base.fbx"
texture = "textures/base.png"
[objects.lod_group]
[[objects.lod_group.levels]]
model = "models/lod.fbx"
texture = "textures/lod.png"
distance = 10.0
"#;

    fn prepare_interruptible_asset_scene(
        interrupted: &dyn Fn() -> bool,
        load_model: impl FnMut(&str) -> Result<Model, String>,
        load_texture: impl FnMut(&str) -> Result<TextureData, String>,
    ) -> Result<PreparedScene, LoadError> {
        let project = TempProject::new();
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", INTERRUPTIBLE_ASSET_SCENE).unwrap();
        let world = World::from_document(&document).unwrap();
        prepare_scene_with_loaders_interruptible(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            false,
            &engine_project::PhysicsSettings::default(),
            interrupted,
            load_model,
            load_texture,
        )
    }

    fn empty_model() -> Model {
        Model {
            lods: Vec::new(),
            meshes: Vec::new(),
            textures: Vec::new(),
            skeleton: None,
            animations: Vec::new(),
        }
    }

    #[test]
    fn interrupted_scene_preparation_stops_before_loading_any_model() {
        let model_loads = Cell::new(0);
        let error = prepare_interruptible_asset_scene(
            &|| true,
            |_| {
                model_loads.set(model_loads.get() + 1);
                Ok(empty_model())
            },
            |_| unreachable!("texture load must not start"),
        )
        .err()
        .unwrap();

        assert!(matches!(error, LoadError::Interrupted));
        assert_eq!(model_loads.get(), 0);
    }

    #[test]
    fn interruption_after_a_model_stops_before_the_next_lod_model() {
        let interrupted = AtomicBool::new(false);
        let model_loads = Cell::new(0);
        let error = prepare_interruptible_asset_scene(
            &|| interrupted.load(Ordering::Relaxed),
            |_| {
                let count = model_loads.get() + 1;
                model_loads.set(count);
                if count == 1 {
                    interrupted.store(true, Ordering::Relaxed);
                }
                Ok(empty_model())
            },
            |_| unreachable!("texture load must not start"),
        )
        .err()
        .unwrap();

        assert!(matches!(error, LoadError::Interrupted));
        assert_eq!(model_loads.get(), 1);
    }

    #[test]
    fn interruption_after_a_texture_stops_before_the_next_lod_texture() {
        let interrupted = AtomicBool::new(false);
        let model_loads = Cell::new(0);
        let texture_loads = Cell::new(0);
        let error = prepare_interruptible_asset_scene(
            &|| interrupted.load(Ordering::Relaxed),
            |_| {
                model_loads.set(model_loads.get() + 1);
                Ok(empty_model())
            },
            |_| {
                texture_loads.set(texture_loads.get() + 1);
                interrupted.store(true, Ordering::Relaxed);
                Ok(rgba_texture(1, 1))
            },
        )
        .err()
        .unwrap();

        assert!(matches!(error, LoadError::Interrupted));
        assert_eq!(model_loads.get(), 2);
        assert_eq!(texture_loads.get(), 1);
    }

    fn rgba_texture(width: u32, height: u32) -> TextureData {
        TextureData {
            width,
            height,
            rgba: vec![128; width as usize * height as usize * 4],
        }
    }

    #[test]
    fn normal_chains_cover_only_the_normal_slot_of_prepared_models() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"models/quad.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"quad\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", &scene_text).unwrap();
        let world = World::from_document(&document).unwrap();
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            true,
            |_| {
                Ok(Model {
                    lods: Vec::new(),
                    meshes: vec![ModelMesh {
                        vertices: Vec::new(),
                        indices: Vec::new(),
                        skin: None,
                        tree: None,
                        material: ModelMaterial {
                            base_color_texture: Some(0),
                            metallic_roughness_texture: Some(1),
                            normal_texture: Some(2),
                            ..ModelMaterial::default()
                        },
                    }],
                    textures: vec![rgba_texture(4, 4), rgba_texture(4, 4), rgba_texture(4, 4)],
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap();
        let chains = &prepared.render_assets.normal_chains;
        let model = "models/quad.fbx";
        assert!(
            chains
                .take(model, &MaterialTextureSource::Model(2))
                .is_some()
        );
        assert!(
            chains
                .take(model, &MaterialTextureSource::Model(0))
                .is_none()
        );
        assert!(
            chains
                .take(model, &MaterialTextureSource::Model(1))
                .is_none()
        );
    }

    #[test]
    fn normal_chains_stay_empty_when_the_build_flag_is_off() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"models/quad.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"quad\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", &scene_text).unwrap();
        let world = World::from_document(&document).unwrap();
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            false,
            |_| {
                Ok(Model {
                    lods: Vec::new(),
                    meshes: vec![ModelMesh {
                        vertices: Vec::new(),
                        indices: Vec::new(),
                        skin: None,
                        tree: None,
                        material: ModelMaterial {
                            normal_texture: Some(2),
                            ..ModelMaterial::default()
                        },
                    }],
                    textures: vec![rgba_texture(4, 4), rgba_texture(4, 4), rgba_texture(4, 4)],
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(prepared.render_assets.models.len(), 1);
        assert!(
            prepared
                .render_assets
                .normal_chains
                .take("models/quad.fbx", &MaterialTextureSource::Model(2))
                .is_none()
        );
    }

    /// Одно-пиксельный RGBA PNG: текстура сцены читается с диска и декодируется.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64,
        0x60, 0xf8, 0x5f, 0x0f, 0x00, 0x02, 0x87, 0x01, 0x80, 0xeb, 0x47, 0xba, 0x92, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Готовит сцену проекта с пустой моделью; цепочки строятся, как в игровом клиенте.
    fn prepare_candidate_scene(project: &TempProject, scene_text: &str) -> PreparedScene {
        project.write("scene.rvescene", scene_text.as_bytes());
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", scene_text).unwrap();
        let world = World::from_document(&document).unwrap();
        prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            true,
            |_| {
                Ok(Model {
                    lods: Vec::new(),
                    meshes: Vec::new(),
                    textures: Vec::new(),
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap()
    }

    #[test]
    fn decal_without_mesh_prepares_the_lit_texture_and_uv_scale() {
        let project = TempProject::new();
        project.write(
            "paint.rvemat",
            br#"
            [properties]
            base_color = [0.25, 0.5, 1.0]
            base_color_texture = "/paint.png"
            [texture_scales]
            base_color_texture = 2.0
        "#,
        );
        project.write("paint.png", PNG_1X1);
        let scene_text = format!(
            r#"
            [[assets]]
            path = "/paint.rvemat"
            {CAMERA_SCENE}
            [[objects]]
            id = "paint"
            [objects.decal]
            material = "/paint.rvemat"
            size = [1.0, 2.0, 3.0]
        "#
        );
        let prepared = prepare_candidate_scene(&project, &scene_text);
        let [(handle, material)] = prepared.render_assets.decals.as_slice() else {
            panic!("expected one decal");
        };
        assert_eq!(Some(*handle), prepared.world.handle("paint"));
        assert_eq!(material.base_color, [0.25, 0.5, 1.0]);
        assert_eq!(material.texture_scale, 2.0);
        assert_eq!(material.texture.as_deref(), Some("paint.png"));
        assert!(prepared.render_assets.textures.contains_key("paint.png"));
    }

    const PROJECTORS: &str = r#"
        [[assets]]
        path = "/slide.png"
        [[objects]]
        id = "left"
        [objects.spot_light]
        [objects.projector]
        image = "/slide.png"
        [[objects]]
        id = "right"
        [objects.spot_light]
        [objects.projector]
        shape = "rect"
        image = "/slide.png"
        [[objects]]
        id = "white"
        [objects.spot_light]
        [objects.projector]
    "#;

    /// Готовит [`PROJECTORS`] и возвращает число декодирований PNG.
    fn prepare_projectors(
        project: &TempProject,
        graphical: bool,
    ) -> (Result<PreparedScene, LoadError>, usize) {
        let resources = LooseResources::new(project.root());
        let text = format!("{PROJECTORS}{CAMERA_SCENE}");
        let document = SceneDocument::parse("scene.rvescene", &text).unwrap();
        let mut decoded = 0;
        let prepared = prepare_scene_with_loaders_interruptible(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            World::from_document(&document).unwrap(),
            PreparedPrefabs::default(),
            [0; 32],
            graphical,
            &PhysicsSettings::default(),
            &|| false,
            |_| unreachable!("сцена без моделей"),
            |path| {
                decoded += 1;
                resources
                    .assets
                    .load_texture(path)
                    .map_err(|error| error.to_string())
            },
        );
        (prepared, decoded)
    }

    #[test]
    fn two_projectors_share_one_image_and_a_headless_scene_never_reads_it() {
        let project = TempProject::new();
        let (prepared, decoded) = prepare_projectors(&project, false);
        let assets = prepared.unwrap().render_assets;
        assert_eq!(decoded, 0);
        assert!(assets.projectors.is_empty() && assets.textures.is_empty());

        for broken in [None, Some(b"not a png")] {
            if let Some(bytes) = broken {
                project.write("slide.png", bytes);
            }
            let Err(LoadError::Failed(error)) = prepare_projectors(&project, true).0 else {
                panic!("сцена с непригодной картинкой не загружается, как и с текстурой частиц");
            };
            assert!(error.contains("slide.png"), "{error}");
        }

        project.write("slide.png", PNG_1X1);
        let (prepared, decoded) = prepare_projectors(&project, true);
        let prepared = prepared.unwrap();
        assert_eq!(decoded, 1);
        let image = |id: &str| (prepared.world.handle(id).unwrap(), "slide.png".to_owned());
        assert_eq!(
            prepared.render_assets.projectors,
            [image("left"), image("right")]
        );
    }

    #[test]
    fn projector_video_is_not_read_with_the_scene_and_a_missing_file_does_not_reject_it() {
        let project = TempProject::new();
        let resources = LooseResources::new(project.root());
        let text = format!(
            "[[assets]]\npath = \"/clip.mp4\"\n[[objects]]\nid = \"beam\"\n[objects.spot_light]\n[objects.projector]\nvideo = \"/clip.mp4\"\n{CAMERA_SCENE}"
        );
        project.write("scene.rvescene", text.as_bytes());
        for broken in [None, Some(b"not a video")] {
            if let Some(bytes) = broken {
                project.write("clip.mp4", bytes);
            }
            for graphical in [false, true] {
                let read = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let hook = Arc::clone(&read);
                let handle =
                    resources
                        .system
                        .handle()
                        .with_job_hook(Arc::new(move |path: &str, _| {
                            if path.ends_with("clip.mp4") {
                                hook.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        }));
                let assets = Assets::with_resources(handle.clone());
                let prepared = load_scene(&handle, &assets, "scene.rvescene", graphical).unwrap();
                assert!(prepared.world.handle("beam").is_some());
                assert!(!read.load(std::sync::atomic::Ordering::Relaxed));
            }
        }
    }

    #[test]
    fn projector_texture_is_cached_once_and_apart_from_the_cooked_material() {
        let mut cache = GpuTextureCache::<usize>::default();
        let mut created = 0;
        let mut create = || {
            created += 1;
            Ok(created)
        };
        let material = get_or_insert_gpu(&mut cache.cooked, [7; 32], &mut create).unwrap();
        let mut projector = || {
            get_or_insert_gpu(
                &mut cache.scene,
                super::color_texture_key("slide.png"),
                &mut create,
            )
            .unwrap()
        };
        let first = projector();
        assert_eq!(first, projector());
        assert_ne!(first, material);
        assert_eq!(created, 2);
    }

    #[test]
    fn prefab_projector_keeps_the_child_index_and_headless_skips_the_image() {
        let project = TempProject::new();
        let template =
            PrefabTemplate::load(&VirtualPath::parse("beam.rveprefab").unwrap(), &mut |_| {
                Ok(r#"
                [[assets]]
                path = "slide.png"
                [[objects]]
                id = "root"
                [[objects]]
                id = "child"
                parent = "root"
                [objects.spot_light]
                [objects.projector]
                image = "slide.png"
            "#
                .into())
            })
            .unwrap();
        let prepare = |graphical| {
            let resources = LooseResources::new(project.root());
            super::prepare_template(
                &resources.system.handle(),
                &resources.assets,
                "beam",
                &template,
                graphical,
                &|| false,
            )
        };
        assert!(prepare(false).unwrap().projectors.is_empty());
        assert!(prepare(true).err().unwrap().contains("slide.png"));
        project.write("slide.png", PNG_1X1);
        let prepared = prepare(true).unwrap();
        assert_eq!(prepared.projectors, [(1, "slide.png".to_owned())]);
        assert!(prepared.textures.contains_key("slide.png"));
    }

    #[test]
    fn rvemat_without_shader_puts_its_normal_slot_among_the_chain_candidates() {
        let project = TempProject::new();
        project.write(
            "materials/plain.rvemat",
            b"[properties]\nnormal_texture = \"/textures/normal.png\"\n",
        );
        project.write("textures/normal.png", PNG_1X1);
        let scene_text = format!("[[assets]]\npath = \"/materials/plain.rvemat\"\n{CAMERA_SCENE}");
        let prepared = prepare_candidate_scene(&project, &scene_text);
        assert!(
            prepared
                .render_assets
                .normal_chains
                .take(
                    "",
                    &MaterialTextureSource::Scene("textures/normal.png".to_owned())
                )
                .is_some()
        );
    }

    #[test]
    fn rvemat_with_shader_keeps_its_slot_out_of_the_chain_candidates() {
        let project = TempProject::new();
        // Третья текстура шейдера занимает слот 2, который у встроенного Lit — normal map.
        let shader = ShaderAsset::template("custom").replacen(
            "\n---\n",
            "\n[[properties]]\nname = \"mask\"\nlabel = \"Mask\"\ntype = \"texture\"\ncolor_space = \"linear\"\nfallback = \"white\"\n\n[[properties]]\nname = \"detail\"\nlabel = \"Detail\"\ntype = \"texture\"\ncolor_space = \"linear\"\nfallback = \"white\"\n\n---\n",
            1,
        );
        let material = "shader = \"/shaders/custom.rveshader\"\n[properties]\ndetail = \"/textures/normal.png\"\n";
        project.write("shaders/custom.rveshader", shader.as_bytes());
        project.write("materials/custom.rvemat", material.as_bytes());
        project.write("textures/normal.png", PNG_1X1);
        let schema = ShaderAsset::parse("/shaders/custom.rveshader", &shader)
            .unwrap()
            .layout();
        let resolved = MaterialAsset::parse("/materials/custom.rvemat", material)
            .unwrap()
            .resolve(&schema);
        assert!(matches!(
            resolved.textures.get(2),
            Some(Some((path, _))) if path.as_str() == "textures/normal.png"
        ));

        let scene_text = format!(
            "[[assets]]\npath = \"/materials/custom.rvemat\"\n[[assets]]\npath = \"/shaders/custom.rveshader\"\n{CAMERA_SCENE}"
        );
        let prepared = prepare_candidate_scene(&project, &scene_text);
        assert!(
            prepared
                .render_assets
                .shader_assets
                .get("shaders/custom.rveshader")
                .is_some_and(Result::is_ok)
        );
        assert!(
            prepared
                .render_assets
                .normal_chains
                .take(
                    "",
                    &MaterialTextureSource::Scene("textures/normal.png".to_owned())
                )
                .is_none()
        );
    }

    #[test]
    fn material_override_normal_texture_is_a_chain_candidate() {
        let project = TempProject::new();
        project.write("textures/normal.png", PNG_1X1);
        let scene_text = format!(
            "[[assets]]\npath = \"/models/quad.fbx\"\n[[assets]]\npath = \"/textures/normal.png\"\n{CAMERA_SCENE}\n[[objects]]\nid = \"quad\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n[objects.mesh_renderer.material]\nnormal_texture = \"/textures/normal.png\"\n"
        );
        let prepared = prepare_candidate_scene(&project, &scene_text);
        assert!(
            prepared
                .render_assets
                .normal_chains
                .take(
                    "",
                    &MaterialTextureSource::Scene("textures/normal.png".to_owned())
                )
                .is_some()
        );
    }

    #[test]
    fn normal_chain_build_skips_broken_textures_and_honours_interruption() {
        let textures = HashMap::from([
            (
                "tex/broken.png".to_owned(),
                TextureData {
                    width: 2,
                    height: 2,
                    rgba: vec![0; 3],
                },
            ),
            ("tex/normal.png".to_owned(), rgba_texture(2, 2)),
        ]);
        let paths = std::collections::BTreeSet::from([
            "tex/broken.png".to_owned(),
            "tex/normal.png".to_owned(),
        ]);
        let chains =
            NormalChains::build(true, &HashMap::new(), &textures, &paths, &|| false).unwrap();
        let scene = |path: &str| MaterialTextureSource::Scene(path.to_owned());
        assert!(chains.take("", &scene("tex/broken.png")).is_none());
        assert!(chains.take("", &scene("tex/normal.png")).is_some());
        assert!(NormalChains::build(true, &HashMap::new(), &textures, &paths, &|| true).is_none());
        let disabled =
            NormalChains::build(false, &HashMap::new(), &textures, &paths, &|| true).unwrap();
        assert!(disabled.take("", &scene("tex/normal.png")).is_none());
    }

    #[test]
    fn normal_chain_is_handed_out_once_and_later_requests_fall_back() {
        let textures = HashMap::from([("tex/normal.png".to_owned(), rgba_texture(2, 2))]);
        let paths = std::collections::BTreeSet::from(["tex/normal.png".to_owned()]);
        let chains =
            NormalChains::build(true, &HashMap::new(), &textures, &paths, &|| false).unwrap();
        let scene = MaterialTextureSource::Scene("tex/normal.png".to_owned());
        assert!(chains.take("", &scene).is_some());
        assert!(chains.take("", &scene).is_none());
    }

    #[test]
    fn lod_models_load_once_and_keep_document_level_order() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath=\"models/base.fbx\"\n[[assets]]\npath=\"models/lod.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"first\"\n[objects.mesh_renderer]\nmodel=\"models/base.fbx\"\n[objects.lod_group]\ncull_distance=50.0\n[[objects.lod_group.levels]]\nmodel=\"models/lod.fbx\"\ndistance=10.0\n[[objects]]\nid=\"second\"\n[objects.mesh_renderer]\nmodel=\"models/lod.fbx\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", &scene_text).unwrap();
        let world = World::from_document(&document).unwrap();
        let mut loaded_paths = Vec::new();
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            true,
            |path| {
                loaded_paths.push(path.to_owned());
                Ok(Model {
                    lods: Vec::new(),
                    meshes: Vec::new(),
                    textures: Vec::new(),
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap();

        assert_eq!(loaded_paths, ["models/base.fbx", "models/lod.fbx"]);
        assert_eq!(prepared.render_assets.models.len(), 2);
        assert_eq!(
            prepared.render_assets.objects[0].1.levels,
            [
                ("models/base.fbx".to_owned(), None),
                ("models/lod.fbx".to_owned(), None),
            ]
        );
        assert_eq!(
            prepared.render_assets.objects[1].1.levels,
            [("models/lod.fbx".to_owned(), None)]
        );
    }

    #[test]
    fn screen_size_group_keeps_the_sphere_of_level_zero_and_other_objects_skip_it() {
        let screen = INTERRUPTIBLE_ASSET_SCENE
            .replace(
                "[objects.lod_group]",
                "[objects.lod_group]\nmode = \"screen_size\"",
            )
            .replace("distance = 10.0", "screen_size = 0.5");
        for (scene, expected) in [
            (screen.as_str(), Some((glam::Vec3::new(2.0, 0.0, 0.0), 1.0))),
            (INTERRUPTIBLE_ASSET_SCENE, None),
        ] {
            let project = TempProject::new();
            let resources = LooseResources::new(project.root());
            let document = SceneDocument::parse("scene.rvescene", scene).unwrap();
            let prepared = prepare_scene_with_loaders_interruptible(
                &resources.system.handle(),
                &resources.assets,
                "scene.rvescene",
                World::from_document(&document).unwrap(),
                PreparedPrefabs::default(),
                [0; 32],
                false,
                &engine_project::PhysicsSettings::default(),
                &|| false,
                |path| {
                    // У модели уровня другой размер: сфера берётся только из базовой.
                    let far = if path == "models/base.fbx" { 3.0 } else { 9.0 };
                    let vertices = [1.0, far].map(|x| engine_assets::ModelVertex {
                        position: [x, 0.0, 0.0],
                        normal: [0.0, 1.0, 0.0],
                        uv: [0.0; 2],
                        tangent: [0.0; 4],
                    });
                    Ok(Model {
                        lods: Vec::new(),
                        meshes: vec![ModelMesh {
                            vertices: vertices.to_vec(),
                            indices: Vec::new(),
                            skin: None,
                            tree: None,
                            material: ModelMaterial::default(),
                        }],
                        ..empty_model()
                    })
                },
                |_| Ok(rgba_texture(4, 4)),
            )
            .unwrap();
            let sphere = prepared.render_assets.objects[0].1.sphere;
            assert_eq!(
                sphere.map(|sphere| (sphere.center, sphere.radius)),
                expected
            );
        }
    }

    #[test]
    fn material_resolution_keeps_fbx_defaults_and_applies_only_specified_overrides() {
        let model = ModelMaterial {
            lit_slots: [None; 5],
            base_color: [0.2, 0.4, 0.6],
            metallic: 0.7,
            roughness: 0.3,
            emissive: [0.5, 1.0, 2.0],
            opacity: 0.8,
            alpha_mode: ModelAlphaMode::Blend,
            base_color_texture: Some(0),
            metallic_roughness_texture: Some(1),
            normal_texture: Some(2),
            emissive_texture: Some(3),
            occlusion_texture: Some(4),
            normal_scale: 0.8,
            occlusion_strength: 0.6,
            double_sided: true,
            tree: None,
        };
        let unchanged = resolve_material(&model, None, None);
        assert_eq!(unchanged.base_color, model.base_color);
        assert_eq!(unchanged.metallic, model.metallic);
        assert_eq!(unchanged.roughness, model.roughness);
        assert_eq!(unchanged.emissive, model.emissive);
        assert_eq!(unchanged.opacity, model.opacity);
        assert_eq!(unchanged.alpha_mode, AlphaMode::Blend);
        assert!(unchanged.double_sided);
        assert_eq!(
            unchanged.base_color_texture,
            Some(MaterialTextureSource::Model(0))
        );
        assert_eq!(
            unchanged.metallic_roughness_texture,
            Some(MaterialTextureSource::Model(1))
        );
        assert_eq!(
            unchanged.normal_texture,
            Some(MaterialTextureSource::Model(2))
        );
        assert_eq!(unchanged.normal_scale, 0.8);
        assert_eq!(unchanged.occlusion_strength, 0.6);
        assert_eq!(
            unchanged.emissive_texture,
            Some(MaterialTextureSource::Model(3))
        );
        assert_eq!(
            unchanged.occlusion_texture,
            Some(MaterialTextureSource::Model(4))
        );

        let override_material = MaterialOverride {
            base_color: Some([0.9, 0.8, 0.7]),
            metallic: Some(1.0),
            roughness: None,
            wetness: None,
            ripple_strength: None,
            emissive: Some([3.0, 2.0, 1.0]),
            opacity: Some(0.4),
            alpha_mode: Some(MaterialAlphaMode::Mask),
            alpha_cutoff: Some(0.25),
            metallic_roughness_texture: Some(VirtualPath::parse("/textures/mr.png").unwrap()),
            normal_texture: Some(VirtualPath::parse("/textures/normal.png").unwrap()),
            emissive_texture: Some(VirtualPath::parse("/textures/emissive.png").unwrap()),
            occlusion_texture: Some(VirtualPath::parse("/textures/occlusion.png").unwrap()),
            normal_scale: Some(0.5),
            occlusion_strength: Some(0.2),
            double_sided: Some(false),
        };
        let replacement = resolve_material(
            &model,
            Some("textures/replacement.png"),
            Some(&override_material),
        );
        assert_eq!(replacement.base_color, [0.9, 0.8, 0.7]);
        assert_eq!(replacement.metallic, 1.0);
        assert_eq!(replacement.roughness, model.roughness);
        assert_eq!(replacement.emissive, [3.0, 2.0, 1.0]);
        assert_eq!(replacement.opacity, 0.4);
        assert_eq!(replacement.alpha_mode, AlphaMode::Mask { cutoff: 0.25 });
        assert!(!replacement.double_sided);
        assert_eq!(
            replacement.base_color_texture,
            Some(MaterialTextureSource::Scene(
                "textures/replacement.png".to_owned()
            ))
        );
        assert_eq!(
            replacement.metallic_roughness_texture,
            Some(MaterialTextureSource::Scene("textures/mr.png".to_owned()))
        );
        assert_eq!(
            replacement.normal_texture,
            Some(MaterialTextureSource::Scene(
                "textures/normal.png".to_owned()
            ))
        );
        assert_eq!(replacement.normal_scale, 0.5);
        assert_eq!(replacement.occlusion_strength, 0.2);
        assert_eq!(
            replacement.emissive_texture,
            Some(MaterialTextureSource::Scene(
                "textures/emissive.png".to_owned()
            ))
        );
        assert_eq!(
            replacement.occlusion_texture,
            Some(MaterialTextureSource::Scene(
                "textures/occlusion.png".to_owned()
            ))
        );
    }

    #[test]
    fn lit_material_slot_replaces_fbx_and_keeps_legacy_override_order() {
        let model = ModelMaterial {
            base_color: [0.1, 0.2, 0.3],
            metallic: 0.8,
            ..ModelMaterial::default()
        };
        let material = MaterialAsset::parse(
            "/materials/lit.rvemat",
            "[properties]\nbase_color = [0.4, 0.5, 0.6]\nmetallic = 0.35\nmetallic_roughness_texture = \"/textures/mr.png\"\n",
        )
        .unwrap();
        let override_material = MaterialOverride {
            base_color: Some([0.9, 0.8, 0.7]),
            ..MaterialOverride::default()
        };
        let resolved = resolve_material_asset(
            &model,
            "materials/lit.rvemat",
            &material,
            None,
            Some("textures/replacement.png"),
            Some(&override_material),
        )
        .unwrap();
        assert_eq!(resolved.base_color, [0.9, 0.8, 0.7]);
        assert_eq!(resolved.metallic, 0.35);
        assert_eq!(
            resolved.base_color_texture,
            Some(MaterialTextureSource::Scene(
                "textures/replacement.png".to_owned()
            ))
        );
        assert_eq!(
            resolved.metallic_roughness_texture,
            Some(MaterialTextureSource::Scene("textures/mr.png".to_owned()))
        );
        assert_eq!(resolved.shader_path, None);
    }

    #[test]
    fn lit_material_passes_separate_roughness_and_metallic_maps() {
        let material = MaterialAsset::parse(
            "/materials/pbr.rvemat",
            "[properties]\nroughness_texture = \"/textures/rough.png\"\nmetallic_texture = \"/textures/metal.png\"\n",
        )
        .unwrap();
        let resolved = resolve_material_asset(
            &ModelMaterial::default(),
            "materials/pbr.rvemat",
            &material,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            resolved.roughness_texture,
            Some(MaterialTextureSource::Scene(
                "textures/rough.png".to_owned()
            ))
        );
        assert_eq!(
            resolved.metallic_texture,
            Some(MaterialTextureSource::Scene(
                "textures/metal.png".to_owned()
            ))
        );
        assert_eq!(resolved.metallic_roughness_texture, None);
        let fbx = resolve_material(&ModelMaterial::default(), None, None);
        assert_eq!((fbx.roughness_texture, fbx.metallic_texture), (None, None));
    }

    #[test]
    fn custom_material_slot_uses_shader_values_and_ignores_legacy_overrides() {
        let shader = ShaderAsset::parse(
            "/shaders/custom.rveshader",
            &ShaderAsset::template("custom"),
        )
        .unwrap();
        let material = MaterialAsset::parse(
            "/materials/custom.rvemat",
            "shader = \"/shaders/custom.rveshader\"\n[properties]\ntint = [0.2, 0.4, 0.6]\nalbedo = \"/textures/custom.png\"\n",
        )
        .unwrap();
        let override_material = MaterialOverride {
            base_color: Some([0.9, 0.8, 0.7]),
            ..MaterialOverride::default()
        };
        let resolved = resolve_material_asset(
            &ModelMaterial::default(),
            "materials/custom.rvemat",
            &material,
            Some(&shader),
            Some("textures/replacement.png"),
            Some(&override_material),
        )
        .unwrap();
        assert_eq!(resolved.base_color, [1.0; 3]);
        assert_eq!(resolved.base_color_texture, None);
        assert_eq!(
            resolved.shader_path.as_deref(),
            Some("shaders/custom.rveshader")
        );
        assert_eq!(resolved.user_values[0], [0.2, 0.4, 0.6, 0.0]);
        assert_eq!(
            resolved.user_texture_sources[0]
                .as_ref()
                .map(|texture| texture.path.as_str()),
            Some("textures/custom.png")
        );
    }

    #[test]
    fn generated_tree_keeps_lit_wind_but_only_bark_collides() {
        let project = TempProject::new();
        project.write(
            "oak.rvetree",
            b"version = 1\nstyle = 'ps1'\n[[branches]]\ncount = 2",
        );
        let model = Assets::new(project.root())
            .load_model("/oak.rvetree")
            .unwrap();
        let geometry = super::model_geometry("oak.rvetree", &model);
        assert_eq!(geometry.meshes.len(), 1);
        assert_eq!(geometry.meshes[0].indices, model.meshes[0].indices);
        let leaves = &model.meshes[1].material;
        let original = resolve_material(leaves, None, None);
        assert!(matches!(
            original.alpha_mode,
            engine_render::AlphaMode::Mask { .. }
        ));
        let lit = MaterialAsset::parse("lit.rvemat", "").unwrap();
        let replaced =
            resolve_material_asset(leaves, "lit.rvemat", &lit, None, None, None).unwrap();
        assert_eq!(replaced.tree, original.tree);
        assert!(
            replaced
                .tree
                .is_some_and(|tree| tree.leaves && tree.pixelated)
        );
    }

    #[test]
    fn resolved_play_materials_keep_slot_scales_for_lit_and_custom_shaders() {
        let model = ModelMaterial::default();
        assert_eq!(
            resolve_material(&model, None, None).texture_scales,
            [1.0; 8]
        );
        let lit = MaterialAsset::parse(
            "materials/lit.rvemat",
            "[texture_scales]\nbase_color_texture=0.5\nnormal_texture=2.0\nheight_texture=3.0\n",
        )
        .unwrap();
        let resolved =
            resolve_material_asset(&model, "materials/lit.rvemat", &lit, None, None, None).unwrap();
        assert_eq!(
            resolved.texture_scales,
            [0.5, 1.0, 2.0, 1.0, 1.0, 1.0, 1.0, 3.0]
        );
        let custom = MaterialAsset::parse(
            "materials/custom.rvemat",
            "shader='/shaders/custom.rveshader'\n[texture_scales]\nalbedo=2.0\n",
        )
        .unwrap();
        let shader = ShaderAsset::parse(
            "/shaders/custom.rveshader",
            &ShaderAsset::template("custom"),
        )
        .unwrap();
        let resolved = resolve_material_asset(
            &model,
            "materials/custom.rvemat",
            &custom,
            Some(&shader),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            resolved.texture_scales,
            [2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]
        );
        assert!(resolved.shader_path.is_some());
    }

    #[test]
    fn corrupt_material_parse_is_reported_as_a_resolvable_asset_error() {
        let error = MaterialAsset::parse("/materials/broken.rvemat", "shader = [\n")
            .unwrap_err()
            .to_string();
        assert!(error.contains("materials/broken.rvemat"), "{error}");
    }

    #[test]
    fn normal_slot_role_is_normal_only_for_builtin_lit() {
        let model = ModelMaterial {
            normal_texture: Some(0),
            ..ModelMaterial::default()
        };
        let builtin = resolve_material(&model, None, None);
        assert_eq!(normal_texture_role(&builtin), TextureRole::Normal);

        let mut shaded = builtin.clone();
        shaded.shader_path = Some("/shaders/water.rveshader".to_owned());
        assert_eq!(normal_texture_role(&shaded), TextureRole::Color);
    }

    #[test]
    fn material_cache_key_matches_equal_inputs_and_separates_model_textures_and_shaders() {
        let model = ModelMaterial {
            base_color_texture: Some(0),
            ..ModelMaterial::default()
        };
        let resolved = resolve_material(&model, None, None);
        let key = material_cache_key("models/a.fbx", &resolved);
        assert_eq!(
            key,
            material_cache_key("models/a.fbx", &resolve_material(&model, None, None))
        );
        // Индекс текстуры модели имеет смысл только внутри своей модели.
        assert_ne!(key, material_cache_key("models/b.fbx", &resolved));
        let mut shaded = resolved.clone();
        shaded.shader_path = Some("/shaders/water.rveshader".to_owned());
        assert_ne!(key, material_cache_key("models/a.fbx", &shaded));
        let mut other_values = resolved.clone();
        other_values.user_values[0] = [0.5, 0.0, 0.0, 0.0];
        assert_ne!(key, material_cache_key("models/a.fbx", &other_values));
    }

    #[test]
    fn gpu_texture_cache_keeps_normal_and_color_roles_of_one_png_apart() {
        let mut cache = GpuTextureCache::<u32>::default();
        let uploads = Cell::new(0_u32);
        let key = |role| {
            (
                "textures/normal.png".to_owned(),
                TextureColorSpace::Linear,
                role,
            )
        };
        let color = get_or_insert_gpu(&mut cache.scene, key(TextureRole::Color), || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        let normal = get_or_insert_gpu(&mut cache.scene, key(TextureRole::Normal), || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        assert_ne!(color, normal);
        assert_eq!(uploads.get(), 2);
    }

    #[test]
    fn gpu_texture_cache_reuses_uploads_per_source_and_color_space() {
        let mut cache = GpuTextureCache::<u32>::default();
        let uploads = Cell::new(0_u32);

        let model_srgb_key = (
            "models/a.fbx".to_owned(),
            0,
            TextureColorSpace::Srgb,
            TextureRole::Color,
        );
        let model_srgb = get_or_insert_gpu(&mut cache.model, model_srgb_key.clone(), || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        let model_srgb_reused = get_or_insert_gpu(&mut cache.model, model_srgb_key, || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        let model_linear = get_or_insert_gpu(
            &mut cache.model,
            (
                "models/a.fbx".to_owned(),
                0,
                TextureColorSpace::Linear,
                TextureRole::Color,
            ),
            || {
                uploads.set(uploads.get() + 1);
                Ok(uploads.get())
            },
        )
        .unwrap();
        assert_eq!(model_srgb, model_srgb_reused);
        assert_ne!(model_srgb, model_linear);

        let scene_srgb_key = (
            "textures/shared.png".to_owned(),
            TextureColorSpace::Srgb,
            TextureRole::Color,
        );
        let scene_srgb = get_or_insert_gpu(&mut cache.scene, scene_srgb_key.clone(), || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        let scene_srgb_reused = get_or_insert_gpu(&mut cache.scene, scene_srgb_key, || {
            uploads.set(uploads.get() + 1);
            Ok(uploads.get())
        })
        .unwrap();
        let scene_linear = get_or_insert_gpu(
            &mut cache.scene,
            (
                "textures/shared.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Color,
            ),
            || {
                uploads.set(uploads.get() + 1);
                Ok(uploads.get())
            },
        )
        .unwrap();
        assert_eq!(scene_srgb, scene_srgb_reused);
        assert_ne!(scene_srgb, scene_linear);
        assert_eq!(uploads.get(), 4);
    }

    const SPAWN_BALL_PREFAB: &[u8] = b"[[assets]]\npath = \"/sounds/pop.wav\"\n[[objects]]\nid = \"root\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.1\n[objects.rigid_body]\nkind = \"dynamic\"\n";

    #[test]
    fn load_scene_prepares_fast_prefabs_listed_in_assets_without_instances() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!(
                "[[assets]]\npath = \"/prefabs/ball.rveprefab\"\nmax_instances = 8\n{CAMERA_SCENE}"
            )
            .as_bytes(),
        );
        project.write("prefabs/ball.rveprefab", SPAWN_BALL_PREFAB);
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();

        let path = "prefabs/ball.rveprefab";
        assert_eq!(
            prepared.prefabs.catalog.get(path),
            Some(PrefabSpec {
                kind: PrefabKind::Fast,
                max_instances: Some(8),
            })
        );
        assert!(prepared.prefabs.templates.contains_key(path));
        assert!(prepared.world.handle("root").is_none());
        assert_eq!(prepared.render_assets.prefabs[path].len(), 1);
        assert!(prepared.render_assets.prefabs[path][0].is_none());
        assert!(
            prepared
                .world
                .asset_paths()
                .iter()
                .any(|asset| asset.as_str() == "sounds/pop.wav"),
            "ассеты шаблона должны стать ассетами сцены"
        );
        assert!(prepared.sources.is_empty());
    }

    #[test]
    fn load_scene_skips_a_declared_prefab_with_a_camera_without_failing() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!("[[assets]]\npath = \"/prefabs/eye.rveprefab\"\n{CAMERA_SCENE}").as_bytes(),
        );
        project.write(
            "prefabs/eye.rveprefab",
            b"[[objects]]\nid = \"eye\"\n[objects.camera]\n",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        assert!(
            prepared
                .prefabs
                .catalog
                .get("prefabs/eye.rveprefab")
                .is_none()
        );
        assert!(
            !prepared
                .prefabs
                .templates
                .contains_key("prefabs/eye.rveprefab")
        );
    }

    #[test]
    fn load_scene_reports_a_declared_prefab_that_does_not_parse() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!("[[assets]]\npath = \"/prefabs/broken.rveprefab\"\n{CAMERA_SCENE}").as_bytes(),
        );
        project.write(
            "prefabs/broken.rveprefab",
            b"[[objects]]\nid = \"a\"\nparent = \"missing\"\n",
        );
        let resources = LooseResources::new(project.root());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .err()
        .unwrap();
        assert!(error.contains("broken.rveprefab"), "{error}");
    }

    /// Префаб с окружением не регистрируется для spawn. Экземпляр с таким префабом грузится, а
    /// spawn того же пути из скрипта даёт ошибку вызова, а не ошибку загрузки сцены.
    #[test]
    fn unspawnable_prefab_is_not_registered_and_spawning_its_path_is_a_script_error() {
        let project = TempProject::new();
        project.write(
            "scene.rvescene",
            format!(
                "[[assets]]\npath = \"/prefabs/sky.rveprefab\"\n[[assets]]\npath = \"/gun.lua\"\n{CAMERA_SCENE}[[objects]]\nid = \"gun\"\n[[objects.lite_scripts]]\npath = \"/gun.lua\"\n"
            )
            .as_bytes(),
        );
        project.write("prefabs/sky.rveprefab", SKY_PREFAB);
        project.write("gun.lua", GUN_SPAWNS_SKY);
        let resources = LooseResources::new(project.root());
        let mut prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let path = "prefabs/sky.rveprefab";
        assert!(prepared.prefabs.catalog.get(path).is_none());
        assert!(!prepared.prefabs.templates.contains_key(path));

        let mut host = ScriptHost::load_with_options(
            &prepared.world,
            &prepared.name,
            &prepared.sources,
            None,
            ScriptLoadOptions {
                prefabs: prepared.prefabs.catalog.clone(),
                ..ScriptLoadOptions::default()
            },
        )
        .unwrap();
        host.update(
            &mut prepared.world,
            0.1,
            ScriptTime {
                elapsed: 0.0,
                frame: 1,
            },
        );
        let errors = host
            .drain_events()
            .into_iter()
            .filter(|event| event.level == ScriptEventLevel::Error)
            .map(|event| event.message)
            .collect::<Vec<_>>();
        assert!(
            errors
                .iter()
                .any(|message| message.contains("is not in the project prefab list")),
            "{errors:?}"
        );
        assert!(prepared.world.handle("sky").is_none());
    }

    const SKY_PREFAB: &[u8] = b"[[objects]]\nid = \"sky\"\n[objects.environment]\n[objects.environment.procedural]\nzenith_color = [0.2, 0.3, 0.5]\nhorizon_color = [0.8, 0.7, 0.5]\nground_color = [0.1, 0.1, 0.1]\nsun_size_deg = 3.0\nsun_intensity = 2.0\n";
    const GUN_SPAWNS_SKY: &[u8] = b"local Gun = {}\nfunction Gun:on_update(dt)\n  rve.spawn(\"prefabs/sky.rveprefab\", { id = \"sky\" })\nend\nreturn Gun\n";

    /// Префаб с окружением, который одновременно объявлен в `[[assets]]` и использован экземпляром,
    /// грузится: окружение попадает в сцену, а сам префаб не регистрируется для spawn.
    #[test]
    fn load_scene_prepares_hdr_environment_assets_introduced_by_prefab_instances() {
        let project = TempProject::new();
        let scene_text = format!(
            "[[assets]]\npath = \"/prefabs/sky.rveprefab\"\n{CAMERA_SCENE}\n[[instances]]\nid = \"sky\"\nprefab = \"/prefabs/sky.rveprefab\"\n"
        );
        project.write("scene.rvescene", scene_text.as_bytes());
        project.write(
            "prefabs/sky.rveprefab",
            b"[[assets]]\npath = \"/environment/sky.hdr\"\n[[objects]]\nid = \"environment\"\n[objects.environment]\nhdr = \"/environment/sky.hdr\"\n",
        );
        project.write(
            "environment/sky.hdr",
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x80\x80\x80\x81\x40\x60\x80\x82",
        );
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            true,
        )
        .unwrap();
        let EnvironmentSource::Equirect { width, height, rgb } = prepared
            .render_assets
            .environments
            .get("environment/sky.hdr")
            .unwrap()
            .as_ref()
        else {
            panic!("HDR environment should be prepared as an equirectangular image");
        };
        assert_eq!((*width, *height), (2, 1));
        assert_eq!(rgb.len(), 6);
        assert!(
            prepared
                .world
                .object_by_id("sky")
                .unwrap()
                .environment
                .is_some()
        );
    }

    #[test]
    fn prefab_decal_requires_its_texture_and_keeps_the_child_index() {
        let project = TempProject::new();
        project.write(
            "mark.rvemat",
            b"[properties]\nbase_color_texture = '/mark.png'\n",
        );
        let template =
            PrefabTemplate::load(&VirtualPath::parse("mark.rveprefab").unwrap(), &mut |_| {
                Ok(r#"
                [[assets]]
                path = "mark.rvemat"
                [[objects]]
                id = "root"
                [[objects]]
                id = "child"
                parent = "root"
                [objects.decal]
                material = "mark.rvemat"
                size = [1.0, 1.0, 1.0]
            "#
                .into())
            })
            .unwrap();
        let prepare = |graphical| {
            let resources = LooseResources::new(project.root());
            super::prepare_template(
                &resources.system.handle(),
                &resources.assets,
                "mark",
                &template,
                graphical,
                &|| false,
            )
        };
        let error = prepare(true).err().unwrap();
        assert!(
            error.contains("mark.png") && error.contains("mark.rvemat") && error.contains("child"),
            "{error}"
        );
        assert!(prepare(false).unwrap().decals.is_empty());
        project.write("mark.png", PNG_1X1);
        let prepared = prepare(true).unwrap();
        let [(index, source)] = prepared.decals.as_slice() else {
            panic!("expected the child decal");
        };
        assert_eq!(*index, 1);
        assert_eq!(source.texture.as_deref(), Some("mark.png"));
    }

    #[test]
    fn template_cancels_before_reading_missing_mesh() {
        let project = TempProject::new();
        let resources = LooseResources::new(project.root());
        let template = PrefabTemplate::load(&VirtualPath::parse("ball.rveprefab").unwrap(), &mut |_| {
            Ok("[[assets]]\npath='/missing.fbx'\n[[objects]]\nid='root'\n[objects.mesh_renderer]\nmodel='/missing.fbx'".into())
        }).unwrap();
        let probes = std::cell::Cell::new(0);
        let result = super::prepare_template(
            &resources.system.handle(),
            &resources.assets,
            "ball",
            &template,
            true,
            &|| {
                probes.set(probes.get() + 1);
                probes.get() >= 3
            },
        );
        assert_eq!(result.err().as_deref(), Some("подготовка префаба прервана"));
    }

    #[test]
    fn prefab_templates_prepare_their_mesh_levels_with_the_scene_model_loader() {
        let prefab_path = "prefabs/ball.rveprefab";
        let template = PrefabTemplate::load(
            &VirtualPath::parse(prefab_path).unwrap(),
            &mut |_| {
                Ok(
                    "[[assets]]\npath = \"/models/quad.fbx\"\n[[objects]]\nid = \"root\"\n[objects.mesh_renderer]\nmodel = \"models/quad.fbx\"\n[[objects]]\nid = \"empty\"\nparent = \"root\"\n"
                        .to_owned(),
                )
            },
        )
        .unwrap();
        let prefabs = PreparedPrefabs {
            templates: BTreeMap::from([(prefab_path.to_owned(), Arc::new(template))]),
            catalog: PrefabCatalog::default(),
        };
        let project = TempProject::new();
        let resources = LooseResources::new(project.root());
        let document = SceneDocument::parse("scene.rvescene", CAMERA_SCENE).unwrap();
        let world = World::from_document(&document).unwrap();
        let loaded_paths = std::cell::RefCell::new(Vec::new());
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            prefabs,
            [0; 32],
            true,
            |path| {
                loaded_paths.borrow_mut().push(path.to_owned());
                Ok(Model {
                    lods: Vec::new(),
                    meshes: Vec::new(),
                    textures: Vec::new(),
                    skeleton: None,
                    animations: Vec::new(),
                })
            },
        )
        .unwrap();

        assert_eq!(loaded_paths.borrow().as_slice(), ["models/quad.fbx"]);
        let levels = &prepared.render_assets.prefabs[prefab_path];
        assert_eq!(levels.len(), 2);
        assert_eq!(
            levels[0].as_ref().unwrap().levels,
            [("models/quad.fbx".to_owned(), None)]
        );
        assert!(levels[1].is_none());
    }

    #[test]
    fn animated_prefabs_load_skeleton_and_external_clip_for_both_loading_paths() {
        let project = TempProject::new();
        project.write(
            "hero.fbx",
            include_bytes!("../../engine-assets/tests/fixtures/skin_chain_bare.fbx"),
        );
        project.write(
            "bend.fbx",
            include_bytes!("../../engine-assets/tests/fixtures/bend_clip.fbx"),
        );
        let path = "hero.rveprefab";
        let template = Arc::new(PrefabTemplate::load(&VirtualPath::parse(path).unwrap(), &mut |_| {
            Ok("[[assets]]\npath = \"/hero.fbx\"\n[[assets]]\npath = \"/bend.fbx\"\n[[objects]]\nid = \"hero\"\n[objects.mesh_renderer]\nmodel = \"/hero.fbx\"\n[objects.animator]\nclips = [\"/bend.fbx\"]\ndefault_motion = \"bend\"\n".to_owned())
        }).unwrap());
        let prefabs = PreparedPrefabs {
            templates: BTreeMap::from([(path.to_owned(), template.clone())]),
            catalog: PrefabCatalog::default(),
        };
        let resources = LooseResources::new(project.root());
        let world =
            World::from_document(&SceneDocument::parse("scene.rvescene", CAMERA_SCENE).unwrap())
                .unwrap();
        let prepared = prepare_scene_with_model_loader(
            &resources.system.handle(),
            &resources.assets,
            "scene.rvescene",
            world,
            prefabs,
            [0; 32],
            true,
            |path| resources.assets.load_model(path).map_err(|e| e.to_string()),
        )
        .unwrap();
        let fast = &prepared.render_assets;
        assert!(fast.prefabs[path][0].as_ref().unwrap().animated);
        assert!(super::skinned_model_paths(fast).contains("hero.fbx"));
        assert_eq!(fast.clips["bend.fbx"][0].name, "bend");
        let cpu = fast.cpu_table();
        assert!(cpu.animation_models["hero.fbx"].meshes.is_empty());
        assert!(cpu.skin_instances.is_empty());
        let mut world = prepared.world;
        let mut bridge = crate::pipeline::build_animation(&world, &cpu);
        let handles = world
            .spawn(vec![world.reserve_object()], &template, Default::default())
            .unwrap();
        crate::pipeline::sync_animation(&world, &cpu, &mut bridge);
        bridge.advance(0.125);
        assert_eq!(
            bridge.animator(handles[0]).unwrap().time("bend"),
            Some(0.125)
        );
        assert!(!bridge.palette(handles[0]).unwrap().is_empty());
        let heavy = super::prepare_template(
            &resources.system.handle(),
            &resources.assets,
            path,
            &template,
            false,
            &|| false,
        )
        .unwrap();
        assert!(heavy.levels[0].as_ref().unwrap().animated);
        assert!(heavy.models["hero.fbx"].skeleton.is_some());
        assert_eq!(heavy.clips["bend.fbx"][0].name, "bend");
    }
    /// Хэш сцены [`TERRAIN_NETWORK_SCENE`] с рельефом [`network_terrain`]. То же значение закреплено
    /// в `editor/src/play.rs`: Play редактора, игрок и сервер обязаны считать одинаково.
    const TERRAIN_NETWORK_HASH: &str =
        "80c2bb3cd538c75d932d36ea126be6180e662ce415e3dcdb0c023fb934e4f684";
    const TERRAIN_NETWORK_SCENE: &str = "[[assets]]\npath='/island.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='ground'\nstatic=true\n[objects.transform]\nposition=[4,5,6]\n[objects.terrain]\nterrain='/island.rveterrain'\n";

    fn network_terrain() -> engine_terrain::Terrain {
        use engine_terrain::{ChunkCoord, GridRect, Terrain, TerrainDesc, TerrainLayer};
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
        terrain
    }

    /// Файлы проекта с тирейном: относительный путь и содержимое.
    fn network_files(terrain: &engine_terrain::Terrain) -> Vec<(String, Vec<u8>)> {
        let mut files = vec![
            ("terrain.rvescene".to_owned(), TERRAIN_NETWORK_SCENE.into()),
            ("ground.png".to_owned(), PNG_1X1.to_vec()),
            (
                "island.rveterrain".to_owned(),
                terrain.desc().to_toml().unwrap().into_bytes(),
            ),
        ];
        for (coord, chunk) in terrain.chunks() {
            files.push((
                format!("island.chunks/c_{}_{}.rvetchunk", coord.x, coord.z),
                chunk.encode().unwrap(),
            ));
        }
        files
    }

    fn network_region_files(terrain: &engine_terrain::Terrain) -> Vec<(String, Vec<u8>)> {
        use engine_terrain::{TerrainCoverage, TerrainDesc};
        let mut files = network_files(terrain);
        let manifest = VirtualPath::parse("island.rveterrain").unwrap();
        let coverage = TerrainCoverage::new(terrain.desc()).unwrap();
        for (region, _) in coverage.regions() {
            let path = TerrainDesc::far_region_path(&manifest, region).unwrap();
            let bytes = coverage
                .build_region(region, |c| {
                    let chunk = terrain.chunk(c).unwrap();
                    Ok((chunk.clone(), chunk.encode()?.len() as u64))
                })
                .unwrap();
            files.push((path.as_str().to_owned(), bytes));
        }
        files
    }

    fn network_hash(
        files: &[(String, Vec<u8>)],
        packed: bool,
        graphical: bool,
    ) -> Result<[u8; 32], String> {
        let project = TempProject::new();
        if packed {
            let mut archive = engine_pak::ArchiveWriter::new(
                fs::File::create(project.root().join("assets.rvepak")).unwrap(),
                engine_pak::WriterOptions::default(),
            )
            .unwrap();
            for (path, bytes) in files {
                archive
                    .add_local(VirtualPath::parse(path).unwrap(), bytes.as_slice(), None)
                    .unwrap();
            }
            archive.finish().unwrap();
        } else {
            for (path, bytes) in files {
                project.write(path, bytes);
            }
        }
        let mut system = ResourceSystem::start(ResourceConfig {
            root: project.root().to_owned(),
            source_mode: if packed {
                SourceMode::Auto
            } else {
                SourceMode::Loose
            },
            worker_count: 1,
            ..ResourceConfig::default()
        })
        .unwrap();
        let assets = Assets::with_resources(system.handle());
        let prepared = load_scene(&system.handle(), &assets, "terrain.rvescene", graphical);
        if graphical
            && files
                .iter()
                .any(|(p, _)| p.starts_with("island.chunks/far/"))
        {
            // Distant full sources are first needed by the network pass, never by
            // opening the v2 scene or building its initial physics world.
            let scene = prepared.as_ref().unwrap();
            let Ground::Streaming(initial) =
                &scene.render_assets.terrains["island.rveterrain"].terrain
            else {
                panic!("expected streaming terrain")
            };
            assert!(initial.hierarchy.is_some() && initial.far.is_none());
            let (_driver, sync) = scene
                .build_physics(&scene.physics_geometry(), &PhysicsSettings::default())
                .unwrap();
            assert!(
                sync.streamed_shape_coords("island.rveterrain")
                    .all(|c| c.x != 100)
            );
        }
        let hash = prepared.and_then(|scene| scene.network_scene_hash());
        drop(assets);
        system.shutdown().unwrap();
        hash
    }

    /// Рукопожатие в памяти: `Ok`, если клиент подключился, иначе причина отказа.
    fn handshake(server_hash: [u8; 32], client_hash: [u8; 32]) -> Result<(), String> {
        use engine_network::{
            Client, ClientConfig, NetworkEvent, Server, ServerConfig, ServerIdentity,
        };
        use std::time::{Duration, Instant};
        let mut now = Instant::now();
        let server_addr = "127.0.0.1:7777".parse().unwrap();
        let client_addr = "127.0.0.1:7778".parse().unwrap();
        let timeout = Duration::from_secs(5);
        let mut server = Server::new(
            ServerConfig {
                protocol_id: [1; 32],
                scene_hash: server_hash,
                max_clients: 1,
                password: None,
                timeout,
                position_step: 0.01,
            },
            ServerIdentity::ephemeral().unwrap(),
            now,
        )
        .unwrap();
        let mut client = Client::new(
            ClientConfig {
                protocol_id: [1; 32],
                scene_hash: client_hash,
                server: server_addr,
                fingerprint: None,
                insecure_no_pin: true,
                password: None,
                timeout,
                position_step: 0.01,
            },
            now,
        )
        .unwrap();
        for _ in 0..1000 {
            now += Duration::from_millis(20);
            let mut from_client = vec![client.update(now)];
            while let Some(output) = from_client.pop() {
                for event in output.events {
                    match event {
                        NetworkEvent::Connected { .. } => return Ok(()),
                        NetworkEvent::Disconnected { reason, .. } => return Err(reason),
                        _ => {}
                    }
                }
                for (_, datagram) in output.datagrams {
                    let replies = server.handle_datagram(client_addr, &datagram, now);
                    for (_, reply) in replies.datagrams {
                        from_client.push(client.handle_datagram(server_addr, &reply, now));
                    }
                }
            }
            for (_, datagram) in server.update(now).datagrams {
                client.handle_datagram(server_addr, &datagram, now);
            }
        }
        panic!("рукопожатие не завершилось");
    }

    // Route a small fixture through the actual CPU loader and the server
    // cache, leaving the document and all client inputs unchanged.
    fn prepare_network_server(resources: &LooseResources) -> PreparedScene {
        let handle = resources.system.handle();
        let mut prepared =
            load_scene(&handle, &resources.assets, "terrain.rvescene", false).unwrap();
        let path = "island.rveterrain";
        let terrain = &mut prepared
            .render_assets
            .terrains
            .get_mut(path)
            .unwrap()
            .terrain;
        let physics = engine_physics::PhysicsSceneDesc::from_world(
            &prepared.world,
            &[],
            glam::Vec3::ZERO,
            60,
            1,
        )
        .unwrap();
        let mut initial = crate::server_terrain::Startup::new(physics)
            .prepare(
                &handle,
                VirtualPath::parse(path).unwrap(),
                terrain.desc().clone(),
                &prepared.world,
                &|| false,
            )
            .unwrap();
        prepared
            .physics_shapes
            .insert_terrain_index(path, initial.source.index.clone());
        prepared
            .physics_shapes
            .set_streamed_chunks(path, std::mem::take(&mut initial.shapes));
        *terrain = Ground::Server(initial);
        let (_, sync) = prepared
            .build_physics(&[], &PhysicsSettings::default())
            .unwrap();
        assert_eq!(sync.streamed_shape_coords(path).count(), 0);
        prepared
    }

    #[test]
    fn network_scene_hash_server_matches_client_and_rejects_distant_changes_without_sockets() {
        let mut terrain = network_terrain();
        terrain
            .add_chunk(engine_terrain::ChunkCoord::new(100, 0))
            .unwrap();
        let files = network_region_files(&terrain);
        let project = TempProject::new();
        for (path, bytes) in &files {
            project.write(path, bytes);
        }
        let resources = LooseResources::new(project.root());
        let server = prepare_network_server(&resources);
        let server_hash = server.network_scene_hash_until(&|| false).unwrap();
        let client_hash = network_hash(&files, true, true).unwrap();
        assert_eq!(server_hash, client_hash);
        assert_eq!(handshake(server_hash, client_hash), Ok(()));
        terrain.set_height_q(25601, 1, 42).unwrap();
        for (path, bytes) in network_files(&terrain) {
            project.write(&path, &bytes);
        }
        let changed = prepare_network_server(&resources)
            .network_scene_hash_until(&|| false)
            .unwrap();
        assert_ne!(changed, client_hash);
        assert_eq!(
            handshake(changed, client_hash),
            Err("версия сцены не совпадает".to_owned())
        );
    }

    #[test]
    fn terrain_quit_interrupts_scene_read_both_digests_and_the_ready_boundary() {
        use crate::{headless, pipeline::ScriptControl};
        let project = TempProject::new();
        for (path, bytes) in network_files(&network_terrain()) {
            project.write(&path, &bytes);
        }
        let mut resources = LooseResources::new(project.root());
        let (tx, rx) = flume::unbounded();
        let gate = Arc::new(headless::Startup::default());
        let stop: Arc<dyn Fn() -> bool + Send + Sync> = {
            let gate = gate.clone();
            Arc::new(move || gate.stopped())
        };
        let h = resources
            .system
            .handle()
            .interruptible(&stop)
            .with_job_hook({
                let tx = tx.clone();
                let gate = gate.clone();
                Arc::new(move |path, stat| {
                    if !stat && path.ends_with(".rvetchunk") {
                        headless::read_quit(&b"quit\n"[..], &tx, &gate);
                    }
                })
            });
        let load = super::load_scene_interruptible(
            &h,
            &Assets::with_resources(h.clone()),
            "terrain.rvescene",
            false,
            &PhysicsSettings::default(),
            &*stop,
        );
        assert!(matches!(load, Err(LoadError::Interrupted)));
        assert!(matches!(rx.try_recv(), Ok(ScriptControl::Shutdown)));
        assert_eq!(gate.exit_code(2), 0);

        let eager = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "terrain.rvescene",
            false,
        )
        .unwrap();
        let streamed = prepare_network_server(&resources);
        for prepared in [&eager, &streamed] {
            let gate = headless::Startup::default();
            let calls = Cell::new(0);
            let cancelled = prepared.network_scene_hash_until(&|| {
                calls.set(calls.get() + 1);
                if calls.get() == 4 {
                    headless::read_quit(&b"quit\n"[..], &tx, &gate);
                }
                gate.stopped()
            });
            assert!(cancelled.unwrap_err().contains("interrupted"));
            assert_eq!(gate.exit_code(2), 0);
            assert!(matches!(rx.try_recv(), Ok(ScriptControl::Shutdown)));
        }
        for before_ready in [true, false] {
            let gate = headless::Startup::default();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            ready_tx.send(Ok(())).unwrap();
            if before_ready {
                headless::read_quit(&b"quit\n"[..], &tx, &gate);
            }
            let result = crate::wait_scripts_ready_with_editor(
                &ready_rx,
                &engine_script::ScriptInterruptHandle::new(),
                std::time::Duration::from_secs(1),
                std::time::Duration::ZERO,
                &mut false,
                Some(|| gate.stopped()),
            );
            if before_ready {
                assert_eq!(result.unwrap_err().0, 0);
            } else {
                result.unwrap();
                headless::read_quit(&b"quit\n"[..], &tx, &gate);
            }
            gate.ready(&tx, streamed.render_assets.cpu_table());
            assert!(matches!(rx.try_recv(), Ok(ScriptControl::Shutdown)));
            assert!(rx.is_empty());
        }
        let gate = headless::Startup::default();
        gate.ready(&tx, streamed.render_assets.cpu_table());
        headless::read_quit(&b"quit\n"[..], &tx, &gate);
        assert!(matches!(rx.try_recv(), Ok(ScriptControl::Background(true))));
        assert!(matches!(rx.try_recv(), Ok(ScriptControl::Go(_))));
        assert!(matches!(rx.try_recv(), Ok(ScriptControl::Shutdown)));
        assert_eq!(
            crate::finish_failed_start(
                &mut resources.system,
                &mut None,
                gate.exit_code(2),
                String::new()
            ),
            0
        );
    }

    #[test]
    fn network_scene_hash_matches_across_packaging_headless_and_chunk_order() {
        let terrain = network_terrain();
        let files = network_files(&terrain);
        let hash = network_hash(&files, false, false).unwrap();
        let hex = hash.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex, TERRAIN_NETWORK_HASH);
        assert_eq!(hash, network_hash(&files, false, true).unwrap());
        assert_eq!(hash, network_hash(&files, true, false).unwrap());

        let mut desc = terrain.desc().clone();
        desc.chunks.reverse();
        let chunks = terrain.chunks().map(|(_, chunk)| chunk.clone()).collect();
        let reordered = engine_terrain::Terrain::from_parts(desc, chunks).unwrap();
        let reordered = network_hash(&network_files(&reordered), false, false).unwrap();
        assert_eq!(hash, reordered);
        assert_eq!(handshake(hash, reordered), Ok(()));
    }

    #[test]
    fn network_scene_hash_includes_terrain_outside_the_streaming_radius() {
        let mut terrain = network_terrain();
        terrain
            .add_chunk(engine_terrain::ChunkCoord::new(100, 0))
            .unwrap();
        let files = network_files(&terrain);
        let server = network_hash(&files, false, false).unwrap();
        assert_eq!(server, network_hash(&files, false, true).unwrap());
        terrain.set_height_q(25601, 1, 42).unwrap();
        assert_ne!(
            server,
            network_hash(&network_files(&terrain), false, true).unwrap()
        );
    }

    #[test]
    fn network_scene_hash_matches_v2_loose_packed_and_headless_including_distant_sources() {
        let mut terrain = network_terrain();
        let files = network_region_files(&terrain);
        let reference = network_hash(&files, false, false).unwrap();
        assert_eq!(
            reference
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            TERRAIN_NETWORK_HASH
        );
        for packed in [false, true] {
            assert_eq!(network_hash(&files, packed, true).unwrap(), reference);
        }

        terrain
            .add_chunk(engine_terrain::ChunkCoord::new(100, 0))
            .unwrap();
        let files = network_region_files(&terrain);
        let original = network_hash(&files, false, false).unwrap();
        terrain.set_height_q(25601, 1, 42).unwrap();
        let raised = network_region_files(&terrain);
        let changed = network_hash(&raised, false, false).unwrap();
        assert_ne!(original, changed);
        for packed in [false, true] {
            assert_eq!(network_hash(&files, packed, true).unwrap(), original);
            assert_eq!(network_hash(&raised, packed, true).unwrap(), changed);
        }
    }

    #[test]
    fn network_scene_hash_rejects_missing_damaged_and_stale_v2_sources_outside_the_window() {
        const DISTANT: &str = "island.chunks/c_100_0.rvetchunk";
        let mut terrain = network_terrain();
        terrain
            .add_chunk(engine_terrain::ChunkCoord::new(100, 0))
            .unwrap();
        let files = network_region_files(&terrain);
        for damage in ["missing", "short", "corrupt", "stale"] {
            let mut bad = files.clone();
            let i = bad.iter().position(|(p, _)| p == DISTANT).unwrap();
            match damage {
                "missing" => {
                    bad.remove(i);
                }
                "short" => {
                    bad[i].1.pop();
                }
                "corrupt" => bad[i].1[0] ^= 1,
                // Change only the height base, leaving a valid file of the same length.
                "stale" => bad[i].1[14] ^= 1,
                _ => unreachable!(),
            }
            for packed in [false, true] {
                let error = network_hash(&bad, packed, true).unwrap_err();
                assert!(error.contains(DISTANT), "{damage} packed={packed}: {error}");
            }
        }
    }

    #[test]
    fn network_scene_hash_checks_the_pinned_v2_revision_after_physics_build() {
        let project = TempProject::new();
        let mut terrain = network_terrain();
        terrain
            .add_chunk(engine_terrain::ChunkCoord::new(100, 0))
            .unwrap();
        for (path, bytes) in network_region_files(&terrain) {
            project.write(&path, &bytes);
        }
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "terrain.rvescene",
            true,
        )
        .unwrap();
        let _physics = prepared
            .build_physics(&prepared.physics_geometry(), &PhysicsSettings::default())
            .unwrap();
        terrain.set_height_q(25601, 1, 42).unwrap();
        for (path, bytes) in network_region_files(&terrain) {
            if path == "island.chunks/c_100_0.rvetchunk"
                || path == "island.chunks/far/r_6_0.rvetfar"
            {
                project.write(&path, &bytes);
            }
        }
        let error = prepared.network_scene_hash().unwrap_err();
        assert!(error.contains("r_6_0.rvetfar"), "{error}");
    }

    #[test]
    fn different_terrain_height_or_hole_is_refused_by_the_handshake() {
        let terrain = network_terrain();
        let server = network_hash(&network_files(&terrain), false, false).unwrap();

        let mut raised = terrain.clone();
        let height = raised.height_q_at(10, 10).unwrap();
        raised.set_height_q(10, 10, height + 1).unwrap();
        let mut hole = terrain.clone();
        hole.remove_chunk(engine_terrain::ChunkCoord::new(-1, 0))
            .unwrap();
        for changed in [raised, hole] {
            let client = network_hash(&network_files(&changed), false, true).unwrap();
            assert_ne!(server, client);
            assert_eq!(
                handshake(server, client),
                Err("версия сцены не совпадает".to_owned())
            );
        }
    }

    #[test]
    fn missing_or_damaged_terrain_chunk_fails_loading_with_its_path() {
        const CHUNK: &str = "island.chunks/c_0_0.rvetchunk";
        let files = network_files(&network_terrain());
        let mut missing = files.clone();
        missing.retain(|(path, _)| path != CHUNK);
        let mut damaged = files;
        let chunk = damaged.iter_mut().find(|(path, _)| path == CHUNK).unwrap();
        chunk.1.truncate(chunk.1.len() / 2);
        for files in [missing, damaged] {
            let error = network_hash(&files, false, false).unwrap_err();
            assert!(error.contains(CHUNK), "{error}");
        }
    }

    #[test]
    fn network_scene_hash_without_terrain_is_the_document_hash() {
        let files = [("terrain.rvescene".to_owned(), CAMERA_SCENE.into())];
        let document = SceneDocument::parse("terrain.rvescene", CAMERA_SCENE).unwrap();
        assert_eq!(
            network_hash(&files, false, false).unwrap(),
            engine_network::replication::scene_hash(&document)
        );
    }

    #[test]
    fn terrain_load_scene_builds_headless_bodies_at_sampled_surface_height() {
        use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc, TerrainLayer};
        use glam::Vec3;
        let project = TempProject::new();
        let mut descriptor = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
        descriptor.height_step = 0.25;
        descriptor.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
        project.write(
            "terrain/island.rveterrain",
            descriptor.to_toml().unwrap().as_bytes(),
        );
        project.write("ground.png", PNG_1X1);
        for &coord in &descriptor.chunks {
            let mut chunk = TerrainChunk::new(coord, 0).unwrap();
            let heights: Vec<_> = (0..=256)
                .flat_map(|z| (0..=256).map(move |x| -100 + 2 * (i64::from(coord.x) * 256 + x) + z))
                .collect();
            chunk.replace_heights_q(&heights).unwrap();
            project.write(
                &format!("terrain/island.chunks/c_{}_0.rvetchunk", coord.x),
                &chunk.encode().unwrap(),
            );
        }
        let source = format!(
            "{CAMERA_SCENE}\n[[assets]]\npath='/terrain/island.rveterrain'\n[[objects]]\nid='ground'\nstatic=true\n[objects.transform]\nposition=[4,5,6]\n[objects.terrain]\nterrain='/terrain/island.rveterrain'\n"
        );
        project.write("terrain.rvescene", source.as_bytes());
        let resources = LooseResources::new(project.root());
        let prepared = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "terrain.rvescene",
            false,
        )
        .unwrap();
        let (driver, sync) = prepared
            .build_physics(&prepared.physics_geometry(), &PhysicsSettings::default())
            .unwrap();
        let ground = prepared.world.handle("ground").unwrap();
        assert_eq!(sync.terrain_bindings()[&ground].len(), 2);
        let snapshot = driver.world().query_snapshot().unwrap();
        let Ground::Full(terrain) =
            &prepared.render_assets.terrains["terrain/island.rveterrain"].terrain
        else {
            panic!("headless scene needs full terrain");
        };
        let weak = Arc::downgrade(terrain);
        let mut table = super::GpuSceneTable {
            full_terrains: prepared.render_assets.full_terrains(),
            ..Default::default()
        };
        let views = table.script_terrains();
        for x in [0.25, 255.75, 256.25, 511.5] {
            let ray =
                engine_physics::Ray::new(Vec3::new(x as f32 + 4., 500., 16.25), -Vec3::Y, 1000.)
                    .unwrap();
            let hit = snapshot
                .raycast(&ray, engine_physics::QueryFilter::default())
                .unwrap()
                .unwrap();
            assert_eq!(sync.object_for_body(hit.body), Some(ground));
            let expected = terrain.height_at(x, 10.25).unwrap() + 5.;
            let sample = views["terrain/island.rveterrain"]
                .sample([4., 5., 6.], x + 4., 16.25, true)
                .unwrap();
            assert!(!sample.approximate);
            assert_eq!(sample.height, expected);
            assert!(
                (hit.point.to_meters().y - expected).abs() < 1e-3,
                "{hit:?} expected {expected}"
            );
        }
        project.write(
            "disabled.rvescene",
            source
                .replace("[objects.terrain]", "[objects.terrain]\ncollides=false")
                .as_bytes(),
        );
        let disabled = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "disabled.rvescene",
            false,
        )
        .unwrap();
        assert!(
            disabled
                .build_physics(&disabled.physics_geometry(), &PhysicsSettings::default())
                .unwrap()
                .1
                .terrain_bindings()
                .is_empty()
        );
        assert!(
            prepared
                .build_physics(&prepared.physics_geometry(), &PhysicsSettings::default())
                .is_ok()
        );
        let desc = engine_physics::PhysicsSceneDesc::from_world(
            &prepared.world,
            &[],
            glam::Vec3::ZERO,
            60,
            8,
        )
        .unwrap();
        assert!(
            desc.build_with_terrains(&prepared.world, &mut disabled.physics_shapes.clone())
                .is_err()
        );
        drop(prepared.render_assets);
        table.full_terrains.clear();
        assert!(weak.upgrade().is_some());
        drop(views);
        assert!(weak.upgrade().is_none());

        project.write("ground.rvephysmat", b"bounciness=-1\n");
        let bad = source.replace(
            "[objects.terrain]",
            "[[assets]]\npath='/ground.rvephysmat'\n[objects.terrain]",
        ) + "physics_material='/ground.rvephysmat'\n";
        project.write("bad.rvescene", bad.as_bytes());
        let error = load_scene(
            &resources.system.handle(),
            &resources.assets,
            "bad.rvescene",
            false,
        )
        .err()
        .expect("invalid terrain material must fail loading");
        assert!(error.contains("bounciness"), "{error}");
    }
}

#[cfg(test)]
mod material_resource_ownership_tests {
    use super::{
        MaterialResourceDependencies, MaterialResourceOwnership, MaterialResourceReleases,
    };
    use std::collections::HashSet;

    fn dependencies(
        textures: impl IntoIterator<Item = u32>,
        shader: Option<u32>,
    ) -> MaterialResourceDependencies<u32, u32> {
        MaterialResourceDependencies {
            textures: textures.into_iter().collect(),
            shader,
        }
    }

    #[test]
    fn dynamic_material_dependencies_are_shared_and_retired_with_the_last_material() {
        let mut ownership = MaterialResourceOwnership::<u32, u32, u32>::default();
        ownership.retain_material(100, dependencies([1, 2], Some(11)));
        ownership.retain_material(200, dependencies([2], Some(12)));

        let first = ownership.release_materials([100]);
        assert_eq!(first.textures, HashSet::from([1]));
        assert_eq!(first.shaders, HashSet::from([11]));
        assert!(!ownership.keeps_texture(1));
        assert!(ownership.keeps_texture(2));
        assert!(!ownership.keeps_shader(11));
        assert!(ownership.keeps_shader(12));

        let released = ownership.release_materials([200]);
        assert_eq!(released.textures, HashSet::from([2]));
        assert_eq!(released.shaders, HashSet::from([12]));
        assert_eq!(
            ownership.release_materials([200]),
            MaterialResourceReleases::default()
        );
    }

    #[test]
    fn scene_cache_owners_release_unique_resources_once_and_share_live_dependencies() {
        fn apply(
            resources: MaterialResourceReleases<u32, u32>,
            live: &mut HashSet<u32>,
            destroyed: &mut HashSet<(&'static str, u32)>,
        ) {
            for id in resources.textures {
                assert!(
                    live.remove(&id),
                    "texture {id} released twice or was not live"
                );
                assert!(destroyed.insert(("texture", id)));
            }
            for id in resources.shaders {
                assert!(
                    live.remove(&id),
                    "shader {id} released twice or was not live"
                );
                assert!(destroyed.insert(("shader", id)));
            }
        }

        let mut ownership = MaterialResourceOwnership::<u32, u32, u32>::default();
        ownership.retain_scene_textures(1, HashSet::from([1, 2]));
        ownership.retain_scene_textures(2, HashSet::from([2, 3]));
        ownership.retain_material(100, dependencies([2, 4], Some(10)));

        let mut live = HashSet::from([1, 2, 3, 4, 10]);
        let mut destroyed = HashSet::new();
        apply(
            ownership.release_scene_textures([2]),
            &mut live,
            &mut destroyed,
        );
        assert_eq!(live, HashSet::from([1, 2, 4, 10]));
        apply(
            ownership.release_scene_textures([1]),
            &mut live,
            &mut destroyed,
        );
        assert_eq!(live, HashSet::from([2, 4, 10]));
        apply(
            ownership.release_materials([100]),
            &mut live,
            &mut destroyed,
        );
        assert!(live.is_empty());
        apply(
            ownership.release_scene_textures([1, 2]),
            &mut live,
            &mut destroyed,
        );
        apply(
            ownership.release_materials([100]),
            &mut live,
            &mut destroyed,
        );
        assert_eq!(destroyed.len(), 5);
    }

    #[test]
    fn repeated_scene_replacements_keep_cache_ownership_bounded() {
        let mut ownership = MaterialResourceOwnership::<u32, u32, u32>::default();
        for generation in 1..=64 {
            ownership
                .retain_scene_textures(generation, HashSet::from([generation as u32 + 100, 42]));
            if generation > 1 {
                let released = ownership.release_scene_textures([generation - 1]);
                assert_eq!(released.textures, HashSet::from([generation as u32 + 99]));
            }
            assert!(ownership.scene_texture_refs.len() <= 2);
            assert!(ownership.keeps_texture(42));
        }
        assert_eq!(
            ownership.release_scene_textures([64]).textures,
            HashSet::from([164, 42])
        );
    }

    #[test]
    fn stale_success_releases_unique_material_dependencies_once_and_failed_uploads_do_not_pin_them()
    {
        let mut ownership = MaterialResourceOwnership::<u32, u32, u32>::default();
        ownership.retain_material(300, dependencies([3], Some(13)));
        let stale = ownership.release_materials([300]);
        assert_eq!(stale.textures, HashSet::from([3]));
        assert_eq!(stale.shaders, HashSet::from([13]));
        assert_eq!(
            ownership.release_materials([300]),
            MaterialResourceReleases::default(),
            "a stale successful upload's unique dependencies are released only once"
        );

        // A failed upload can cache dependencies before material creation, but no material owns them.
        assert!(!ownership.keeps_texture(4));
        assert!(!ownership.keeps_shader(14));
    }
}

#[cfg(test)]
mod scene_upload_rollback_tests {
    use super::{
        GpuTextureCache, SceneUploadCleanupGpu, SceneUploadResources, TextureColorSpace,
        TextureRole, remove_new_cached_textures, restore_shader_cache, rollback_scene_upload,
    };
    use std::collections::{HashMap, HashSet};

    #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
    enum Kind {
        Mesh,
        Material,
        ErrorMaterial,
        Skin,
        ScreenShader,
        ColorLut,
        Particle,
        UiTexture,
        Texture,
        SurfaceShader,
        Terrain,
    }

    #[derive(Debug)]
    struct MockGpu {
        fail_at: Kind,
        next_id: usize,
        live: HashSet<(Kind, usize)>,
        destroyed: Vec<(Kind, usize)>,
    }

    impl MockGpu {
        fn create(&mut self, kind: Kind) -> Result<usize, ()> {
            if self.fail_at == kind {
                return Err(());
            }
            let id = self.next_id;
            self.next_id += 1;
            self.live.insert((
                if kind == Kind::ErrorMaterial {
                    Kind::Material
                } else {
                    kind
                },
                id,
            ));
            Ok(id)
        }

        fn release(&mut self, kind: Kind, id: usize) -> Result<(), String> {
            if !self.live.remove(&(kind, id)) {
                return Err(format!("{kind:?} {id} was released more than once"));
            }
            self.destroyed.push((kind, id));
            Ok(())
        }
    }

    impl SceneUploadCleanupGpu for MockGpu {
        type Mesh = usize;
        type Material = usize;
        type Skin = usize;
        type ScreenShader = usize;
        type ColorLut = usize;
        type Particle = usize;
        type UiTexture = usize;
        type Texture = usize;
        type SurfaceShader = usize;
        type Terrain = usize;

        fn destroy_mesh(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Mesh, id)
        }
        fn destroy_material(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Material, id)
        }
        fn destroy_skin(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Skin, id)
        }
        fn destroy_screen_shader(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::ScreenShader, id)
        }
        fn destroy_color_lut(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::ColorLut, id)
        }
        fn destroy_particle(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Particle, id)
        }
        fn destroy_ui_texture(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::UiTexture, id)
        }
        fn destroy_texture(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Texture, id)
        }
        fn destroy_surface_shader(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::SurfaceShader, id)
        }
        fn destroy_terrain(&mut self, id: usize) -> Result<(), String> {
            self.release(Kind::Terrain, id)
        }
    }

    #[test]
    fn failures_at_each_upload_stage_release_only_created_ids_once() {
        let stages = [
            Kind::Mesh,
            Kind::Material,
            Kind::ErrorMaterial,
            Kind::Texture,
            Kind::SurfaceShader,
            Kind::UiTexture,
            Kind::ScreenShader,
            Kind::ColorLut,
            Kind::Skin,
            Kind::Terrain,
            Kind::Particle,
        ];
        for fail_at in stages {
            let mut gpu = MockGpu {
                fail_at,
                next_id: 2,
                live: HashSet::from([
                    (Kind::Texture, 1),
                    (Kind::Material, 1),
                    (Kind::SurfaceShader, 1),
                ]),
                destroyed: Vec::new(),
            };
            let original_textures = HashSet::from([1]);
            let original_shader_paths = HashSet::from(["old.glsl".to_owned()]);
            let mut texture_cache = GpuTextureCache::<usize>::default();
            texture_cache.model.insert(
                (
                    "old.png".to_owned(),
                    0,
                    TextureColorSpace::Srgb,
                    TextureRole::Color,
                ),
                1,
            );
            let mut shader_cache = HashMap::from([("old.glsl".to_owned(), Ok(1))]);
            let mut material_cache = HashMap::new();
            let original_error_material = Some(1);
            let mut error_material = original_error_material;
            let mut resources = SceneUploadResources::<MockGpu>::default();
            let mut failed = false;
            for kind in stages {
                let id = match gpu.create(kind) {
                    Ok(id) => id,
                    Err(()) => {
                        failed = true;
                        break;
                    }
                };
                match kind {
                    Kind::Mesh => {
                        resources.meshes.insert(id);
                    }
                    Kind::Material => {
                        material_cache.insert("uploaded".to_owned(), id);
                    }
                    Kind::ErrorMaterial => {
                        error_material = Some(id);
                    }
                    Kind::Texture => {
                        texture_cache.scene.insert(
                            (
                                "new.png".to_owned(),
                                TextureColorSpace::Srgb,
                                TextureRole::Color,
                            ),
                            id,
                        );
                    }
                    Kind::SurfaceShader => {
                        shader_cache.insert("new.glsl".to_owned(), Ok(id));
                    }
                    Kind::Skin => {
                        resources.skins.insert(id);
                    }
                    Kind::ScreenShader => {
                        resources.screen_shaders.insert(id);
                    }
                    Kind::ColorLut => {
                        resources.color_luts.insert(id);
                    }
                    Kind::Particle => {
                        resources.particles.insert(id);
                    }
                    Kind::Terrain => {
                        resources.terrains.insert(id);
                    }
                    Kind::UiTexture => {
                        resources.ui_textures.insert(id);
                    }
                }
            }
            assert!(failed, "mock failure stage {fail_at:?} was not reached");
            rollback_scene_upload(
                &mut gpu,
                &original_textures,
                &original_shader_paths,
                original_error_material,
                &mut texture_cache,
                &mut shader_cache,
                &material_cache,
                &mut error_material,
                &mut resources,
            );
            assert_eq!(
                gpu.live,
                HashSet::from([
                    (Kind::Texture, 1),
                    (Kind::Material, 1),
                    (Kind::SurfaceShader, 1),
                ])
            );
            assert_eq!(texture_cache.ids(), original_textures);
            assert_eq!(
                shader_cache,
                HashMap::from([("old.glsl".to_owned(), Ok(1))])
            );
            assert_eq!(error_material, original_error_material);
            let destroyed = gpu.destroyed.iter().copied().collect::<HashSet<_>>();
            assert_eq!(destroyed.len(), gpu.destroyed.len(), "{fail_at:?}: {gpu:?}");
            if fail_at == Kind::Particle {
                assert!(
                    gpu.destroyed.iter().any(|(kind, _)| *kind == Kind::Terrain),
                    "terrain created before the failing stage must roll back: {gpu:?}"
                );
            }
            resources.rollback(&mut gpu);
            assert_eq!(
                gpu.destroyed.len(),
                destroyed.len(),
                "{fail_at:?}: double release"
            );
        }
    }

    #[test]
    fn failed_upload_restores_texture_and_shader_cache_entries() {
        let mut textures = GpuTextureCache::<usize>::default();
        textures.model.insert(
            (
                "model.png".to_owned(),
                0,
                TextureColorSpace::Srgb,
                TextureRole::Color,
            ),
            1,
        );
        textures.scene.insert(
            (
                "scene.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Color,
            ),
            2,
        );
        textures.scene.insert(
            (
                "new.png".to_owned(),
                TextureColorSpace::Srgb,
                TextureRole::Color,
            ),
            3,
        );
        assert_eq!(
            remove_new_cached_textures(&mut textures, &HashSet::from([1, 2])),
            HashSet::from([3])
        );
        assert_eq!(textures.ids(), HashSet::from([1, 2]));

        let mut shaders = HashMap::from([
            ("old.glsl".to_owned(), Ok(10_usize)),
            ("broken-old.glsl".to_owned(), Err("old failure".to_owned())),
            ("new.glsl".to_owned(), Ok(11_usize)),
            ("broken-new.glsl".to_owned(), Err("new failure".to_owned())),
        ]);
        assert_eq!(
            restore_shader_cache(
                &mut shaders,
                &HashSet::from(["old.glsl".to_owned(), "broken-old.glsl".to_owned(),])
            ),
            HashSet::from([11])
        );
        assert_eq!(shaders.len(), 2);
        assert_eq!(shaders.get("old.glsl"), Some(&Ok(10)));
        assert_eq!(
            shaders.get("broken-old.glsl"),
            Some(&Err("old failure".to_owned()))
        );
    }
}

#[cfg(test)]
mod terrain_prepare_tests {
    use super::{
        LoadError, PreparedPrefabs, PreparedScene, prepare_scene_with_loaders_interruptible,
    };
    use engine_assets::{Assets, TextureData};
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_scene::{SceneDocument, World};
    use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc, TerrainLayer};
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    struct TempProject(PathBuf);

    impl TempProject {
        fn new() -> Self {
            let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "rve-runtime-terrain-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn write(&self, path: &str, bytes: &[u8]) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempProject {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn terrain_scene(object_count: usize) -> World {
        terrain_scene_with_manifest_path(object_count, "/terrain/island.rveterrain")
    }

    fn terrain_scene_with_manifest_path(object_count: usize, manifest_path: &str) -> World {
        let mut source = format!(
            "[[assets]]\npath = \"{manifest_path}\"\n\n[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n"
        );
        for index in 0..object_count {
            source.push_str(&format!(
                "\n[[objects]]\nid = \"terrain_{index}\"\nstatic = true\n[objects.terrain]\nterrain = \"{manifest_path}\"\n"
            ));
        }
        let document = SceneDocument::parse("scene.rvescene", &source).unwrap();
        World::from_document(&document).unwrap()
    }

    #[test]
    fn cooked_terrain_reads_only_declared_chains_and_rejects_damage_or_cancellation() {
        use engine_assets::lit::{
            Entry, LitMap, LitTexture, TerrainMaps, manifest_path, payload_path,
        };
        use engine_files::VirtualPath;
        use engine_pak::{ArchiveSetRegistry, ArchiveWriter, WriterOptions};
        let path = "/ground.rveterrain";
        let desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/absent.png")]);
        for corrupt in [false, true] {
            let project = TempProject::new();
            let mut files = std::collections::BTreeMap::new();
            let mut table = b"base\0".to_vec();
            TerrainMaps {
                size: [1, 1],
                bc5: true,
                layers: vec![(0, false, [0.5; 4])],
            }
            .append(&mut table);
            for map in [LitMap::Base, LitMap::Normal, LitMap::Occlusion] {
                let n = if map == LitMap::Occlusion { 8 } else { 16 };
                let mut bytes = LitTexture::new(map, 1, 1, vec![0; n]).unwrap().encode();
                let hash = *blake3::hash(&bytes).as_bytes();
                Entry {
                    part: 0,
                    map,
                    blend: false,
                    hash,
                }
                .append(&mut table);
                if corrupt && map == LitMap::Normal {
                    bytes[0] ^= 1;
                }
                files.insert(payload_path("base", &hash), bytes);
            }
            files.insert(manifest_path(path), table);
            let registry = "/rve/assets.toml";
            files.insert(registry.into(), Vec::new());
            let assignments = files
                .keys()
                .map(|p| (VirtualPath::parse(p).unwrap(), "base".to_owned()))
                .collect();
            let index = ArchiveSetRegistry::new(vec!["base".into()], assignments)
                .unwrap()
                .to_toml()
                .unwrap();
            files.insert(registry.into(), index.into_bytes());
            let mut writer =
                ArchiveWriter::new(std::io::Cursor::new(Vec::new()), WriterOptions::default())
                    .unwrap();
            for (p, bytes) in files {
                writer
                    .add_local(VirtualPath::parse(&p).unwrap(), bytes.as_slice(), None)
                    .unwrap();
            }
            project.write(
                "base.rvepak",
                &writer.finish().unwrap().into_inner().into_inner(),
            );
            let mut resources = ResourceSystem::start(ResourceConfig {
                root: project.root().to_owned(),
                source_mode: SourceMode::Registry,
                worker_count: 1,
                ..ResourceConfig::default()
            })
            .unwrap();
            let assets = Assets::with_resources(resources.handle());
            let run = |stop: &dyn Fn() -> bool| {
                super::Cooked::default().terrain(
                    &assets,
                    path,
                    &desc,
                    &mut |_| panic!("unexpected PNG decode"),
                    stop,
                )
            };
            let polls = Cell::new(0);
            assert!(matches!(
                run(&|| {
                    polls.set(polls.get() + 1);
                    polls.get() >= 4
                }),
                Err(LoadError::Interrupted)
            ));
            if corrupt {
                assert!(
                    matches!(run(&|| false), Err(LoadError::Failed(e)) if e.contains("layer 0 Normal") && e.contains("checksum"))
                );
            } else {
                let maps = run(&|| false).unwrap().unwrap();
                assert_eq!(maps.layers[0].cooked.as_ref().unwrap().mean, [0.5; 4]);
                assert!(maps.layers[0].albedo.is_empty());
            }
            resources.shutdown().unwrap();
        }
    }

    #[test]
    fn regional_player_loads_loose_and_packed_and_honors_legacy_precedence() {
        use engine_files::VirtualPath;
        use engine_pak::{ArchiveSetRegistry, ArchiveWriter, WriterOptions};
        use engine_terrain::{FarRegionCoord, TerrainCoverage, TerrainFarBuilder};
        let c = ChunkCoord::new(0, 0);
        let manifest_path = "/terrain/island.rveterrain";
        let distant = ChunkCoord::new(100, 0);
        let text = manifest(vec![c, distant]);
        let desc = TerrainDesc::from_toml(&text).unwrap();
        let full = TerrainChunk::new(c, 0).unwrap();
        let bytes = full.encode().unwrap();
        let len = bytes.len() as u64;
        let remote = TerrainChunk::new(distant, 0).unwrap();
        let remote_bytes = remote.encode().unwrap();
        let mut builder = TerrainFarBuilder::new(&desc);
        builder.add(&remote, remote_bytes.len() as u64).unwrap();
        builder.add(&full, len).unwrap();
        let legacy = builder.finish().unwrap().encode().unwrap();
        let region = TerrainCoverage::new(&desc)
            .unwrap()
            .build_region(FarRegionCoord::of(c), |_| Ok((full.clone(), len)))
            .unwrap();
        let remote_region = TerrainCoverage::new(&desc)
            .unwrap()
            .build_region(FarRegionCoord::of(distant), |_| {
                Ok((remote.clone(), remote_bytes.len() as u64))
            })
            .unwrap();
        let nav_world = || {
            World::from_document(
                &SceneDocument::parse(
                    "scene.rvescene",
                    r#"
[navigation]
cell_size=2.0
[[assets]]
path="/terrain/island.rveterrain"
[[objects]]
id="camera"
[objects.camera]
active=true
[[objects]]
id="ground"
static=true
[objects.terrain]
terrain="/terrain/island.rveterrain"
"#,
                )
                .unwrap(),
            )
            .unwrap()
        };
        let mut sidecar = std::io::Cursor::new(Vec::new());
        let ground =
            engine_terrain::Terrain::from_parts(desc.clone(), vec![full.clone(), remote]).unwrap();
        engine_nav_scene::bake(
            engine_nav_scene::NavInputs {
                world: &nav_world(),
                models: &[],
                terrain: &|_| Some(&ground),
            },
            &mut sidecar,
            &|| false,
        )
        .unwrap();
        for source_mode in [SourceMode::Loose, SourceMode::Registry, SourceMode::Auto] {
            let packed = source_mode != SourceMode::Loose;
            let auto = source_mode == SourceMode::Auto;
            for mode in ["v1", "v2", "both", "missing", "index", "frame", "stale"] {
                if auto && !matches!(mode, "v1" | "v2") {
                    continue;
                }
                let project = TempProject::new();
                let mut files = std::collections::BTreeMap::from([
                    (manifest_path, text.as_bytes().to_vec()),
                    ("/terrain/island.chunks/c_0_0.rvetchunk", bytes.clone()),
                    (
                        "/terrain/island.chunks/c_100_0.rvetchunk",
                        remote_bytes.clone(),
                    ),
                ]);
                if mode == "stale" {
                    files
                        .get_mut("/terrain/island.chunks/c_0_0.rvetchunk")
                        .unwrap()[14] ^= 1;
                }
                if matches!(mode, "v1" | "both" | "stale") {
                    files.insert("/terrain/island.chunks/far.rvetfar", legacy.clone());
                }
                if !matches!(mode, "v1" | "missing") {
                    let mut data = region.clone();
                    if mode == "index" {
                        data[64] ^= 1
                    }
                    if mode == "frame" {
                        *data.last_mut().unwrap() ^= 1
                    }
                    files.insert("/terrain/island.chunks/far/r_0_0.rvetfar", data);
                    files.insert(
                        "/terrain/island.chunks/far/r_6_0.rvetfar",
                        remote_region.clone(),
                    );
                }
                if auto {
                    files.insert("/scene.rvenav", sidecar.get_ref().clone());
                }
                if packed {
                    let registry = "/rve/assets.toml";
                    files.insert(registry, Vec::new());
                    let assignments = files
                        .keys()
                        .map(|p| (VirtualPath::parse(p).unwrap(), "base".into()))
                        .collect();
                    let index = ArchiveSetRegistry::new(vec!["base".into()], assignments)
                        .unwrap()
                        .to_toml()
                        .unwrap();
                    files.insert(registry, index.into_bytes());
                    let mut writer = ArchiveWriter::new(
                        std::io::Cursor::new(Vec::new()),
                        WriterOptions::default(),
                    )
                    .unwrap();
                    for (p, b) in files {
                        writer
                            .add_local(VirtualPath::parse(p).unwrap(), b.as_slice(), None)
                            .unwrap();
                    }
                    project.write(
                        "base.rvepak",
                        &writer.finish().unwrap().into_inner().into_inner(),
                    );
                } else {
                    for (p, b) in files {
                        project.write(&p[1..], &b)
                    }
                }
                let mut system = ResourceSystem::start(ResourceConfig {
                    root: project.root().to_owned(),
                    source_mode: source_mode.clone(),
                    worker_count: 1,
                    ..Default::default()
                })
                .unwrap();
                let handle = system.handle();
                let result = prepare_scene_with_loaders_interruptible(
                    &handle,
                    &Assets::with_resources(handle.clone()),
                    "scene.rvescene",
                    if auto { nav_world() } else { terrain_scene(2) },
                    PreparedPrefabs::default(),
                    [0; 32],
                    true,
                    &engine_project::PhysicsSettings::default(),
                    &|| false,
                    |_| unreachable!(),
                    |_| Ok(texture()),
                );
                if auto {
                    assert!(handle.is_packed());
                    let prepared = result.as_ref().unwrap();
                    let super::Ground::Streaming(initial) =
                        &prepared.render_assets.terrains[&manifest_path[1..]].terrain
                    else {
                        panic!()
                    };
                    assert!(initial.nav.is_some());
                    let snapshot = initial.snapshot_before_upload();
                    let sample = |allow| snapshot.sample([0.; 3], 25_601., 1., allow);
                    assert_eq!(sample(false), Err(engine_script::TerrainMiss::NotLoaded));
                    if mode == "v1" {
                        assert!(sample(true).unwrap().approximate);
                    } else {
                        assert_eq!(sample(true), Err(engine_script::TerrainMiss::NotLoaded));
                    }
                    assert!(!snapshot.is_loaded([0.; 3], 25_601., 1.));
                    assert!(!snapshot.sample([0.; 3], 1., 1., true).unwrap().approximate);
                    assert!(super::load_navigation(&handle, "scene.rvescene", prepared).is_some());
                }
                system.shutdown().unwrap();
                if packed && mode == "stale" {
                    assert!(error_text(result.err().unwrap()).contains("c_0_0.rvetchunk"));
                } else if packed && matches!(mode, "index" | "frame" | "missing") {
                    let msg = error_text(result.err().expect("invalid registry cache"));
                    assert!(msg.contains("r_0_0.rvetfar"), "{mode} {msg}");
                } else {
                    let prepared =
                        result.unwrap_or_else(|e| panic!("{packed} {mode}: {}", error_text(e)));
                    let super::Ground::Streaming(s) =
                        &prepared.render_assets.terrains[&manifest_path[1..]].terrain
                    else {
                        panic!()
                    };
                    if mode == "stale" {
                        assert_eq!(
                            s.far.as_ref().unwrap().chunk(c).unwrap().height_range_q(),
                            [1, 1]
                        );
                        assert_eq!(
                            fs::read(project.root().join("terrain/island.chunks/far.rvetfar"))
                                .unwrap(),
                            legacy
                        );
                    }
                    assert_eq!(s.hierarchy.is_some(), mode == "v2");
                    assert_eq!(s.far.is_some(), mode != "v2");
                    assert!(
                        !project
                            .root()
                            .join("terrain/island.chunks/far.rvetfar")
                            .exists()
                            || matches!(mode, "v1" | "both" | "stale")
                    );
                }
            }
        }
    }

    fn manifest(chunks: Vec<ChunkCoord>) -> String {
        let mut desc =
            TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/textures/albedo.png")]);
        desc.chunks = chunks;
        desc.to_toml().unwrap()
    }

    fn prepare(
        project: &TempProject,
        world: World,
        load_texture: impl FnMut(&str) -> Result<TextureData, String>,
    ) -> Result<PreparedScene, LoadError> {
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: project.root().to_owned(),
            source_mode: SourceMode::Loose,
            worker_count: 1,
            ..ResourceConfig::default()
        })
        .unwrap();
        let assets = Assets::with_resources(resources.handle());
        let prepared = prepare_scene_with_loaders_interruptible(
            &resources.handle(),
            &assets,
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            false,
            &engine_project::PhysicsSettings::default(),
            &|| false,
            |_| unreachable!("terrain-only scene does not load models"),
            load_texture,
        );
        resources.shutdown().unwrap();
        prepared
    }

    fn texture() -> TextureData {
        TextureData {
            width: 1,
            height: 1,
            rgba: vec![128, 128, 128, 255],
        }
    }

    fn error_text(error: LoadError) -> String {
        match error {
            LoadError::Interrupted => "preparation interrupted".to_owned(),
            LoadError::Failed(message) => message,
        }
    }

    #[test]
    fn headless_selects_the_streamed_file_limit_for_the_whole_scene() {
        let project = TempProject::new();
        let path = "terrain/island.chunks/c_0_0.rvetchunk";
        project.write(
            path,
            &vec![0; engine_terrain::MAX_STREAMED_CHUNK_BYTES as usize + 1],
        );
        for (chunks, instances, streamed) in [
            (1024, 4, false),
            (1025, 1, true),
            (1024, 5, true),
            (1, 4096, false),
            (1, 4097, true),
        ] {
            project.write(
                "terrain/island.rveterrain",
                manifest((0..chunks).map(|x| ChunkCoord::new(x, 0)).collect()).as_bytes(),
            );
            let error = error_text(
                prepare(&project, terrain_scene(instances), |_| Ok(texture()))
                    .err()
                    .unwrap(),
            );
            assert!(error.contains(path), "{error}");
            assert_eq!(
                error.contains("2097152"),
                streamed,
                "{chunks} x {instances}: {error}"
            );
        }
    }

    fn graphical(
        project: &TempProject,
        mode: SourceMode,
        world: World,
    ) -> Result<PreparedScene, LoadError> {
        let mut system = ResourceSystem::start(ResourceConfig {
            root: project.root().to_owned(),
            source_mode: mode,
            worker_count: 1,
            ..Default::default()
        })
        .unwrap();
        let handle = system.handle();
        let result = prepare_scene_with_loaders_interruptible(
            &handle,
            &Assets::with_resources(handle.clone()),
            "scene.rvescene",
            world,
            PreparedPrefabs::default(),
            [0; 32],
            true,
            &engine_project::PhysicsSettings::default(),
            &|| false,
            |_| unreachable!(),
            |_| Ok(texture()),
        );
        system.shutdown().unwrap();
        result
    }

    #[test]
    fn regional_large_graphical_requires_regions_even_with_a_stale_legacy_file() {
        let project = TempProject::new();
        project.write(
            "terrain/island.rveterrain",
            manifest((0..1025).map(|i| ChunkCoord::new(i % 32, i / 32)).collect()).as_bytes(),
        );
        project.write("terrain/island.chunks/far.rvetfar", b"stale");
        let error = error_text(
            graphical(&project, SourceMode::Loose, terrain_scene(1))
                .err()
                .unwrap(),
        );
        assert!(
            error.contains("RVTF v2") && error.contains("far/r_0_0.rvetfar"),
            "{error}"
        );
        let error = error_text(
            graphical(&project, SourceMode::Loose, terrain_scene(17))
                .err()
                .unwrap(),
        );
        assert!(
            error.contains("RVTF v2") && error.contains("budget"),
            "{error}"
        );
        let source = "[[assets]]\npath='/terrain/island.rveterrain'\n[[assets]]\npath='/terrain/island.chunks/far.rvetfar'\n[[objects]]\nid='camera'\n[objects.camera]\nactive=true\n[[objects]]\nid='land'\nstatic=true\n[objects.terrain]\nterrain='/terrain/island.rveterrain'\n";
        let world =
            World::from_document(&SceneDocument::parse("scene.rvescene", source).unwrap()).unwrap();
        let error = error_text(graphical(&project, SourceMode::Loose, world).err().unwrap());
        assert!(
            error.contains("RVTF v2") && error.contains("/terrain/island.chunks/far.rvetfar"),
            "{error}"
        );
    }

    #[test]
    #[ignore = "builds dense and sparse 4096-chunk loose and packed terrain fixtures"]
    fn regional_large_graphical_loads_actual_loose_and_packed_scenes() {
        use engine_files::VirtualPath;
        use engine_pak::{ArchiveSetRegistry, ArchiveWriter, WriterOptions};
        use engine_terrain::TerrainCoverage;
        use std::collections::BTreeMap;
        let path = VirtualPath::parse("terrain/island.rveterrain").unwrap();
        for stride in [1, 17] {
            let project = TempProject::new();
            let text = manifest(
                (0..4096)
                    .map(|i| ChunkCoord::new(i % 64 * stride, i / 64 * stride))
                    .collect(),
            );
            let desc = TerrainDesc::from_toml(&text).unwrap();
            let coverage = TerrainCoverage::new(&desc).unwrap();
            let mut files = BTreeMap::from([
                (path.clone(), text.into_bytes()),
                (TerrainDesc::far_path(&path).unwrap(), b"stale".to_vec()),
            ]);
            let mut flat = TerrainChunk::new(desc.chunks[0], 0)
                .unwrap()
                .encode()
                .unwrap();
            for &c in &desc.chunks {
                flat[6..10].copy_from_slice(&c.x.to_le_bytes());
                flat[10..14].copy_from_slice(&c.z.to_le_bytes());
                files.insert(TerrainDesc::chunk_path(&path, c).unwrap(), flat.clone());
            }
            for (r, _) in coverage.regions() {
                let region = coverage
                    .build_region(r, |c| Ok((TerrainChunk::new(c, 0)?, flat.len() as u64)))
                    .unwrap();
                files.insert(TerrainDesc::far_region_path(&path, r).unwrap(), region);
            }
            let registry = VirtualPath::parse("rve/assets.toml").unwrap();
            files.insert(registry.clone(), Vec::new());
            let assignments = files.keys().map(|p| (p.clone(), "base".into())).collect();
            let index = ArchiveSetRegistry::new(vec!["base".into()], assignments)
                .unwrap()
                .to_toml()
                .unwrap();
            files.insert(registry, index.into_bytes());
            let mut archive =
                ArchiveWriter::new(std::io::Cursor::new(Vec::new()), WriterOptions::default())
                    .unwrap();
            for (p, bytes) in files {
                project.write(p.as_str(), &bytes);
                archive.add_local(p, bytes.as_slice(), None).unwrap();
            }
            project.write(
                "base.rvepak",
                &archive.finish().unwrap().into_inner().into_inner(),
            );
            for mode in [SourceMode::Loose, SourceMode::Registry] {
                let start = std::time::Instant::now();
                let scene = graphical(&project, mode.clone(), terrain_scene(2)).unwrap();
                let super::Ground::Streaming(initial) =
                    &scene.render_assets.terrains[path.as_str()].terrain
                else {
                    panic!()
                };
                assert!(initial.hierarchy.is_some() && initial.far.is_none());
                let view = initial.snapshot_before_upload();
                assert!(view.is_loaded([0.; 3], 1., 1.));
                assert!(!view.is_loaded([0.; 3], f64::from(63 * stride * 256) + 1., 1.));
                eprintln!(
                    "4096 stride={stride} {mode:?} scene preparation {:?}",
                    start.elapsed()
                );
            }
        }
    }

    #[test]
    fn missing_chunk_reports_its_virtual_path() {
        let project = TempProject::new();
        project.write(
            "terrain/island.rveterrain",
            manifest(vec![ChunkCoord::new(3, -2)]).as_bytes(),
        );

        let error = error_text(
            prepare(&project, terrain_scene(1), |_| Ok(texture()))
                .err()
                .unwrap(),
        );

        assert!(error.contains("/terrain/island.chunks/c_3_-2.rvetchunk"));
    }

    #[test]
    fn an_unfinished_save_journal_blocks_runtime_loading() {
        let project = TempProject::new();
        project.write("terrain/island.rveterrain", manifest(Vec::new()).as_bytes());
        project.write("terrain/island.chunks/.save-journal", b"pending");

        let error = error_text(
            prepare(&project, terrain_scene(1), |_| Ok(texture()))
                .err()
                .unwrap(),
        );

        assert!(error.contains("незавершённое сохранение тирейна, откройте проект в редакторе"));
    }

    #[test]
    fn headless_cpu_preparation_loads_one_empty_shared_terrain_once() {
        let project = TempProject::new();
        project.write("terrain/island.rveterrain", manifest(Vec::new()).as_bytes());
        let texture_loads = Cell::new(0);

        let prepared = prepare(&project, terrain_scene(2), |_| {
            texture_loads.set(texture_loads.get() + 1);
            Ok(texture())
        })
        .unwrap();

        assert_eq!(texture_loads.get(), 1);
        assert_eq!(prepared.render_assets.terrains.len(), 1);
        let terrain = prepared
            .render_assets
            .terrains
            .get("terrain/island.rveterrain")
            .unwrap();
        assert!(terrain.terrain.desc().chunks.is_empty());
        assert_eq!(terrain.layer_maps.size, [1, 1]);
    }

    #[test]
    fn headless_validates_shared_pngs_once_without_allocating_render_arrays() {
        let project = TempProject::new();
        for (path, width, height) in [("wide.png", 4096, 1), ("tall.png", 1, 4096)] {
            let mut bytes = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut bytes, width, height);
                encoder.set_color(png::ColorType::Grayscale);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&[128; 4096])
                    .unwrap();
            }
            project.write(path, &bytes);
        }
        let desc = TerrainDesc::new(
            (0..3)
                .map(|id| {
                    let mut layer = TerrainLayer::new(id, format!("Layer {id}"), "/wide.png");
                    layer.normal = Some("/tall.png".into());
                    layer
                })
                .collect(),
        );
        let source = desc.to_toml().unwrap();
        project.write("one.rveterrain", source.as_bytes());
        project.write("two.rveterrain", source.as_bytes());
        let scene = r#"
            [[assets]]
            path = "/one.rveterrain"
            [[assets]]
            path = "/two.rveterrain"
            [[objects]]
            id = "camera"
            [objects.camera]
            active = true
            [[objects]]
            id = "one"
            static = true
            [objects.terrain]
            terrain = "/one.rveterrain"
            [[objects]]
            id = "two"
            static = true
            [objects.terrain]
            terrain = "/two.rveterrain"
        "#;
        let world =
            World::from_document(&SceneDocument::parse("scene.rvescene", scene).unwrap()).unwrap();
        let assets = Assets::new(project.root());
        let mut loads = 0;
        let prepared = prepare(&project, world, |path| {
            loads += 1;
            assets.load_texture(path).map_err(|e| e.to_string())
        })
        .unwrap();
        assert_eq!(loads, 2);
        let assets = prepared.render_assets;
        assert!(assets.textures.is_empty());
        assert_eq!(assets.full_terrains().len(), 2);
        for terrain in assets.terrains.values() {
            assert_eq!(terrain.layer_maps.size, [4096; 2]);
            assert!(terrain.layer_maps.layers.is_empty());
        }
    }

    #[test]
    fn headless_cpu_preparation_loads_a_terrain_with_uppercase_extension() {
        let project = TempProject::new();
        let coord = ChunkCoord::new(0, 0);
        project.write(
            "terrain/Upper-Island.RVETERRAIN",
            manifest(vec![coord]).as_bytes(),
        );
        project.write(
            "terrain/Upper-Island.chunks/c_0_0.rvetchunk",
            &TerrainChunk::new(coord, 0).unwrap().encode().unwrap(),
        );

        let document = terrain_scene_with_manifest_path(1, "/terrain/Upper-Island.RVETERRAIN");
        let prepared = prepare(&project, document, |_| Ok(texture())).unwrap();

        assert!(
            prepared
                .render_assets
                .terrains
                .contains_key("terrain/Upper-Island.RVETERRAIN")
        );
    }

    #[test]
    fn missing_layer_texture_reports_its_virtual_path() {
        let project = TempProject::new();
        project.write("terrain/island.rveterrain", manifest(Vec::new()).as_bytes());

        let error = error_text(
            prepare(&project, terrain_scene(1), |_| Err("not found".to_owned()))
                .err()
                .unwrap(),
        );

        assert!(error.contains("/textures/albedo.png"));
    }

    #[test]
    fn chunk_manifest_mismatch_is_reported_with_the_terrain_path() {
        let project = TempProject::new();
        let coord = ChunkCoord::new(0, 0);
        project.write(
            "terrain/island.rveterrain",
            manifest(vec![coord]).as_bytes(),
        );
        let wrong_coord = TerrainChunk::new(ChunkCoord::new(1, 0), 0)
            .unwrap()
            .encode()
            .unwrap();
        project.write("terrain/island.chunks/c_0_0.rvetchunk", &wrong_coord);

        let error = error_text(
            prepare(&project, terrain_scene(1), |_| Ok(texture()))
                .err()
                .unwrap(),
        );

        assert!(error.contains("/terrain/island.chunks/c_0_0.rvetchunk"));
    }

    #[test]
    fn large_headless_terrain_reports_missing_chunk_with_its_path() {
        let project = TempProject::new();
        let chunks = (0..=1024)
            .map(|x| ChunkCoord::new(x, 0))
            .collect::<Vec<_>>();
        project.write("terrain/island.rveterrain", manifest(chunks).as_bytes());

        let error = error_text(
            prepare(&project, terrain_scene(1), |_| Ok(texture()))
                .err()
                .unwrap(),
        );

        assert!(error.contains("/terrain/island.rveterrain"));
        assert!(
            error.contains("/terrain/island.chunks/c_0_0.rvetchunk"),
            "{error}"
        );
    }
    #[test]
    fn headless_terrain_does_not_load_foliage_assets() {
        let project = TempProject::new();
        let source = manifest(vec![ChunkCoord::new(0, 0)]).replace("foliage_types = []", "")
            + "\n[[foliage_types]]\nid=0\nname='grass'\nkind='card'\ntexture='/missing.png'\n";
        project.write("terrain/island.rveterrain", source.as_bytes());
        project.write(
            "terrain/island.chunks/c_0_0.rvetchunk",
            &TerrainChunk::new(ChunkCoord::new(0, 0), 0)
                .unwrap()
                .encode()
                .unwrap(),
        );
        let mut loads = 0;
        let prepared = prepare(&project, terrain_scene(1), |path| {
            assert_eq!(path, "/textures/albedo.png");
            loads += 1;
            Ok(texture())
        });
        let prepared = prepared.unwrap();
        assert_eq!(loads, 1);
        assert!(
            prepared.render_assets.terrains["terrain/island.rveterrain"]
                .disabled_foliage
                .is_empty()
        );
    }
}

#[test]
fn cooked_verifies_each_archive_and_role_before_sharing() {
    use engine_assets::lit::Entry;
    let mut maps = Cooked::default();
    let mut entry = Entry {
        part: 0,
        map: LitMap::Base,
        blend: false,
        hash: [3; 32],
    };
    let read = |_| LitTexture::new(LitMap::Base, 1, 1, vec![0; 16]);
    maps.verify("first", &entry, read).unwrap();
    entry.map = LitMap::Emissive;
    maps.verify("first", &entry, |_| panic!("duplicate read"))
        .unwrap();
    assert!(
        maps.verify("second", &entry, |_| Err("missing".into()))
            .is_err()
    );
    maps.verify("second", &entry, read).unwrap();
    assert_eq!(maps.bytes, 16);
    entry.map = LitMap::Normal;
    assert!(maps.verify("first", &entry, |_| unreachable!()).is_err());
}
