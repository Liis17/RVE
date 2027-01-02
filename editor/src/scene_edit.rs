//! Редактируемая сцена: команды над документом, undo/redo и сохранение.

use crate::terrain_edit::{
    EditorTerrain, EditorTerrains, StrokeCheckpoint, TerrainData, TerrainEdit, TerrainSnapshot,
    remap_terrain_desc_paths,
};
use engine_files::VirtualPath;
use engine_scene::TerrainComponent;
use engine_scene::document::MaterialOverride;
use engine_scene::{
    AcousticProbesComponent, AcousticShapeComponent, AnimatorComponent, AudioSourceComponent,
    AudioZoneComponent, CameraComponent, CameraCursor, CharacterControllerComponent,
    ColliderComponent, DirectionalLightComponent, EnvironmentComponent, Expansion, JointComponent,
    LodGroup, MeshRenderer, NetworkIdentityComponent, NetworkTransformComponent, ObjectOrigin,
    ParamValue, ParticleEmitterComponent, PointLightComponent, PrefabInstance, PrefabOverride,
    ProceduralSkyComponent, RigidBodyComponent, SceneAsset, SceneDocument, SceneError, SceneObject,
    ScenePosition, SceneTransform, SceneWarning, SpotLightComponent,
};
use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

mod characters;
pub use characters::CharacterRole;
mod prefabs;

pub use prefabs::OverrideField;

/// Загрузчик префабов проекта по virtual path; документ разобран как `.rveprefab`.
pub type PrefabLoader = Rc<dyn Fn(&VirtualPath) -> Result<SceneDocument, SceneError>>;

/// Загрузчик для сцены вне проекта: префабов нет.
pub fn no_prefabs() -> PrefabLoader {
    Rc::new(|path| {
        Err(SceneError {
            source: format!("/{}", path.as_str()),
            object_id: None,
            message: "префабы доступны только в открытом проекте".to_owned(),
        })
    })
}
use std::fs;
use std::path::Path;

/// Глубина истории; снимки документа малы, поэтому простота важнее экономии памяти.
const MAX_UNDO_DEPTH: usize = 128;
const MAX_ID_LENGTH: usize = 64;

/// Новый сплайн редактора: Catmull-Rom с двумя точками вокруг начала координат объекта.
pub fn default_spline() -> engine_scene::SplineComponent {
    engine_scene::SplineComponent {
        points: [[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]
            .map(engine_scene::SplinePoint::new)
            .to_vec(),
        ..Default::default()
    }
}

fn default_acoustic_probes() -> AcousticProbesComponent {
    AcousticProbesComponent {
        half_extents: [5.0, 3.0, 5.0],
        spacing: 1.0,
        height: 1.0,
    }
}

const NEW_SCENE: &str = r#"
[[objects]]
id = "camera"
name = "Camera"
[objects.transform]
position = [0.0, 1.0, 6.0]
[objects.camera]

[[objects]]
id = "sun"
name = "Directional Light"
[objects.transform]
rotation = [50.0, 30.0, 0.0]
[objects.directional_light]
shadows = true
shadow_distance = 20.0
shadow_cascades = 4
"#;

/// Вид объекта, создаваемого из меню или перетаскиванием ресурса.
#[derive(Clone, Debug, PartialEq)]
pub enum NewObject {
    Empty,
    Camera,
    DirectionalLight,
    Decal(VirtualPath),
    ReflectionProbe,
    PointLight,
    SpotLight,
    Projector,
    Environment,
    VolumetricFog,
    Terrain,
    Character(CharacterRole),
    Primitive(crate::primitive_assets::Primitive),
    /// Модель и локальная позиция нового объекта.
    Mesh(VirtualPath, ScenePosition),
    /// Экземпляр префаба и локальная позиция его корня.
    Prefab(VirtualPath, ScenePosition),
}

/// Вид компонента для меню Reset/Copy/Paste в Inspector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentKind {
    Transform,
    Terrain,
    Camera,
    MeshRenderer,
    LodGroup,
    DirectionalLight,
    Decal,
    ReflectionProbe,
    PointLight,
    SpotLight,
    Projector,
    Environment,
    Collider,
    RigidBody,
    CharacterController,
    PlayerController,
    NpcController,
    Vision,
    Hearing,
    Joint,
    AudioSource,
    AudioZone,
    AcousticShape,
    AcousticProbes,
    Animator,
    ParticleEmitter,
    VolumetricFog,
    NetworkIdentity,
    NetworkTransform,
    UiCanvas,
    Spline,
    SplineMesh,
    TrailRenderer,
}

/// Значение компонента объекта: копируется в буфер Inspector и вставляется в объект.
#[derive(Clone, Debug)]
pub enum Component {
    Transform(SceneTransform),
    Terrain(TerrainComponent),
    Camera(CameraComponent),
    MeshRenderer(MeshRenderer),
    LodGroup(LodGroup),
    DirectionalLight(DirectionalLightComponent),
    Decal(engine_scene::DecalComponent),
    ReflectionProbe(engine_scene::ReflectionProbeComponent),
    PointLight(PointLightComponent),
    SpotLight(SpotLightComponent),
    Projector(engine_scene::ProjectorComponent),
    Environment(EnvironmentComponent),
    Collider(ColliderComponent),
    RigidBody(RigidBodyComponent),
    CharacterController(CharacterControllerComponent),
    PlayerController(Box<engine_scene::PlayerControllerComponent>),
    NpcController(Box<engine_scene::NpcControllerComponent>),
    Vision(engine_scene::VisionComponent),
    Hearing(engine_scene::HearingComponent),
    Joint(JointComponent),
    AudioSource(AudioSourceComponent),
    AudioZone(AudioZoneComponent),
    AcousticShape(AcousticShapeComponent),
    AcousticProbes(AcousticProbesComponent),
    Animator(AnimatorComponent),
    ParticleEmitter(ParticleEmitterComponent),
    VolumetricFog(engine_scene::VolumetricFogComponent),
    NetworkIdentity(NetworkIdentityComponent),
    NetworkTransform(NetworkTransformComponent),
    UiCanvas(engine_scene::UiCanvasComponent),
    Spline(engine_scene::SplineComponent),
    SplineMesh(engine_scene::SplineMeshComponent),
    TrailRenderer(engine_scene::TrailRendererComponent),
}

impl Component {
    pub fn kind(&self) -> ComponentKind {
        match self {
            Self::Transform(_) => ComponentKind::Transform,
            Self::Terrain(_) => ComponentKind::Terrain,
            Self::Camera(_) => ComponentKind::Camera,
            Self::MeshRenderer(_) => ComponentKind::MeshRenderer,
            Self::LodGroup(_) => ComponentKind::LodGroup,
            Self::DirectionalLight(_) => ComponentKind::DirectionalLight,
            Self::Decal(_) => ComponentKind::Decal,
            Self::ReflectionProbe(_) => ComponentKind::ReflectionProbe,
            Self::PointLight(_) => ComponentKind::PointLight,
            Self::SpotLight(_) => ComponentKind::SpotLight,
            Self::Projector(_) => ComponentKind::Projector,
            Self::Environment(_) => ComponentKind::Environment,
            Self::Collider(_) => ComponentKind::Collider,
            Self::RigidBody(_) => ComponentKind::RigidBody,
            Self::CharacterController(_) => ComponentKind::CharacterController,
            Self::PlayerController(_) => ComponentKind::PlayerController,
            Self::NpcController(_) => ComponentKind::NpcController,
            Self::Vision(_) => ComponentKind::Vision,
            Self::Hearing(_) => ComponentKind::Hearing,
            Self::Joint(_) => ComponentKind::Joint,
            Self::AudioSource(_) => ComponentKind::AudioSource,
            Self::AudioZone(_) => ComponentKind::AudioZone,
            Self::AcousticShape(_) => ComponentKind::AcousticShape,
            Self::AcousticProbes(_) => ComponentKind::AcousticProbes,
            Self::Animator(_) => ComponentKind::Animator,
            Self::ParticleEmitter(_) => ComponentKind::ParticleEmitter,
            Self::VolumetricFog(_) => ComponentKind::VolumetricFog,
            Self::NetworkIdentity(_) => ComponentKind::NetworkIdentity,
            Self::NetworkTransform(_) => ComponentKind::NetworkTransform,
            Self::UiCanvas(_) => ComponentKind::UiCanvas,
            Self::Spline(_) => ComponentKind::Spline,
            Self::SplineMesh(_) => ComponentKind::SplineMesh,
            Self::TrailRenderer(_) => ComponentKind::TrailRenderer,
        }
    }

    /// Текущее значение компонента объекта; `None`, если компонента нет.
    pub fn read(object: &SceneObject, kind: ComponentKind) -> Option<Self> {
        Some(match kind {
            ComponentKind::Transform => Self::Transform(object.transform),
            ComponentKind::Terrain => Self::Terrain(object.terrain.clone()?),
            ComponentKind::Camera => Self::Camera(object.camera.clone()?),
            ComponentKind::MeshRenderer => Self::MeshRenderer(object.mesh_renderer.clone()?),
            ComponentKind::LodGroup => Self::LodGroup(object.lod_group.clone()?),
            ComponentKind::DirectionalLight => Self::DirectionalLight(object.directional_light?),
            ComponentKind::Decal => Self::Decal(object.decal.clone()?),
            ComponentKind::ReflectionProbe => Self::ReflectionProbe(object.reflection_probe?),
            ComponentKind::PointLight => Self::PointLight(object.point_light?),
            ComponentKind::SpotLight => Self::SpotLight(object.spot_light?),
            ComponentKind::Projector => Self::Projector(object.projector.clone()?),
            ComponentKind::Environment => Self::Environment(object.environment.clone()?),
            ComponentKind::Collider => Self::Collider(object.collider.clone()?),
            ComponentKind::RigidBody => Self::RigidBody(object.rigid_body?),
            ComponentKind::CharacterController => {
                Self::CharacterController(object.character_controller?)
            }
            ComponentKind::PlayerController => {
                Self::PlayerController(object.player_controller.clone()?)
            }
            ComponentKind::NpcController => Self::NpcController(object.npc_controller.clone()?),
            ComponentKind::Vision => Self::Vision(object.vision?),
            ComponentKind::Hearing => Self::Hearing(object.hearing?),
            ComponentKind::Joint => Self::Joint(object.joint.clone()?),
            ComponentKind::AudioSource => Self::AudioSource(object.audio_source.clone()?),
            ComponentKind::AudioZone => Self::AudioZone(object.audio_zone.clone()?),
            ComponentKind::AcousticShape => Self::AcousticShape(object.acoustic_shape.clone()?),
            ComponentKind::AcousticProbes => Self::AcousticProbes(object.acoustic_probes?),
            ComponentKind::Animator => Self::Animator(object.animator.clone()?),
            ComponentKind::ParticleEmitter => {
                Self::ParticleEmitter(object.particle_emitter.clone()?)
            }
            ComponentKind::VolumetricFog => Self::VolumetricFog(object.volumetric_fog?),
            ComponentKind::NetworkIdentity => Self::NetworkIdentity(object.network_identity?),
            ComponentKind::NetworkTransform => Self::NetworkTransform(object.network_transform?),
            ComponentKind::UiCanvas => Self::UiCanvas(object.ui_canvas.clone()?),
            ComponentKind::Spline => Self::Spline(object.spline.clone()?),
            ComponentKind::SplineMesh => Self::SplineMesh(object.spline_mesh.clone()?),
            ComponentKind::TrailRenderer => Self::TrailRenderer(object.trail_renderer.clone()?),
        })
    }

    /// Значение по умолчанию для Reset. Mesh Renderer сохраняет модель, а LOD Group
    /// сброса не имеет: её уровни — это выбор ресурсов, а не настройки.
    pub fn reset(object: &SceneObject, kind: ComponentKind) -> Option<Self> {
        Some(match kind {
            ComponentKind::Transform => Self::Transform(SceneTransform::default()),
            ComponentKind::Terrain => Self::Terrain(object.terrain.clone()?),
            ComponentKind::Camera => Self::Camera(default_camera()),
            ComponentKind::MeshRenderer => Self::MeshRenderer(MeshRenderer {
                model: object.mesh_renderer.as_ref()?.model.clone(),
                texture: None,
                material: None,
                materials: Vec::new(),
            }),
            ComponentKind::LodGroup => return None,
            ComponentKind::DirectionalLight => Self::DirectionalLight(default_light()),
            ComponentKind::Decal => {
                Self::Decal(default_decal(object.decal.as_ref()?.material.clone()))
            }
            ComponentKind::ReflectionProbe => Self::ReflectionProbe(default_probe()),
            ComponentKind::PointLight => Self::PointLight(PointLightComponent::default()),
            ComponentKind::SpotLight => Self::SpotLight(SpotLightComponent::default()),
            // Картинка или видео сохраняется, как текстура частиц.
            ComponentKind::Projector => {
                let projector = object.projector.as_ref()?;
                Self::Projector(engine_scene::ProjectorComponent {
                    image: projector.image.clone(),
                    video: projector.video.clone(),
                    ..Default::default()
                })
            }
            ComponentKind::Environment => Self::Environment(default_environment()),
            ComponentKind::Collider => Self::Collider(ColliderComponent::default()),
            ComponentKind::RigidBody => Self::RigidBody(RigidBodyComponent::default()),
            ComponentKind::CharacterController => {
                Self::CharacterController(CharacterControllerComponent::default())
            }
            ComponentKind::PlayerController => {
                let player = object.player_controller.as_ref()?;
                Self::PlayerController(Box::new(engine_scene::PlayerControllerComponent {
                    camera: player.camera.clone(),
                    profile: player.profile.clone(),
                    ..Default::default()
                }))
            }
            ComponentKind::NpcController => {
                Self::NpcController(Box::new(engine_scene::NpcControllerComponent {
                    profile: object.npc_controller.as_ref()?.profile.clone(),
                    ..Default::default()
                }))
            }
            ComponentKind::Vision => Self::Vision(Default::default()),
            ComponentKind::Hearing => Self::Hearing(Default::default()),
            // Второй объект сохраняется: соединение с миром может оказаться недопустимым.
            ComponentKind::Joint => Self::Joint(JointComponent {
                connected: object.joint.as_ref()?.connected.clone(),
                ..JointComponent::default()
            }),
            // Как и модель Mesh Renderer, клип сохраняется: без него источник не задан.
            ComponentKind::AudioSource => Self::AudioSource(AudioSourceComponent::with_clip(
                object.audio_source.as_ref()?.clip.clone(),
            )),
            ComponentKind::AudioZone => Self::AudioZone(AudioZoneComponent::default()),
            ComponentKind::AcousticShape => Self::AcousticShape(AcousticShapeComponent::default()),
            ComponentKind::AcousticProbes => Self::AcousticProbes(default_acoustic_probes()),
            ComponentKind::VolumetricFog => {
                Self::VolumetricFog(engine_scene::VolumetricFogComponent::default())
            }
            // Клипы сохраняются, как у источника звука: без них аниматор пустой.
            ComponentKind::Animator => {
                let clips = object.animator.as_ref()?.clips.clone();
                Self::Animator(AnimatorComponent {
                    clips,
                    ..AnimatorComponent::new()
                })
            }
            // Текстура сохраняется по той же причине, что и клип звука.
            ComponentKind::ParticleEmitter => Self::ParticleEmitter(ParticleEmitterComponent {
                texture: object.particle_emitter.as_ref()?.texture.clone(),
                ..ParticleEmitterComponent::default()
            }),
            ComponentKind::NetworkIdentity => {
                Self::NetworkIdentity(NetworkIdentityComponent::default())
            }
            ComponentKind::NetworkTransform => {
                Self::NetworkTransform(NetworkTransformComponent::default())
            }
            ComponentKind::UiCanvas => Self::UiCanvas(object.ui_canvas.clone()?),
            ComponentKind::Spline => Self::Spline(default_spline()),
            // Материалы лент сохраняются, как текстура частиц.
            ComponentKind::SplineMesh => Self::SplineMesh(engine_scene::SplineMeshComponent {
                material: object.spline_mesh.as_ref()?.material.clone(),
                ..Default::default()
            }),
            ComponentKind::TrailRenderer => {
                Self::TrailRenderer(engine_scene::TrailRendererComponent {
                    material: object.trail_renderer.as_ref()?.material.clone(),
                    ..Default::default()
                })
            }
        })
    }

    pub(crate) fn apply(self, object: &mut SceneObject) {
        match self {
            Self::Transform(value) => object.transform = value,
            Self::Terrain(value) => object.terrain = Some(value),
            Self::Camera(value) => {
                // Активность — состояние сцены, а не свойство компонента: вставка её не меняет.
                let active = object.camera.as_ref().is_some_and(|camera| camera.active);
                object.camera = Some(CameraComponent { active, ..value });
            }
            Self::MeshRenderer(value) => object.mesh_renderer = Some(value),
            Self::LodGroup(value) => object.lod_group = Some(value),
            Self::DirectionalLight(value) => object.directional_light = Some(value),
            Self::Decal(value) => object.decal = Some(value),
            Self::ReflectionProbe(value) => object.reflection_probe = Some(value),
            Self::PointLight(value) => object.point_light = Some(value),
            Self::SpotLight(value) => object.spot_light = Some(value),
            Self::Projector(value) => {
                // Проектор без spot-света невалиден, поэтому недостающий свет входит в ту же правку.
                object.spot_light.get_or_insert_with(projector_light);
                object.projector = Some(value);
            }
            Self::Environment(value) => object.environment = Some(value),
            Self::Collider(value) => object.collider = Some(value),
            Self::RigidBody(value) => object.rigid_body = Some(value),
            Self::CharacterController(value) => object.character_controller = Some(value),
            Self::PlayerController(value) => object.player_controller = Some(value),
            Self::NpcController(value) => object.npc_controller = Some(value),
            Self::Vision(value) => object.vision = Some(value),
            Self::Hearing(value) => object.hearing = Some(value),
            Self::Joint(value) => object.joint = Some(value),
            Self::AudioSource(value) => object.audio_source = Some(value),
            Self::AudioZone(value) => object.audio_zone = Some(value),
            Self::AcousticShape(value) => object.acoustic_shape = Some(value),
            Self::AcousticProbes(value) => object.acoustic_probes = Some(value),
            Self::Animator(value) => object.animator = Some(value),
            Self::ParticleEmitter(value) => object.particle_emitter = Some(value),
            Self::VolumetricFog(value) => object.volumetric_fog = Some(value),
            Self::NetworkIdentity(value) => object.network_identity = Some(value),
            Self::NetworkTransform(value) => object.network_transform = Some(value),
            Self::UiCanvas(value) => object.ui_canvas = Some(value),
            Self::Spline(value) => object.spline = Some(value),
            Self::SplineMesh(value) => {
                // Лента без сплайна невалидна, поэтому недостающий сплайн входит в ту же правку.
                object.spline.get_or_insert_with(default_spline);
                object.spline_mesh = Some(value);
            }
            Self::TrailRenderer(value) => object.trail_renderer = Some(value),
        }
    }
}

/// Открытая сцена с выделением и историей правок.
pub struct EditorScene {
    /// Авторский документ: его правят команды и он сохраняется в файл.
    document: SceneDocument,
    /// Раскрытый документ для показа, мира и Play; пересчитывается после каждой правки.
    expansion: Expansion,
    loader: PrefabLoader,
    /// Virtual path файла сцены; `None` — сцена ещё не сохранялась.
    path: Option<VirtualPath>,
    dirty: bool,
    /// Выделенные объекты в порядке выбора; последний — активный, его показывает Inspector.
    selection: Vec<String>,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    /// Ключ незавершённой непрерывной правки, например перетаскивания значения.
    coalesce: Option<String>,
    /// Растёт при каждом изменении документа; потребители по нему обновляют производные данные.
    revision: u64,
    /// Ревизия последней проверки точности позиций; `None` — ещё не проверялась.
    precision_checked: Option<u64>,
    /// Предупреждение о точности уже показано: оно выводится один раз на открытую сцену.
    precision_warned: bool,
    /// Текст файла на диске на момент открытия, сохранения или последнего перечитывания;
    /// `None` — неизвестен (новая сцена или восстановление из автосохранения).
    disk_text: Option<String>,
    /// CPU-модели тирейнов сцены; история обращается к ним по стабильному id слота.
    terrains: EditorTerrains,
    stroke: Option<(u64, crate::terrain_brush::Stroke, Box<StrokeCheckpoint>)>,
}

#[derive(Clone)]
struct HistoryEntry {
    document: SceneDocument,
    terrain_edit: Option<TerrainEdit>,
}

impl EditorScene {
    pub fn new_untitled() -> Result<Self, String> {
        let document =
            SceneDocument::parse("untitled.rvescene", NEW_SCENE).map_err(|e| e.to_string())?;
        Self::from_document(document, None, no_prefabs())
    }

    /// Служебный документ для существующего рендера. Камера нужна World, но не входит
    /// в иерархию ресурса. У документа нет пути, истории создания или файла сцены.
    pub fn asset_preview(path: VirtualPath, assets: &Path) -> Result<Self, String> {
        let mut document = SceneDocument::parse(
            "preview",
            "[[objects]]\nid='__editor_camera'\n[objects.camera]",
        )
        .map_err(|e| e.to_string())?;
        let mut object = SceneObject {
            id: "asset".into(),
            ..Default::default()
        };
        let mut terrains = EditorTerrains::default();
        match engine_scene::AssetKind::of(path.as_str()) {
            engine_scene::AssetKind::Terrain => {
                terrains.load_path(assets, path.as_str())?;
                ensure_asset(&mut document, &path);
                object.is_static = true;
                object.terrain = Some(TerrainComponent {
                    terrain: path,
                    casts_shadow: true,
                    collides: true,
                    physics_material: None,
                    stream_distance: None,
                    resolved_material: None,
                });
            }
            engine_scene::AssetKind::Model if !crate::assets_fs::is_tree(path.as_str()) => {
                ensure_asset(&mut document, &path);
                object.mesh_renderer = Some(MeshRenderer {
                    model: path,
                    texture: None,
                    material: None,
                    materials: Vec::new(),
                });
            }
            _ => {}
        }
        document.objects.push(object);
        let mut scene = Self::from_document(document, None, no_prefabs())?;
        scene.terrains = terrains;
        scene.select(Some("asset"));
        Ok(scene)
    }

    /// Разбирает сцену или, для пути `.rveprefab`, префаб.
    pub fn parse(path: VirtualPath, contents: &str, loader: PrefabLoader) -> Result<Self, String> {
        let document = parse_document(&path, contents).map_err(|error| error.to_string())?;
        let mut scene = Self::from_document(document, Some(path), loader)?;
        scene.disk_text = Some(contents.to_owned());
        Ok(scene)
    }

    /// Сцена из автосохранения: путь прежний, а изменения считаются несохранёнными.
    pub fn recover(path: Option<VirtualPath>, contents: &str) -> Result<Self, String> {
        Self::recover_with_loader(path, contents, no_prefabs())
    }

    /// Восстанавливает автосохранение проекта с тем же загрузчиком префабов.
    pub fn recover_with_loader(
        path: Option<VirtualPath>,
        contents: &str,
        loader: PrefabLoader,
    ) -> Result<Self, String> {
        let label = path
            .as_ref()
            .map_or("untitled.rvescene", |path| path.as_str());
        let document = match path.as_ref() {
            Some(path) => parse_document(path, contents),
            None => SceneDocument::parse(label, contents),
        }
        .map_err(|error| error.to_string())?;
        let mut scene = Self::from_document(document, path, loader)?;
        scene.dirty = true;
        Ok(scene)
    }

    fn from_document(
        document: SceneDocument,
        path: Option<VirtualPath>,
        loader: PrefabLoader,
    ) -> Result<Self, String> {
        let expansion = expand_document(&document, path.as_ref(), &loader)?;
        Ok(Self {
            document,
            expansion,
            loader,
            path,
            dirty: false,
            selection: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            coalesce: None,
            revision: 0,
            precision_checked: None,
            precision_warned: false,
            disk_text: None,
            terrains: EditorTerrains::default(),
            stroke: None,
        })
    }

    pub fn document(&self) -> &SceneDocument {
        &self.document
    }

    /// Раскрытый документ: объекты экземпляров с id через точку. Его показывают панели.
    pub fn view(&self) -> &SceneDocument {
        &self.expansion.document
    }

    /// Ids объектов, действующая активность которых выключена: сам объект или один из предков
    /// неактивен. Считается за один проход по раскрытому документу.
    pub fn inactive_in_hierarchy(&self) -> std::collections::HashSet<String> {
        let objects = &self.view().objects;
        let index: std::collections::HashMap<&str, &SceneObject> = objects
            .iter()
            .map(|object| (object.id.as_str(), object))
            .collect();
        let mut inactive = std::collections::HashSet::new();
        for object in objects {
            let mut current = Some(object);
            let mut hidden = false;
            // Документ проверен на отсутствие циклов; ограничение по числу шагов страхует от зацикливания.
            for _ in 0..=objects.len() {
                let Some(item) = current else { break };
                if !item.active {
                    hidden = true;
                    break;
                }
                current = item
                    .parent
                    .as_deref()
                    .and_then(|parent| index.get(parent).copied());
            }
            if hidden {
                inactive.insert(object.id.clone());
            }
        }
        inactive
    }

    /// Происхождение объекта экземпляра; `None` — собственный объект документа.
    pub fn origin(&self, id: &str) -> Option<&ObjectOrigin> {
        self.expansion.origins.get(id)
    }

    /// Файлы префабов, раскрытые экземплярами этого документа, включая вложенные.
    pub fn instanced_prefabs(&self) -> &[VirtualPath] {
        &self.expansion.prefabs
    }

    /// Авторский экземпляр префаба по id.
    pub fn instance(&self, id: &str) -> Option<&PrefabInstance> {
        self.document
            .instances
            .iter()
            .find(|instance| instance.id == id)
    }

    /// Объект, входящий в экземпляр, но не его корень: его нельзя удалить или перенести.
    pub fn is_prefab_part(&self, id: &str) -> bool {
        self.origin(id).is_some() && self.instance(id).is_none()
    }

    /// Подменяет загрузчик префабов и раскрывает документ заново.
    pub fn set_prefab_loader(&mut self, loader: PrefabLoader) -> Result<(), String> {
        self.loader = loader;
        self.reload_prefabs()
    }

    /// Раскрывает документ заново, например после изменения файлов префабов.
    pub fn reload_prefabs(&mut self) -> Result<(), String> {
        self.expansion = expand_document(&self.document, self.path.as_ref(), &self.loader)?;
        self.revision += 1;
        let visible = self
            .expansion
            .document
            .objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        self.selection.retain(|id| visible.contains(id.as_str()));
        Ok(())
    }

    pub fn path(&self) -> Option<&VirtualPath> {
        self.path.as_ref()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty || self.terrains.is_dirty()
    }

    pub fn document_is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn terrains(&self) -> &EditorTerrains {
        &self.terrains
    }

    pub fn terrains_mut(&mut self) -> &mut EditorTerrains {
        &mut self.terrains
    }

    /// Загружает тирейны, указанные объектами сцены, включая восстановление незавершённого Save.
    pub fn load_terrains(&mut self, assets_root: &Path) -> Result<Vec<String>, String> {
        self.commit_terrain_stroke();
        let (terrains, warnings) = EditorTerrains::load_for_document(&self.document, assets_root)?;
        self.terrains = terrains;
        Ok(warnings)
    }

    pub fn load_terrain_path(&mut self, assets_root: &Path, path: &str) -> Result<u64, String> {
        self.terrains.load_path(assets_root, path)
    }

    /// Внешнее изменение тирейна очищает историю, чтобы старые diff не применялись к новым данным.
    pub fn reload_terrain_from_disk(
        &mut self,
        slot: u64,
        assets_root: &Path,
    ) -> Result<(), String> {
        self.commit_terrain_stroke();
        self.terrains.reload(slot, assets_root)?;
        self.undo.clear();
        self.redo.clear();
        self.coalesce = None;
        self.revision += 1;
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    pub fn prepare_terrain_generation(
        &mut self,
        slot: u64,
    ) -> Result<
        (
            u64,
            TerrainData,
            Option<std::sync::Arc<crate::terrain_edit::TerrainSnapshot>>,
        ),
        String,
    > {
        self.commit_terrain_stroke();
        let entry = self
            .terrains
            .by_slot(slot)
            .ok_or("terrain slot is not loaded")?;
        Ok((
            entry.revision(),
            entry.data().clone(),
            entry.generation_snapshot(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_generated_terrain(
        &mut self,
        slot: u64,
        path: &str,
        expected_revision: u64,
        before_manifest: TerrainDesc,
        terrain: TerrainData,
        before: std::sync::Arc<crate::terrain_edit::TerrainSnapshot>,
        after: std::sync::Arc<crate::terrain_edit::TerrainSnapshot>,
    ) -> Result<Option<String>, String> {
        self.apply_generated_terrain_with_limit(
            slot,
            path,
            expected_revision,
            before_manifest,
            terrain,
            before,
            after,
            1024 * 1024 * 1024,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_generated_terrain_with_limit(
        &mut self,
        slot: u64,
        path: &str,
        expected_revision: u64,
        before_manifest: TerrainDesc,
        terrain: TerrainData,
        before: std::sync::Arc<crate::terrain_edit::TerrainSnapshot>,
        after: std::sync::Arc<crate::terrain_edit::TerrainSnapshot>,
        limit: usize,
    ) -> Result<Option<String>, String> {
        let entry = self
            .terrains
            .by_slot(slot)
            .ok_or("terrain generation is stale: slot was removed")?;
        if self.stroke.is_some()
            || entry.path() != path
            || entry.revision() != expected_revision
            || entry.desc() != &before_manifest
        {
            return Err("terrain generation is stale: terrain changed during generation".into());
        }
        let edit = TerrainEdit::Generate {
            slot,
            before_manifest,
            after_manifest: terrain.desc().clone(),
            before,
            after: after.clone(),
        };
        self.terrains.replace_generated(slot, terrain, after)?;
        let mut retired = std::mem::take(&mut self.redo);
        self.undo.push(HistoryEntry {
            document: self.document.clone(),
            terrain_edit: Some(edit),
        });
        let mut removed = 0;
        while self.undo.len() > 1
            && (self.undo.len() > MAX_UNDO_DEPTH || self.generation_history_bytes() > limit)
        {
            retired.push(self.undo.remove(0));
            removed += 1;
        }
        self.coalesce = None;
        self.revision += 1;
        crate::terrain_edit::release_generated_data(retired);
        Ok((removed > 0).then(|| {
            format!(
                "Terrain generation removed {removed} oldest Undo entries to fit history limits"
            )
        }))
    }

    fn generation_history_bytes(&self) -> usize {
        let mut seen = HashSet::new();
        self.undo
            .iter()
            .chain(&self.redo)
            .filter_map(|entry| entry.terrain_edit.as_ref())
            .filter_map(|edit| {
                if let TerrainEdit::Generate { before, after, .. } = edit {
                    Some([before, after])
                } else {
                    None
                }
            })
            .flatten()
            .filter(|snapshot| seen.insert(std::sync::Arc::as_ptr(snapshot)))
            .map(|snapshot| snapshot.byte_len())
            .fold(0, usize::saturating_add)
    }

    pub fn apply_terrain_edit(&mut self, edit: TerrainEdit) -> Result<(), String> {
        self.apply_terrain_edit_with_coalesce(edit, None)
    }

    fn apply_terrain_edit_with_coalesce(
        &mut self,
        edit: TerrainEdit,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        self.commit_terrain_stroke();
        self.terrains.apply_edit(&edit, true)?;
        let continues = coalesce.is_some() && coalesce == self.coalesce.as_deref();
        let merged = if continues {
            if let Some(entry) = self.undo.last_mut() {
                match (entry.terrain_edit.as_mut(), &edit) {
                    (
                        Some(TerrainEdit::SetManifest {
                            slot: previous_slot,
                            after: previous_after,
                            ..
                        }),
                        TerrainEdit::SetManifest { slot, after, .. },
                    ) if previous_slot == slot => {
                        *previous_after = after.clone();
                        true
                    }
                    (
                        Some(TerrainEdit::SetGenerator {
                            slot: previous_slot,
                            after: previous_after,
                            ..
                        }),
                        TerrainEdit::SetGenerator { slot, after, .. },
                    ) if previous_slot == slot => {
                        *previous_after = after.clone();
                        true
                    }
                    _ => false,
                }
            } else {
                false
            }
        } else {
            false
        };
        if !merged {
            self.undo.push(HistoryEntry {
                document: self.document.clone(),
                terrain_edit: Some(edit),
            });
            if self.undo.len() > MAX_UNDO_DEPTH {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.coalesce = coalesce.map(str::to_owned);
        self.revision += 1;
        Ok(())
    }

    pub fn begin_terrain_stroke(&mut self, slot: u64) -> Result<(), String> {
        self.commit_terrain_stroke();
        let checkpoint = self
            .terrains
            .by_slot(slot)
            .ok_or("terrain slot is not loaded")?
            .stroke_checkpoint();
        self.coalesce = None;
        self.stroke = Some((
            slot,
            crate::terrain_brush::Stroke::default(),
            Box::new(checkpoint),
        ));
        Ok(())
    }

    pub fn update_terrain_stroke(
        &mut self,
        brush: crate::terrain_brush::Brush,
        point: [f64; 2],
    ) -> Result<crate::terrain_brush::Changes, String> {
        let (slot, stroke, _) = self.stroke.as_mut().ok_or("no terrain stroke is active")?;
        let result = self.terrains.update_stroke(*slot, stroke, brush, point);
        if result.is_ok() {
            self.revision += 1;
        }
        if let Err(error) = &result {
            self.cancel_terrain_stroke().map_err(|rollback| {
                format!("{error}. Terrain stroke rollback failed: {rollback}")
            })?;
        }
        result
    }

    pub fn cancel_terrain_stroke(&mut self) -> Result<(), String> {
        if let Some((slot, stroke, checkpoint)) = &self.stroke {
            self.terrains.rollback_stroke(*slot, stroke, checkpoint)?;
            self.stroke = None;
            self.revision += 1;
        }
        Ok(())
    }

    pub fn apply_terrain_brush_path(
        &mut self,
        slot: u64,
        brush: crate::terrain_brush::Brush,
        points: impl IntoIterator<Item = [f64; 2]>,
    ) -> Result<crate::terrain_brush::Changes, String> {
        self.begin_terrain_stroke(slot)?;
        for point in points {
            self.update_terrain_stroke(brush, point)?;
        }
        let changes = self.stroke.as_ref().unwrap().1.changes.clone();
        self.commit_terrain_stroke();
        Ok(changes)
    }

    pub fn terrain_stroke_active(&self) -> bool {
        self.stroke.is_some()
    }

    pub(crate) fn terrain_stroke_slot(&self) -> Option<u64> {
        self.stroke.as_ref().map(|(slot, _, _)| *slot)
    }

    pub fn commit_terrain_stroke(&mut self) {
        let Some((slot, stroke, checkpoint)) = self.stroke.take() else {
            return;
        };
        if stroke.changes.coords().is_empty() {
            return;
        }
        let terrain = self
            .terrains
            .by_slot(slot)
            .expect("live stroke owns a loaded slot");
        let edit = if let (Some(old), Some(new)) = (checkpoint.pages.as_ref(), terrain.pages()) {
            let coords = stroke.changes.coords();
            TerrainEdit::PagedStroke {
                slot,
                before: old.delta(&coords),
                after: new.delta(&coords),
                changes: stroke.changes,
            }
        } else {
            let (before, after) = stroke
                .snapshots(terrain.small().expect("eager stroke"))
                .expect("valid terrain chunks encode");
            TerrainEdit::Stroke {
                slot,
                before,
                after,
                changes: stroke.changes,
            }
        };
        self.undo.push(HistoryEntry {
            document: self.document.clone(),
            terrain_edit: Some(edit),
        });
        if self.undo.len() > MAX_UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.coalesce = None;
    }

    fn rewrite_pages(
        &mut self,
        slot: u64,
        change: impl Fn(&mut Terrain) -> Result<(), engine_terrain::TerrainError>,
    ) -> Result<(), String> {
        let (revision, old, cached) = self.prepare_terrain_generation(slot)?;
        let path = self.terrains.by_slot(slot).unwrap().path().to_owned();
        let before = match cached {
            Some(s) => s,
            None => TerrainSnapshot::capture_data(&old, &|| false)?,
        };
        let result = TerrainData::Paged(std::sync::Arc::new(
            old.pages().unwrap().rewrite(&path, change)?,
        ));
        let after = TerrainSnapshot::capture_data(&result, &|| false)?;
        self.apply_generated_terrain(
            slot,
            &path,
            revision,
            old.desc().clone(),
            result,
            before,
            after,
        )?;
        Ok(())
    }

    pub fn remove_terrain_foliage_type_by_path(
        &mut self,
        path: &str,
        type_id: u8,
    ) -> Result<(), String> {
        self.commit_terrain_stroke();
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or("terrain asset is not loaded")?;
        if terrain.pages().is_some() {
            return self.rewrite_pages(terrain.slot(), |t| t.remove_foliage_type(type_id));
        }
        let edit = TerrainEdit::RemoveFoliageType {
            slot: terrain.slot(),
            before: terrain.desc().clone(),
            chunks: terrain
                .small()
                .unwrap()
                .chunks()
                .map(|(_, c)| c.clone())
                .collect(),
            type_id,
        };
        self.apply_terrain_edit(edit)
    }

    pub fn terrain_for_object(&self, id: &str) -> Option<&EditorTerrain> {
        let path = self.object(id)?.terrain.as_ref()?.terrain.as_str();
        self.terrains.by_path(path)
    }

    pub fn set_terrain_generator_by_path(
        &mut self,
        path: &str,
        after: crate::terrain_edit::GeneratorState,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        after.settings()?.validate()?;
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or_else(|| format!("terrain asset {path:?} is not loaded"))?;
        terrain.generator().settings()?;
        let before = terrain.generator().clone();
        if before == after {
            return Ok(());
        }
        self.apply_terrain_edit_with_coalesce(
            TerrainEdit::SetGenerator {
                slot: terrain.slot(),
                before,
                after,
            },
            coalesce,
        )
    }

    pub fn reload_terrain_generators(
        &mut self,
        changes: &crate::asset_watch::AssetChanges,
        root: &Path,
    ) -> Vec<String> {
        let (reloaded, warnings) = self.terrains.reload_generators(changes, root);
        if reloaded {
            self.commit_terrain_stroke();
            self.undo.clear();
            self.redo.clear();
            self.coalesce = None;
            self.revision += 1;
        }
        warnings
    }

    pub fn set_terrain_manifest_by_path(
        &mut self,
        path: &str,
        after: TerrainDesc,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or_else(|| format!("terrain asset {path:?} is not loaded"))?;
        if after.chunks != terrain.desc().chunks {
            return Err("terrain topology must be edited through Add or Remove Chunk".into());
        }
        self.set_terrain_settings_by_path(
            path,
            crate::terrain_edit::pages::header(&after),
            coalesce,
        )
    }

    pub(crate) fn set_terrain_settings_by_path(
        &mut self,
        path: &str,
        after: TerrainDesc,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or("terrain asset is not loaded")?;
        let before = crate::terrain_edit::pages::header(terrain.desc());
        if before == after {
            return Ok(());
        }
        self.apply_terrain_edit_with_coalesce(
            TerrainEdit::SetManifest {
                slot: terrain.slot(),
                before,
                after,
            },
            coalesce,
        )
    }

    pub fn add_terrain_layer_by_path(
        &mut self,
        path: &str,
        layer: TerrainLayer,
    ) -> Result<(), String> {
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or_else(|| format!("terrain asset {path:?} is not loaded"))?;
        if terrain.desc().layers.len() >= engine_terrain::MAX_TERRAIN_LAYERS {
            return Err(format!(
                "terrain already has {} layers",
                engine_terrain::MAX_TERRAIN_LAYERS
            ));
        }
        let mut after = terrain.desc().clone();
        after.layers.push(layer);
        self.set_terrain_manifest_by_path(path, after, None)
    }

    pub fn remove_terrain_layer_by_path(&mut self, path: &str, layer_id: u8) -> Result<(), String> {
        let terrain = self
            .terrains
            .by_path(path)
            .ok_or_else(|| format!("terrain asset {path:?} is not loaded"))?;
        let before = terrain.desc().clone();
        if before.layers.len() == 1 {
            return Err("a terrain must keep at least one layer".to_owned());
        }
        let slot = terrain.slot();
        if terrain.pages().is_some() {
            return self.rewrite_pages(slot, |t| t.remove_layer(layer_id));
        }
        let chunks = terrain
            .small()
            .unwrap()
            .chunks()
            .map(|(_, chunk)| chunk.clone())
            .collect();
        self.apply_terrain_edit(TerrainEdit::RemoveLayer {
            slot,
            before,
            chunks,
            layer_id,
        })
    }

    pub fn add_terrain_chunk(&mut self, id: &str, coord: ChunkCoord) -> Result<(), String> {
        self.require_own(id)?;
        let slot = self
            .terrain_for_object(id)
            .map(EditorTerrain::slot)
            .ok_or_else(|| format!("object {id:?} has no loaded terrain"))?;
        self.apply_terrain_edit(TerrainEdit::AddChunk { slot, coord })
    }

    pub fn remove_terrain_chunk(&mut self, id: &str, coord: ChunkCoord) -> Result<(), String> {
        self.require_own(id)?;
        let terrain = self
            .terrain_for_object(id)
            .ok_or_else(|| format!("object {id:?} has no loaded terrain"))?;
        let slot = terrain.slot();
        let chunk = (*terrain.data().read(coord)?).clone();
        self.apply_terrain_edit(TerrainEdit::RemoveChunk { slot, chunk })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Предупреждение о точности позиций, одно на открытую сцену: при открытии или после правки,
    /// в которой впервые появились точные позиции. Вызывается каждый кадр, поэтому работает
    /// только для новой ревизии, а после правок не пересчитывает мировые матрицы.
    pub fn take_precision_warning(&mut self) -> Option<SceneWarning> {
        if self.precision_warned || self.precision_checked == Some(self.revision) {
            return None;
        }
        let opened = self.precision_checked.is_none();
        self.precision_checked = Some(self.revision);
        let mut objects = self.view().objects.iter();
        if !opened && !objects.any(|object| object.transform.position.needs_parts()) {
            return None;
        }
        let warning = self.view().precision_warning();
        self.precision_warned = warning.is_some();
        warning
    }

    /// Активный объект выделения.
    pub fn selection(&self) -> Option<&str> {
        self.selection.last().map(String::as_str)
    }

    /// Все выделенные объекты, активный — последним.
    pub fn selected_ids(&self) -> &[String] {
        &self.selection
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.iter().any(|selected| selected == id)
    }

    pub fn selected_object(&self) -> Option<&SceneObject> {
        self.object(self.selection()?)
    }

    /// Объект раскрытого документа, в том числе объект экземпляра.
    pub fn object(&self, id: &str) -> Option<&SceneObject> {
        self.view().objects.iter().find(|object| object.id == id)
    }

    /// Заменяет выделение одним объектом или очищает его.
    pub fn select(&mut self, id: Option<&str>) {
        self.commit_terrain_stroke();
        self.selection = id
            .filter(|id| self.object(id).is_some())
            .map(str::to_owned)
            .into_iter()
            .collect();
    }

    /// Массовая замена за один проход; активный объект остаётся последним.
    pub fn select_many(&mut self, ids: Vec<String>) {
        self.commit_terrain_stroke();
        let mut selectable: HashSet<&str> =
            self.view().objects.iter().map(|o| o.id.as_str()).collect();
        self.selection = ids
            .into_iter()
            .filter(|id| selectable.remove(id.as_str()))
            .collect();
    }

    /// Добавляет объект к выделению и делает его активным.
    pub fn add_to_selection(&mut self, id: &str) {
        self.commit_terrain_stroke();
        if self.object(id).is_some() {
            self.selection.retain(|selected| selected != id);
            self.selection.push(id.to_owned());
        }
    }

    /// Снимает выделение с объекта или добавляет его, если он не выделен.
    pub fn toggle_selection(&mut self, id: &str) {
        self.commit_terrain_stroke();
        if self.is_selected(id) {
            self.selection.retain(|selected| selected != id);
        } else {
            self.add_to_selection(id);
        }
    }

    /// Выделенные объекты без тех, чей предок тоже выделен, в порядке документа:
    /// групповые команды применяются к поддеревьям один раз.
    pub fn selection_roots(&self) -> Vec<String> {
        let parents = self
            .document
            .objects
            .iter()
            .map(|object| (object.id.as_str(), object.parent.as_deref()))
            .collect::<HashMap<_, _>>();
        let has_selected_ancestor = |id: &str| {
            let mut current = parents.get(id).copied().flatten();
            while let Some(parent) = current {
                if self.is_selected(parent) {
                    return true;
                }
                current = parents.get(parent).copied().flatten();
            }
            false
        };
        self.document
            .objects
            .iter()
            .filter(|object| self.is_selected(&object.id) && !has_selected_ancestor(&object.id))
            .map(|object| object.id.clone())
            .collect()
    }

    pub fn can_undo(&self) -> bool {
        self.stroke
            .as_ref()
            .is_some_and(|(_, s, _)| !s.changes.coords().is_empty())
            || !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        self.commit_terrain_stroke();
        let Some(mut entry) = self.undo.pop() else {
            return false;
        };
        if let Some(edit) = &mut entry.terrain_edit
            && let Err(error) = self.terrains.undo_edit(edit)
        {
            eprintln!("terrain undo failed: {error}");
            self.undo.push(entry);
            return false;
        }
        self.redo.push(HistoryEntry {
            document: std::mem::replace(&mut self.document, entry.document),
            terrain_edit: entry.terrain_edit,
        });
        self.after_history_change();
        true
    }

    pub fn redo(&mut self) -> bool {
        self.commit_terrain_stroke();
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        if let Some(edit) = &entry.terrain_edit
            && let Err(error) = self.terrains.apply_edit(edit, true)
        {
            eprintln!("terrain redo failed: {error}");
            self.redo.push(entry);
            return false;
        }
        self.undo.push(HistoryEntry {
            document: std::mem::replace(&mut self.document, entry.document),
            terrain_edit: entry.terrain_edit,
        });
        self.after_history_change();
        true
    }

    fn after_history_change(&mut self) {
        self.coalesce = None;
        self.dirty = true;
        self.revision += 1;
        // Документ из истории уже раскрывался; ошибка возможна, только если файлы префабов
        // изменились, и тогда остаётся прежнее раскрытие.
        if let Ok(expansion) = expand_document(&self.document, self.path.as_ref(), &self.loader) {
            self.expansion = expansion;
        }
        let visible = self
            .expansion
            .document
            .objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        self.selection.retain(|id| visible.contains(id.as_str()));
    }

    /// Завершает непрерывную правку: следующее изменение создаст новую запись истории.
    pub fn end_continuous_edit(&mut self) {
        self.commit_terrain_stroke();
        self.coalesce = None;
    }

    /// Завершает непрерывную правку только с ключом `key`. Нужна виджетам вроде палитры цвета,
    /// которые не сообщают об окончании перетаскивания.
    pub fn end_continuous_edit_for(&mut self, key: &str) {
        if self.coalesce.as_deref() == Some(key) {
            self.coalesce = None;
        }
    }

    /// Применяет правку к копии и принимает её только после проверки всего документа.
    ///
    /// Правки с одинаковым `coalesce` подряд занимают одну запись истории.
    fn edit(
        &mut self,
        coalesce: Option<&str>,
        change: impl FnOnce(&mut SceneDocument) -> Result<(), String>,
    ) -> Result<(), String> {
        self.commit_terrain_stroke();
        let mut next = self.document.clone();
        change(&mut next)?;
        next.validate().map_err(|error| error.to_string())?;
        let expansion = expand_document(&next, self.path.as_ref(), &self.loader)?;
        self.accept_edit(next, expansion, coalesce);
        Ok(())
    }

    fn accept_edit(&mut self, next: SceneDocument, expansion: Expansion, coalesce: Option<&str>) {
        self.expansion = expansion;
        let continues = coalesce.is_some() && coalesce == self.coalesce.as_deref();
        if !continues {
            self.undo.push(HistoryEntry {
                document: std::mem::replace(&mut self.document, next),
                terrain_edit: None,
            });
            if self.undo.len() > MAX_UNDO_DEPTH {
                self.undo.remove(0);
            }
            self.redo.clear();
        } else {
            self.document = next;
        }
        self.coalesce = coalesce.map(str::to_owned);
        self.dirty = true;
        self.revision += 1;
    }

    /// Changes scene wind through the same validated history as object edits.
    pub fn set_wind(
        &mut self,
        wind: Option<engine_scene::SceneWind>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        let wind = wind
            .map(|value| value.validated("editor"))
            .transpose()
            .map_err(|error| error.to_string())?;
        if self.document.wind == wind {
            return Ok(());
        }
        self.edit(coalesce, |document| {
            document.wind = wind;
            Ok(())
        })
    }

    /// Changes scene navigation settings through the same validated history as object edits.
    pub fn set_navigation(
        &mut self,
        navigation: Option<engine_scene::SceneNavigation>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        if self.document.navigation == navigation {
            return Ok(());
        }
        self.edit(coalesce, |document| {
            document.navigation = navigation;
            Ok(())
        })
    }

    /// Изменяет один объект; подходит для всех правок полей в Inspector.
    ///
    /// У корня экземпляра `name`, `transform` и `parent` пишутся в сам экземпляр.
    pub fn edit_object(
        &mut self,
        id: &str,
        coalesce: Option<&str>,
        change: impl FnOnce(&mut SceneObject) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.document.objects.iter().any(|object| object.id == id) {
            return self.edit(coalesce, |document| change(find_object_mut(document, id)?));
        }
        if self.origin(id).is_some() {
            return self.edit_prefab_object(id, coalesce, change);
        }
        Err(format!("объект {id:?} не найден"))
    }

    /// Updates Lua parameters and registers any asset references in the same scene edit.
    pub fn set_lite_script_params(
        &mut self,
        id: &str,
        index: usize,
        params: BTreeMap<String, ParamValue>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        if self.document.objects.iter().any(|object| object.id == id) {
            let assets = params.values().cloned().collect::<Vec<_>>();
            self.edit(coalesce, |document| {
                let script = find_object_mut(document, id)?
                    .lite_scripts
                    .get_mut(index)
                    .ok_or_else(|| format!("объект {id:?}: Lua-скрипт {index} не найден"))?;
                script.params = params;
                ensure_param_assets(document, assets);
                Ok(())
            })
        } else {
            self.edit_object(id, coalesce, |object| {
                object
                    .lite_scripts
                    .get_mut(index)
                    .ok_or_else(|| format!("объект {id:?}: Lua-скрипт {index} не найден"))?
                    .params = params;
                Ok(())
            })
        }
    }

    /// Updates Rust parameters and registers any asset references in the same scene edit.
    pub fn set_heavy_script_params(
        &mut self,
        id: &str,
        index: usize,
        params: BTreeMap<String, ParamValue>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        if self.document.objects.iter().any(|object| object.id == id) {
            let assets = params.values().cloned().collect::<Vec<_>>();
            self.edit(coalesce, |document| {
                let script = find_object_mut(document, id)?
                    .heavy_scripts
                    .get_mut(index)
                    .ok_or_else(|| format!("объект {id:?}: Rust-скрипт {index} не найден"))?;
                script.params = params;
                ensure_param_assets(document, assets);
                Ok(())
            })
        } else {
            self.edit_object(id, coalesce, |object| {
                object
                    .heavy_scripts
                    .get_mut(index)
                    .ok_or_else(|| format!("объект {id:?}: Rust-скрипт {index} не найден"))?
                    .params = params;
                Ok(())
            })
        }
    }

    pub fn create_object(
        &mut self,
        kind: &NewObject,
        parent: Option<&str>,
    ) -> Result<String, String> {
        if let NewObject::Prefab(path, position) = kind {
            return self.instantiate(path, parent, *position);
        }
        if matches!(
            kind,
            NewObject::Terrain | NewObject::Character(_) | NewObject::Primitive(_)
        ) {
            return Err("creation requires project assets".to_owned());
        }
        let (base, name) = match kind {
            NewObject::Empty => ("object".to_owned(), "Empty".to_owned()),
            NewObject::Camera => ("camera".to_owned(), "Camera".to_owned()),
            NewObject::DirectionalLight => ("light".to_owned(), "Directional Light".to_owned()),
            NewObject::Decal(_) => ("decal".to_owned(), "Decal".to_owned()),
            NewObject::ReflectionProbe => {
                ("reflection_probe".to_owned(), "Reflection Probe".to_owned())
            }
            NewObject::PointLight => ("point_light".to_owned(), "Point Light".to_owned()),
            NewObject::SpotLight => ("spot_light".to_owned(), "Spot Light".to_owned()),
            NewObject::Projector => ("projector".to_owned(), "Projector".to_owned()),
            NewObject::Environment => ("environment".to_owned(), "Environment".to_owned()),
            NewObject::VolumetricFog => ("fog".to_owned(), "Volumetric Fog".to_owned()),
            NewObject::Terrain | NewObject::Character(_) | NewObject::Primitive(_) => {
                unreachable!("project asset required")
            }
            NewObject::Mesh(path, _) | NewObject::Prefab(path, _) => {
                let stem = file_stem(path);
                (stem.to_owned(), stem.to_owned())
            }
        };
        let id = unique_id(&self.document, &base, &HashSet::new());
        let mut object = SceneObject {
            id: id.clone(),
            name: Some(name),
            parent: parent.map(str::to_owned),
            ..SceneObject::default()
        };
        let previous = matches!(kind, NewObject::Camera)
            .then(|| self.camera_before_addition(false))
            .flatten();
        self.edit(None, |document| {
            match kind {
                NewObject::Empty | NewObject::Prefab(..) => {}
                NewObject::Terrain | NewObject::Character(_) | NewObject::Primitive(_) => {
                    unreachable!("project asset required")
                }
                NewObject::Camera => {
                    if let Some((id, origin, camera)) = previous {
                        write_camera(document, id, origin, camera)?;
                    }
                    object.camera = Some(CameraComponent::default());
                }
                NewObject::DirectionalLight => {
                    object.transform.rotation = [50.0, 30.0, 0.0];
                    object.directional_light = Some(default_light());
                }
                NewObject::Decal(path) => {
                    ensure_asset(document, path);
                    object.decal = Some(default_decal(path.clone()));
                }
                NewObject::ReflectionProbe => object.reflection_probe = Some(default_probe()),
                NewObject::PointLight => object.point_light = Some(PointLightComponent::default()),
                NewObject::SpotLight => object.spot_light = Some(SpotLightComponent::default()),
                NewObject::Projector => Component::Projector(Default::default()).apply(&mut object),
                NewObject::Environment => object.environment = Some(default_environment()),
                NewObject::VolumetricFog => {
                    let fog = engine_scene::VolumetricFogComponent::default();
                    // Нижняя грань нового объёма лежит на уровне родителя.
                    object.transform.position = [0.0, fog.size[1] * 0.5, 0.0].into();
                    object.volumetric_fog = Some(fog);
                }
                NewObject::Mesh(path, position) => {
                    object.transform.position = *position;
                    ensure_asset(document, path);
                    object.mesh_renderer = Some(MeshRenderer {
                        model: path.clone(),
                        texture: None,
                        material: None,
                        materials: Vec::new(),
                    });
                }
            }
            document.objects.push(object);
            Ok(())
        })?;
        self.selection = vec![id.clone()];
        Ok(id)
    }

    pub fn create_terrain(
        &mut self,
        path: VirtualPath,
        albedo_path: VirtualPath,
        albedo_png: Vec<u8>,
        position: [f32; 3],
    ) -> Result<String, String> {
        let albedo_virtual_path = format!("/{}", albedo_path.as_str().trim_start_matches('/'));
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Default", albedo_virtual_path)]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let terrain = Terrain::new(desc).map_err(|error| error.to_string())?;
        let created_files = BTreeMap::from([(
            albedo_path.as_str().trim_start_matches('/').to_owned(),
            albedo_png,
        )]);
        self.create_terrain_object(
            path,
            terrain.into(),
            created_files,
            position.into(),
            "Terrain",
        )
    }

    pub fn create_terrain_from_asset(
        &mut self,
        path: VirtualPath,
        terrain: impl Into<TerrainData>,
        position: impl Into<ScenePosition>,
        object_name: &str,
    ) -> Result<String, String> {
        self.create_terrain_object(
            path,
            terrain.into(),
            BTreeMap::new(),
            position.into(),
            object_name,
        )
    }

    fn create_terrain_object(
        &mut self,
        path: VirtualPath,
        terrain: TerrainData,
        created_files: BTreeMap<String, Vec<u8>>,
        position: ScenePosition,
        object_name: &str,
    ) -> Result<String, String> {
        self.commit_terrain_stroke();
        let id = unique_id(&self.document, "terrain", &HashSet::new());
        let mut object = SceneObject {
            id: id.clone(),
            name: Some(object_name.to_owned()),
            is_static: true,
            ..SceneObject::default()
        };
        object.transform.position = position;
        object.terrain = Some(TerrainComponent {
            terrain: path.clone(),
            casts_shadow: true,
            collides: true,
            physics_material: None,
            stream_distance: None,
            resolved_material: None,
        });

        self.commit_terrain_stroke();
        let mut next = self.document.clone();
        ensure_asset(&mut next, &path);
        next.objects.push(object);
        next.validate().map_err(|error| error.to_string())?;
        let expansion = expand_document(&next, self.path.as_ref(), &self.loader)?;
        let edit = if self.terrains.slot_for_path(path.as_str()).is_none() {
            let edit =
                self.terrains
                    .creation_edit(path.as_str().to_owned(), terrain, created_files)?;
            self.commit_terrain_stroke();
            self.terrains.apply_edit(&edit, true)?;
            Some(edit)
        } else {
            None
        };
        let previous = std::mem::replace(&mut self.document, next);
        self.expansion = expansion;
        self.undo.push(HistoryEntry {
            document: previous,
            terrain_edit: edit,
        });
        if self.undo.len() > MAX_UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.coalesce = None;
        self.selection = vec![id.clone()];
        self.dirty = true;
        self.revision += 1;
        Ok(id)
    }

    /// Удаляет объект или экземпляр вместе с потомками; единственную камеру удалить нельзя.
    /// Часть экземпляра удалить нельзя: удаляется весь экземпляр или делается Unpack.
    pub fn delete_object(&mut self, id: &str) -> Result<(), String> {
        self.delete_objects(&[id.to_owned()])
    }

    /// Удаляет объекты с потомками одной записью истории. Соединения оставшихся объектов с
    /// удалёнными удаляются вместе с ними.
    pub fn delete_objects(&mut self, ids: &[String]) -> Result<(), String> {
        let mut removed = HashSet::new();
        for id in ids {
            self.require_own(id)?;
            removed.extend(subtree_ids(self.view(), id)?);
        }
        if removed.is_empty() {
            return Ok(());
        }
        let replacement = self.camera_after_removal(|id| removed.contains(id));
        self.edit(None, |document| {
            document
                .objects
                .retain(|object| !removed.contains(&object.id));
            document
                .instances
                .retain(|instance| !removed.contains(&instance.id));
            detach_joints(document, |id| removed.contains(id));
            if let Some((id, origin, camera)) = replacement {
                write_camera(document, id, origin, camera)?;
            }
            Ok(())
        })?;
        self.selection.retain(|id| !removed.contains(id));
        Ok(())
    }

    /// Удаляет выделенные объекты; потомок выделенного предка удаляется вместе с ним.
    pub fn delete_selection(&mut self) -> Result<(), String> {
        let roots = self.selection_roots();
        if roots.is_empty() {
            return Ok(());
        }
        self.delete_objects(&roots)
    }

    /// Копирует объект или экземпляр с потомками и выделяет копии.
    pub fn duplicate_object(&mut self, id: &str) -> Result<String, String> {
        self.duplicate_roots(&[id.to_owned()])?
            .into_iter()
            .next()
            .ok_or_else(|| format!("объект {id:?} не найден"))
    }

    /// Копирует выделенные поддеревья одной записью истории и выделяет копии.
    pub fn duplicate_selection(&mut self) -> Result<Vec<String>, String> {
        let roots = self.selection_roots();
        self.duplicate_roots(&roots)
    }

    fn duplicate_roots(&mut self, roots: &[String]) -> Result<Vec<String>, String> {
        let mut subtree = HashSet::new();
        for root in roots {
            self.require_own(root)?;
            subtree.extend(subtree_ids(self.view(), root)?);
        }
        if subtree.is_empty() {
            return Ok(Vec::new());
        }
        let source_ids = self
            .document
            .objects
            .iter()
            .map(|object| &object.id)
            .chain(self.document.instances.iter().map(|instance| &instance.id))
            .filter(|id| subtree.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        let mut reserved = HashSet::new();
        let mut renamed = HashMap::new();
        for source in &source_ids {
            let copy_id = unique_id(&self.document, source, &reserved);
            reserved.insert(copy_id.clone());
            renamed.insert(source.clone(), copy_id);
        }
        let copies = roots
            .iter()
            .filter_map(|root| renamed.get(root).cloned())
            .collect::<Vec<_>>();
        let previous = self
            .camera_before_addition(false)
            .filter(|(id, _, _)| subtree.contains(id));
        let prefab_cameras = self
            .view()
            .objects
            .iter()
            .filter_map(|object| {
                let origin = self.origin(&object.id)?;
                if !renamed.contains_key(&origin.instance) {
                    return None;
                }
                Some((
                    origin.instance.clone(),
                    origin.target.clone(),
                    object.camera.clone()?,
                ))
            })
            .collect::<Vec<_>>();
        let remap =
            |parent: Option<String>| parent.map(|parent| rename_reference(&renamed, parent));
        self.edit(None, |document| {
            let objects = document
                .objects
                .iter()
                .filter(|object| renamed.contains_key(&object.id))
                .cloned()
                .map(|mut object| {
                    object.parent = remap(object.parent);
                    remap_object_refs(&mut object, |reference| {
                        rename_reference(&renamed, reference.to_owned())
                    });
                    object.id = renamed[&object.id].clone();
                    if let Some(camera) = &mut object.camera {
                        camera.active = false;
                    }
                    object
                })
                .collect::<Vec<_>>();
            let instances = document
                .instances
                .iter()
                .filter(|instance| renamed.contains_key(&instance.id))
                .cloned()
                .map(|mut instance| {
                    instance.parent = remap(instance.parent);
                    remap_instance_refs(&mut instance, |reference| {
                        rename_reference(&renamed, reference.to_owned())
                    });
                    instance.id = renamed[&instance.id].clone();
                    instance
                })
                .collect::<Vec<_>>();
            document.objects.extend(objects);
            document.instances.extend(instances);
            for (source_instance, target, mut camera) in prefab_cameras {
                camera.active = false;
                if let Some(settings) = &camera.settings {
                    ensure_asset(document, settings);
                }
                let instance_id = &renamed[&source_instance];
                let instance = document
                    .instances
                    .iter_mut()
                    .find(|instance| &instance.id == instance_id)
                    .ok_or_else(|| format!("экземпляр {instance_id:?} не найден"))?;
                if let Some(change) = instance
                    .overrides
                    .iter_mut()
                    .find(|change| change.target == target)
                {
                    change.camera = Some(camera);
                } else {
                    instance.overrides.push(PrefabOverride {
                        target,
                        camera: Some(camera),
                        ..PrefabOverride::default()
                    });
                }
            }
            if let Some((id, origin, camera)) = previous {
                write_camera(document, id, origin, camera)?;
            }
            Ok(())
        })?;
        self.selection = copies.clone();
        Ok(copies)
    }

    /// Объекты обычных поддеревьев в порядке документа для системного буфера обмена.
    pub fn subtrees(&self, roots: &[String]) -> Result<Vec<SceneObject>, String> {
        let mut ids = HashSet::new();
        for root in roots {
            self.require_own(root)?;
            ids.extend(subtree_ids(&self.document, root)?);
        }
        Ok(self
            .document
            .objects
            .iter()
            .filter(|object| ids.contains(&object.id))
            .cloned()
            .collect())
    }

    /// Вставляет объекты из системного буфера одной записью истории.
    pub fn insert_copies(&mut self, objects: Vec<SceneObject>) -> Result<Vec<String>, String> {
        let mut reserved = HashSet::new();
        let mut renamed = HashMap::new();
        for object in &objects {
            let copy_id = unique_id(&self.document, &object.id, &reserved);
            reserved.insert(copy_id.clone());
            renamed.insert(object.id.clone(), copy_id);
        }
        let roots = objects
            .iter()
            .filter(|object| {
                object
                    .parent
                    .as_ref()
                    .is_none_or(|parent| !renamed.contains_key(parent))
            })
            .map(|object| renamed[&object.id].clone())
            .collect::<Vec<_>>();
        let known = self
            .view()
            .objects
            .iter()
            .map(|object| object.id.clone())
            .collect::<HashSet<_>>();
        let previous = self
            .camera_before_addition(false)
            .filter(|_| objects.iter().any(|object| object.camera.is_some()));
        self.edit(None, |document| {
            if let Some((id, origin, camera)) = previous {
                write_camera(document, id, origin, camera)?;
            }
            for mut object in objects {
                object.parent = match object.parent {
                    Some(parent) if renamed.contains_key(&parent) => Some(renamed[&parent].clone()),
                    Some(parent) if document.objects.iter().any(|known| known.id == parent) => {
                        Some(parent)
                    }
                    _ => None,
                };
                object.id = renamed[&object.id].clone();
                // Второй объект мог остаться в другой сцене: такое соединение не вставляется.
                object.joint = object.joint.take().filter(|joint| {
                    joint
                        .connected
                        .as_ref()
                        .is_none_or(|id| renamed.contains_key(id) || known.contains(id))
                });
                remap_object_refs(&mut object, |reference| {
                    rename_reference(&renamed, reference.to_owned())
                });
                if let Some(camera) = &mut object.camera {
                    camera.active = false;
                }
                register_object_assets(document, &object)?;
                document.objects.push(object);
            }
            Ok(())
        })?;
        self.selection = roots.clone();
        Ok(roots)
    }

    /// Меняет трансформации нескольких объектов одной правкой: при ошибке не меняется ни одна.
    pub fn set_transforms(
        &mut self,
        transforms: &[(String, SceneTransform)],
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        self.edit(coalesce, |document| {
            for (id, transform) in transforms {
                find_object_mut(document, id)?.transform = *transform;
            }
            Ok(())
        })
    }

    /// Добавляет камеру, сохраняя единственную активную камеру документа.
    pub fn add_camera(&mut self, id: &str) -> Result<(), String> {
        let previous = self.camera_before_addition(false);
        self.edit(None, |document| {
            if find_object(document, id)?.camera.is_some() {
                return Err(format!("объект {id:?} уже имеет камеру"));
            }
            if let Some((id, origin, camera)) = previous {
                write_camera(document, id, origin, camera)?;
            }
            find_object_mut(document, id)?.camera = Some(CameraComponent::default());
            Ok(())
        })
    }

    /// Удаляет камеру, назначая замену, если была удалена активная камера.
    pub fn remove_camera(&mut self, id: &str) -> Result<(), String> {
        let replacement = self.camera_after_removal(|candidate| candidate == id);
        self.edit(None, |document| {
            find_object_mut(document, id)?
                .camera
                .take()
                .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
            if let Some((id, origin, camera)) = replacement {
                write_camera(document, id, origin, camera)?;
            }
            Ok(())
        })
    }

    // При добавлении второй камеры явный выбор обязателен. Учитываем и префабы,
    // включая временно выключенные объекты — их видимость не меняет camera.active.
    fn camera_before_addition(
        &self,
        activate_new: bool,
    ) -> Option<(String, Option<ObjectOrigin>, CameraComponent)> {
        let mut cameras = self
            .view()
            .objects
            .iter()
            .filter_map(|object| Some((&object.id, object.camera.as_ref()?)));
        let (id, camera) = cameras
            .clone()
            .find(|(_, camera)| camera.active)
            .or_else(|| cameras.next())?;
        (camera.active == activate_new).then(|| {
            (
                id.clone(),
                self.origin(id).cloned(),
                CameraComponent {
                    active: !activate_new,
                    ..camera.clone()
                },
            )
        })
    }

    // Учитываем камеры в экземплярах префабов и отдаём приоритет другому игроку.
    fn camera_after_removal(
        &self,
        removed: impl Fn(&str) -> bool,
    ) -> Option<(String, Option<ObjectOrigin>, CameraComponent)> {
        let cameras = self
            .view()
            .objects
            .iter()
            .filter_map(|object| Some((&object.id, object.camera.as_ref()?)));
        if !cameras
            .clone()
            .any(|(id, camera)| camera.active && removed(id))
        {
            return None;
        }
        let inactive = self.inactive_in_hierarchy();
        let players = self
            .view()
            .objects
            .iter()
            .filter_map(|object| object.player_controller.as_ref().map(|p| &p.camera))
            .collect::<HashSet<_>>();
        let (id, camera) = cameras
            .filter(|(id, _)| !removed(id))
            .min_by_key(|(id, _)| (inactive.contains(*id), !players.contains(*id)))?;
        Some((
            id.clone(),
            self.origin(id).cloned(),
            CameraComponent {
                active: true,
                ..camera.clone()
            },
        ))
    }

    /// Назначает активную камеру; снятие единственного active оставляет одну камеру implicit.
    pub fn set_camera_active(&mut self, id: &str, active: bool) -> Result<(), String> {
        let mut cameras = self
            .view()
            .objects
            .iter()
            .filter_map(|object| {
                object
                    .camera
                    .clone()
                    .map(|camera| (object.id.clone(), camera))
            })
            .collect::<Vec<_>>();
        let Some(selected_index) = cameras.iter().position(|(camera_id, _)| camera_id == id) else {
            return Err(format!("объект {id:?} не имеет камеры"));
        };
        if active {
            for (camera_id, camera) in &mut cameras {
                camera.active = camera_id == id;
            }
        } else {
            cameras[selected_index].1.active = false;
            if cameras.len() > 1
                && !cameras.iter().any(|(_, camera)| camera.active)
                && let Some((_, (_, replacement))) = cameras
                    .iter_mut()
                    .enumerate()
                    .find(|(index, _)| *index != selected_index)
            {
                replacement.active = true;
            }
        }
        let updates = cameras
            .into_iter()
            .map(|(camera_id, camera)| {
                let origin = self.origin(&camera_id).cloned();
                (camera_id, origin, camera)
            })
            .collect::<Vec<_>>();
        self.edit(None, |document| {
            for (camera_id, origin, camera) in updates {
                write_camera(document, camera_id, origin, camera)?;
            }
            Ok(())
        })
    }

    /// Меняет идентификатор объекта или экземпляра и все ссылки на него, в том числе на
    /// объекты внутри экземпляра (`door1.handle`).
    pub fn change_id(&mut self, id: &str, new_id: &str) -> Result<(), String> {
        if id == new_id {
            return Ok(());
        }
        self.require_own(id)?;
        let renamed = std::collections::HashMap::from([(id.to_owned(), new_id.to_owned())]);
        self.edit(None, |document| {
            if let Some(object) = document.objects.iter_mut().find(|object| object.id == id) {
                object.id = new_id.to_owned();
            } else if let Some(instance) = document
                .instances
                .iter_mut()
                .find(|instance| instance.id == id)
            {
                instance.id = new_id.to_owned();
            }
            let parents = document
                .objects
                .iter_mut()
                .map(|object| &mut object.parent)
                .chain(
                    document
                        .instances
                        .iter_mut()
                        .map(|instance| &mut instance.parent),
                );
            for parent in parents {
                *parent = parent
                    .take()
                    .map(|parent| rename_reference(&renamed, parent));
            }
            remap_document_refs(document, |reference| {
                rename_reference(&renamed, reference.to_owned())
            });
            Ok(())
        })?;
        for selected in &mut self.selection {
            *selected = rename_reference(&renamed, std::mem::take(selected));
        }
        Ok(())
    }

    /// Меняет родителя с сохранением локальной трансформации. Объектам внутри экземпляра
    /// родителя менять нельзя.
    pub fn set_parent(&mut self, id: &str, parent: Option<&str>) -> Result<(), String> {
        self.require_own(id)?;
        if let Some(parent) = parent
            && subtree_ids(self.view(), id)?.contains(parent)
        {
            return Err(format!(
                "объект {id:?} нельзя вложить в себя или своего потомка {parent:?}"
            ));
        }
        self.edit(None, |document| {
            let parent = parent.map(str::to_owned);
            if let Some(object) = document.objects.iter_mut().find(|object| object.id == id) {
                object.parent = parent;
            } else if let Some(instance) = document
                .instances
                .iter_mut()
                .find(|instance| instance.id == id)
            {
                instance.parent = parent;
            }
            Ok(())
        })
    }

    /// Меняет флаг `static` одной правкой. Включение затрагивает объект, а с `with_children` —
    /// и собственных потомков сцены. Выключение всегда снимает флаг и с потомков: у статического
    /// объекта предки обязаны быть статическими.
    pub fn set_static(
        &mut self,
        id: &str,
        is_static: bool,
        with_children: bool,
    ) -> Result<(), String> {
        self.require_own(id)?;
        if !self.document.objects.iter().any(|object| object.id == id) {
            return Err(format!(
                "объект {id:?}: флаг static задаётся в самом префабе, а не у экземпляра"
            ));
        }
        let targets = if with_children || !is_static {
            subtree_ids(&self.document, id)?
        } else {
            HashSet::from([id.to_owned()])
        };
        self.edit(None, |document| {
            for object in &mut document.objects {
                if targets.contains(&object.id) {
                    object.is_static = is_static;
                }
            }
            Ok(())
        })
    }

    /// Объект — собственный объект документа или корень экземпляра.
    fn require_own(&self, id: &str) -> Result<(), String> {
        if self.is_prefab_part(id) {
            return Err(format!(
                "объект {id:?} — часть префаба: правьте префаб (Open Prefab) или сделайте Unpack"
            ));
        }
        Ok(())
    }

    pub fn set_transform(
        &mut self,
        id: &str,
        transform: SceneTransform,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        self.edit_object(id, coalesce, |object| {
            object.transform = transform;
            Ok(())
        })
    }
    /// Назначает модель и текстуру объекта; их пути добавляются в список ресурсов сцены.
    pub fn set_mesh(
        &mut self,
        id: &str,
        model: VirtualPath,
        texture: Option<VirtualPath>,
    ) -> Result<(), String> {
        if self.origin(id).is_some() {
            // Модель объекта экземпляра меняется override; ресурсы добавит сама правка.
            return self.edit_object(id, None, |object| {
                let mesh = object
                    .mesh_renderer
                    .as_mut()
                    .ok_or("Mesh Renderer объекта префаба добавляется только в самом префабе")?;
                mesh.model = model;
                mesh.texture = texture;
                Ok(())
            });
        }
        self.edit(None, |document| {
            ensure_asset(document, &model);
            if let Some(texture) = &texture {
                ensure_asset(document, texture);
            }
            let object = find_object_mut(document, id)?;
            let previous = object.mesh_renderer.as_ref();
            let material = previous.and_then(|mesh| mesh.material.clone());
            let materials = previous.map_or_else(Vec::new, |mesh| mesh.materials.clone());
            object.mesh_renderer = Some(MeshRenderer {
                model,
                texture,
                material,
                materials,
            });
            Ok(())
        })
    }

    /// Changes a single shared FBX-part material, using the same scene history as Inspector.
    pub(crate) fn assign_mesh_material_part(
        &mut self,
        id: &str,
        index: usize,
        slot: Option<VirtualPath>,
    ) -> Result<(), String> {
        let active = self
            .object(id)
            .ok_or_else(|| format!("объект {id:?} не найден"))?;
        let mut materials = active
            .mesh_renderer
            .as_ref()
            .ok_or_else(|| format!("объект {id:?}: нет Mesh Renderer"))?
            .materials
            .clone();
        if materials.get(index).and_then(Option::as_ref) == slot.as_ref() {
            return Ok(());
        }
        materials.resize(materials.len().max(index + 1), None);
        materials[index] = slot;
        self.set_mesh_materials(id, materials)
    }

    /// Assigns FBX-part material slots. Empty entries keep the imported FBX material.
    pub fn set_mesh_materials(
        &mut self,
        id: &str,
        materials: Vec<Option<VirtualPath>>,
    ) -> Result<(), String> {
        for path in materials.iter().flatten() {
            if !path.as_str().to_ascii_lowercase().ends_with(".rvemat") {
                return Err(format!("{path}: ожидается ресурс .rvemat"));
            }
        }
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                let mesh = object
                    .mesh_renderer
                    .as_mut()
                    .ok_or("Mesh Renderer объекта префаба добавляется только в самом префабе")?;
                mesh.materials = materials;
                Ok(())
            });
        }
        self.edit(None, |document| {
            for path in materials.iter().flatten() {
                ensure_asset(document, path);
            }
            find_object_mut(document, id)?
                .mesh_renderer
                .as_mut()
                .ok_or_else(|| format!("объект {id:?}: нет Mesh Renderer"))?
                .materials = materials;
            Ok(())
        })
    }

    /// Updates terrain collision settings as a single undoable component edit.
    pub fn set_terrain_physics(
        &mut self,
        id: &str,
        collides: bool,
        material: Option<VirtualPath>,
    ) -> Result<(), String> {
        if material
            .as_ref()
            .is_some_and(|path| !path.as_str().to_ascii_lowercase().ends_with(".rvephysmat"))
        {
            return Err("expected a .rvephysmat asset".to_owned());
        }
        let mut terrain = self
            .object(id)
            .and_then(|object| object.terrain.clone())
            .ok_or_else(|| format!("object {id:?} has no terrain"))?;
        terrain.collides = collides;
        terrain.physics_material = material;
        terrain.resolved_material = None;
        self.set_component(id, Component::Terrain(terrain))
    }

    /// Назначает коллайдеру `.rvephysmat` и добавляет его в ресурсы сцены; `None` возвращает
    /// инлайн-поля трения и отскока.
    pub fn set_collider_material(
        &mut self,
        id: &str,
        material: Option<VirtualPath>,
    ) -> Result<(), String> {
        if let Some(path) = &material
            && !path.as_str().to_ascii_lowercase().ends_with(".rvephysmat")
        {
            return Err(format!("{}: ожидается ресурс .rvephysmat", path));
        }
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                let collider = object
                    .collider
                    .as_mut()
                    .ok_or_else(|| format!("объект {id:?} не имеет коллайдера"))?;
                collider.material = material;
                Ok(())
            });
        }
        self.edit(None, |document| {
            if let Some(path) = &material {
                ensure_asset(document, path);
            }
            let collider = find_object_mut(document, id)?
                .collider
                .as_mut()
                .ok_or_else(|| format!("объект {id:?} не имеет коллайдера"))?;
            collider.material = material;
            Ok(())
        })
    }

    /// Назначает настройки камеры и добавляет их путь в список ресурсов сцены.
    pub fn set_camera_settings(
        &mut self,
        id: &str,
        settings: Option<VirtualPath>,
    ) -> Result<(), String> {
        if let Some(path) = &settings
            && !path
                .as_str()
                .to_ascii_lowercase()
                .ends_with(".camerasettings")
        {
            return Err(format!("{}: ожидается ресурс .camerasettings", path));
        }
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                let camera = object
                    .camera
                    .as_mut()
                    .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
                camera.settings = settings;
                Ok(())
            });
        }
        self.edit(None, |document| {
            if let Some(path) = &settings {
                ensure_asset(document, path);
            }
            let camera = find_object_mut(document, id)?
                .camera
                .as_mut()
                .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
            camera.settings = settings;
            Ok(())
        })
    }

    /// Заменяет экранные шейдеры камеры; пути объявляются в `[[assets]]`, как у `.postprocess`.
    /// `coalesce` объединяет подряд идущие правки одного параметра в одну запись истории.
    pub fn set_camera_screen_shaders(
        &mut self,
        id: &str,
        shaders: Vec<engine_scene::ScreenShaderRef>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        if shaders.len() > engine_scene::MAX_SCREEN_SHADERS {
            return Err(format!(
                "у камеры не больше {} экранных шейдеров",
                engine_scene::MAX_SCREEN_SHADERS
            ));
        }
        for shader in &shaders {
            if !shader
                .shader
                .as_str()
                .to_ascii_lowercase()
                .ends_with(".glsl")
            {
                return Err(format!("{}: ожидается ресурс .glsl", shader.shader));
            }
            if shader.params.len() > engine_scene::MAX_SCREEN_SHADER_PARAMS
                || !shader.params.iter().all(|value| value.is_finite())
            {
                return Err(format!(
                    "параметры экранного шейдера должны быть конечными и не длиннее {}",
                    engine_scene::MAX_SCREEN_SHADER_PARAMS
                ));
            }
        }
        if self.origin(id).is_some() {
            return self.edit_object(id, coalesce, |object| {
                let camera = object
                    .camera
                    .as_mut()
                    .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
                camera.screen_shaders = shaders;
                Ok(())
            });
        }
        self.edit(coalesce, |document| {
            for shader in &shaders {
                ensure_asset(document, &shader.shader);
            }
            let camera = find_object_mut(document, id)?
                .camera
                .as_mut()
                .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
            camera.screen_shaders = shaders;
            Ok(())
        })
    }

    /// Назначает файл постобработки камеры и добавляет его путь в список ресурсов сцены.
    /// Изменение входит в общий undo/redo, как и назначение `.camerasettings`.
    pub fn set_camera_post_process(
        &mut self,
        id: &str,
        post_process: Option<VirtualPath>,
    ) -> Result<(), String> {
        if let Some(path) = &post_process
            && !path.as_str().to_ascii_lowercase().ends_with(".postprocess")
        {
            return Err(format!("{}: ожидается ресурс .postprocess", path));
        }
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                let camera = object
                    .camera
                    .as_mut()
                    .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
                camera.post_process = post_process;
                Ok(())
            });
        }
        self.edit(None, |document| {
            if let Some(path) = &post_process {
                ensure_asset(document, path);
            }
            let camera = find_object_mut(document, id)?
                .camera
                .as_mut()
                .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
            camera.post_process = post_process;
            Ok(())
        })
    }

    /// Задаёт флаги курсора камеры для старта сцены; действуют, только если камера активна.
    pub fn set_camera_cursor(&mut self, id: &str, cursor: CameraCursor) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            let camera = object
                .camera
                .as_mut()
                .ok_or_else(|| format!("объект {id:?} не имеет камеры"))?;
            camera.cursor = cursor;
            Ok(())
        })
    }

    /// Добавляет `.rveprefab` в ресурсы сцены: только такие префабы спавнятся быстро.
    pub fn add_scene_prefab(&mut self, path: VirtualPath) -> Result<(), String> {
        require_prefab_path(&path)?;
        self.edit(None, |document| {
            if document.assets.iter().any(|asset| asset.path == path) {
                return Err(format!("/{} уже есть в ресурсах сцены", path.as_str()));
            }
            document.assets.push(SceneAsset {
                path,
                auto_character: false,
                archive: None,
                max_instances: None,
            });
            Ok(())
        })
    }

    /// Удаляет `.rveprefab` из ресурсов сцены. Префаб, на который есть экземпляр, не удаляется.
    pub fn remove_scene_prefab(&mut self, path: &VirtualPath) -> Result<(), String> {
        require_prefab_path(path)?;
        if self
            .document
            .instances
            .iter()
            .any(|instance| &instance.prefab == path)
        {
            return Err(format!(
                "/{} используется экземпляром: сначала удалите экземпляр",
                path.as_str()
            ));
        }
        self.edit(None, |document| {
            let index = scene_asset_index(document, path)?;
            document.assets.remove(index);
            Ok(())
        })
    }

    /// Задаёт архив ресурса `.rveprefab`; имя проверяет [`SceneDocument::validate`].
    pub fn set_scene_prefab_archive(
        &mut self,
        path: &VirtualPath,
        archive: Option<String>,
    ) -> Result<(), String> {
        self.edit_scene_prefab(path, |asset| asset.archive = archive)
    }

    /// Задаёт лимит экземпляров ресурса `.rveprefab`; ноль отклоняет валидация документа.
    pub fn set_scene_prefab_max_instances(
        &mut self,
        path: &VirtualPath,
        max_instances: Option<u32>,
    ) -> Result<(), String> {
        self.edit_scene_prefab(path, |asset| asset.max_instances = max_instances)
    }

    fn edit_scene_prefab(
        &mut self,
        path: &VirtualPath,
        change: impl FnOnce(&mut SceneAsset),
    ) -> Result<(), String> {
        require_prefab_path(path)?;
        self.edit(None, |document| {
            let index = scene_asset_index(document, path)?;
            change(&mut document.assets[index]);
            Ok(())
        })
    }

    /// Заменяет scene material override; текстуры добавляются в список ресурсов сцены.
    /// Override без заданных полей удаляется.
    pub fn set_material(
        &mut self,
        id: &str,
        material: Option<MaterialOverride>,
        coalesce: Option<&str>,
    ) -> Result<(), String> {
        let material = material.filter(|material| !is_empty_material(material));
        self.edit(coalesce, |document| {
            if let Some(material) = &material {
                for texture in [
                    &material.metallic_roughness_texture,
                    &material.normal_texture,
                    &material.emissive_texture,
                    &material.occlusion_texture,
                ]
                .into_iter()
                .flatten()
                {
                    ensure_asset(document, texture);
                }
            }
            find_object_mut(document, id)?
                .mesh_renderer
                .as_mut()
                .ok_or_else(|| format!("объект {id:?}: нет Mesh Renderer"))?
                .material = material;
            Ok(())
        })
    }

    /// Назначает уровни LOD и добавляет их ресурсы в список сцены.
    pub fn set_lod_group(&mut self, id: &str, group: Option<LodGroup>) -> Result<(), String> {
        self.edit(None, |document| {
            if let Some(group) = &group {
                for level in &group.levels {
                    let model = parse_lod_path(id, &level.model, "lod_group.levels.model")?;
                    ensure_asset(document, &model);
                    if let Some(texture) = &level.texture {
                        let texture = parse_lod_path(id, texture, "lod_group.levels.texture")?;
                        ensure_asset(document, &texture);
                    }
                }
            }
            find_object_mut(document, id)?.lod_group = group;
            Ok(())
        })
    }

    /// Задаёт mesh renderer и добавляет его ресурсы в список сцены.
    pub fn set_mesh_renderer(&mut self, id: &str, mesh: MeshRenderer) -> Result<(), String> {
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                object.mesh_renderer = Some(mesh);
                Ok(())
            });
        }
        self.edit(None, |document| {
            let object = find_object_mut(document, id)?;
            object.mesh_renderer = Some(mesh);
            let object = object.clone();
            register_object_assets(document, &object)
        })
    }

    /// Sets camera settings while leaving active-state changes to `set_camera_active`.
    pub fn set_camera_component(
        &mut self,
        id: &str,
        mut camera: CameraComponent,
    ) -> Result<(), String> {
        if let Some(active) = self
            .view()
            .objects
            .iter()
            .find(|object| object.id == id)
            .and_then(|object| object.camera.as_ref())
            .map(|current| current.active)
        {
            camera.active = active;
        }
        self.set_component(id, Component::Camera(camera))
    }

    pub fn set_component(&mut self, id: &str, component: Component) -> Result<(), String> {
        if self.origin(id).is_some() {
            return self.edit_object(id, None, |object| {
                component.apply(object);
                Ok(())
            });
        }
        self.edit(None, |document| {
            let object = find_object_mut(document, id)?;
            component.apply(object);
            let object = object.clone();
            register_object_assets(document, &object)
        })
    }

    /// Удаляет звуковой источник объекта.
    pub fn remove_audio_source(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.audio_source = None;
            Ok(())
        })
    }

    /// Удаляет звуковую зону объекта.
    pub fn remove_audio_zone(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.audio_zone = None;
            Ok(())
        })
    }

    /// Удаляет акустическую форму объекта.
    pub fn remove_acoustic_shape(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.acoustic_shape = None;
            Ok(())
        })
    }

    /// Удаляет объём зондов объекта.
    pub fn remove_acoustic_probes(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.acoustic_probes = None;
            Ok(())
        })
    }

    /// Удаляет аниматор объекта; клипы в `[[assets]]` остаются объявленными.
    pub fn remove_animator(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.animator = None;
            Ok(())
        })
    }
    /// Удаляет эмиттер частиц объекта.
    pub fn remove_particle_emitter(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.particle_emitter = None;
            Ok(())
        })
    }

    /// Удаляет объёмный туман объекта.
    pub fn remove_volumetric_fog(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.volumetric_fog = None;
            Ok(())
        })
    }

    /// Удаляет spot-свет объекта вместе с его проектором: без света он невалиден.
    pub fn remove_spot_light(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.spot_light = None;
            object.projector = None;
            Ok(())
        })
    }

    /// Удаляет сплайн объекта вместе с его лентой: без сплайна она невалидна.
    pub fn remove_spline(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.spline = None;
            object.spline_mesh = None;
            Ok(())
        })
    }

    /// Удаляет ленту сплайна; сам сплайн остаётся.
    pub fn remove_spline_mesh(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.spline_mesh = None;
            Ok(())
        })
    }

    /// Удаляет след объекта.
    pub fn remove_trail_renderer(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.trail_renderer = None;
            Ok(())
        })
    }

    /// Удаляет сетевой идентификатор вместе с `network_transform`: без идентификатора трансформация
    /// невалидна, поэтому оба компонента уходят в одной правке (как Mesh Renderer с LOD Group).
    pub fn remove_network_identity(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.network_identity = None;
            object.network_transform = None;
            Ok(())
        })
    }

    /// Удаляет сетевую трансформацию; идентификатор остаётся.
    pub fn remove_network_transform(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.network_transform = None;
            Ok(())
        })
    }

    /// Удаляет mesh renderer и его обязательную LOD Group в одной правке.
    pub fn remove_mesh_renderer(&mut self, id: &str) -> Result<(), String> {
        self.edit_object(id, None, |object| {
            object.mesh_renderer = None;
            object.lod_group = None;
            Ok(())
        })
    }

    /// Удаляет физический компонент одной правкой. Rigid Body и соединения без коллайдера документ
    /// не принимает, поэтому вместе с коллайдером удаляются тело, соединение объекта и соединения
    /// других объектов с ним.
    pub fn remove_physics_component(
        &mut self,
        id: &str,
        kind: ComponentKind,
    ) -> Result<(), String> {
        if kind == ComponentKind::Collider && self.origin(id).is_none() {
            return self.edit(None, |document| {
                let object = find_object_mut(document, id)?;
                object.collider = None;
                object.rigid_body = None;
                object.joint = None;
                detach_joints(document, |connected| connected == id);
                Ok(())
            });
        }
        self.edit_object(id, None, |object| {
            match kind {
                ComponentKind::Collider => object.collider = None,
                ComponentKind::Joint => object.joint = None,
                ComponentKind::RigidBody => object.rigid_body = None,
                ComponentKind::CharacterController => object.character_controller = None,
                other => return Err(format!("{other:?} не является физическим компонентом")),
            }
            Ok(())
        })
    }

    /// Добавляет Lua-скрипт объекту и его путь в список ресурсов сцены.
    pub fn add_lite_script(&mut self, id: &str, path: VirtualPath) -> Result<(), String> {
        self.edit(None, |document| {
            ensure_asset(document, &path);
            find_object_mut(document, id)?
                .lite_scripts
                .push(engine_scene::LiteScript {
                    path,
                    params: Default::default(),
                    enabled: true,
                });
            Ok(())
        })
    }

    /// Сохраняет документ атомарно и обновляет путь сцены.
    ///
    /// Результат сначала разбирается заново, поэтому файл на диске всегда остаётся читаемым.
    pub fn save(&mut self, file: &Path, path: VirtualPath) -> Result<(), String> {
        if is_prefab_path(&path) != self.document.is_prefab() {
            return Err(format!(
                "/{}: сцена сохраняется в .rvescene, префаб — в .rveprefab",
                path.as_str()
            ));
        }
        self.commit_terrain_stroke();
        let generated = self.document.to_toml().map_err(|error| error.to_string())?;
        // Комментарии и оформление прежнего файла переносятся в новый текст.
        let contents = self
            .disk_text
            .as_deref()
            .and_then(|previous| {
                crate::toml_preserve::preserve_formatting(previous, &generated, |text| {
                    parse_document(&path, text)
                        .and_then(|document| document.to_toml())
                        .is_ok_and(|text| text == generated)
                })
            })
            .unwrap_or(generated);
        let reparsed = parse_document(&path, &contents)
            .map_err(|error| format!("сериализованная сцена не прошла проверку: {error}"))?;
        // Префаб, включающий сам себя под новым путём, отклоняется до записи.
        expand_document(&reparsed, Some(&path), &self.loader)?;
        write_atomic(file, contents.as_bytes())?;
        self.document = reparsed;
        self.path = Some(path);
        self.dirty = false;
        self.disk_text = Some(contents);
        Ok(())
    }

    /// Текст файла отличается от последнего известного редактору: файл изменили вне редактора.
    pub fn differs_from_disk(&self, text: &str) -> bool {
        self.disk_text.as_deref() != Some(text)
    }

    /// Запоминает текст файла без перечитывания: пользователь оставил свои правки, и следующее
    /// событие с тем же содержимым больше не считается внешним изменением.
    pub fn acknowledge_disk_text(&mut self, text: &str) {
        self.disk_text = Some(text.to_owned());
    }

    /// Транзакционно заменяет документ и связанные тирейны содержимым файлов проекта.
    /// После успешной загрузки прежняя история правок неприменима.
    pub fn reload_from_disk(
        &mut self,
        text: &str,
        assets_root: &Path,
    ) -> Result<Vec<String>, String> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| "сцена ещё не сохранялась".to_owned())?;
        let next = parse_document(&path, text).map_err(|error| error.to_string())?;
        self.commit_terrain_stroke();
        let (terrains, warnings) = self.terrains.reload_for_document(&next, assets_root)?;
        let expansion = expand_document(&next, self.path.as_ref(), &self.loader)?;
        self.end_continuous_edit();
        self.undo.clear();
        self.redo.clear();
        self.document = next;
        self.expansion = expansion;
        self.terrains = terrains;
        self.dirty = false;
        self.revision += 1;
        self.disk_text = Some(text.to_owned());
        let visible = self
            .expansion
            .document
            .objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        self.selection.retain(|id| visible.contains(id.as_str()));
        Ok(warnings)
    }

    /// Число ссылок документа на переименовываемый или удаляемый ресурс.
    pub fn count_asset_references(&self, remap: &crate::asset_refs::PathRemap) -> usize {
        self.document
            .to_toml()
            .ok()
            .and_then(|text| crate::asset_refs::count_in_text(&text, remap).ok())
            .unwrap_or(0)
    }

    /// Переносит путь документа, если переименован его файл или папка с ним.
    pub fn follow_rename(
        &mut self,
        remap: &crate::asset_refs::PathRemap,
        update_references: bool,
    ) -> Result<(), String> {
        self.commit_terrain_stroke();
        if update_references {
            self.terrains.remap_paths(remap)?;
        }
        if let Some(path) = self.path.as_ref()
            && let Some(moved) = remap.map_asset_path(path.as_str())
            && let Ok(moved) = VirtualPath::parse(&moved)
        {
            self.path = Some(moved);
        }
        Ok(())
    }

    /// Переводит ссылки документа и истории на ресурс, который уже переименован на диске.
    ///
    /// `on_disk` — файл документа на диске уже переписан тем же переименованием: тогда сцена,
    /// не имевшая несохранённых правок, остаётся сохранённой.
    pub fn remap_asset_paths(
        &mut self,
        remap: &crate::asset_refs::PathRemap,
        on_disk: bool,
    ) -> Result<bool, String> {
        self.commit_terrain_stroke();
        self.end_continuous_edit();
        let label = self
            .path
            .clone()
            .unwrap_or_else(|| VirtualPath::parse("untitled.rvescene").expect("valid path"));
        let was_dirty = self.dirty;
        let mut document = self.document.clone();
        let mut undo = self.undo.clone();
        let mut redo = self.redo.clone();
        self.commit_terrain_stroke();
        let mut terrains = self.terrains.clone();
        let document_changed = remap_document_paths(&mut document, &label, remap)?;
        let expansion = if document_changed {
            Some(expand_document(
                &document,
                self.path.as_ref(),
                &self.loader,
            )?)
        } else {
            None
        };
        let mut changed = document_changed;
        for entry in undo.iter_mut().chain(redo.iter_mut()) {
            changed |= remap_document_paths(&mut entry.document, &label, remap)?;
            if let Some(edit) = &mut entry.terrain_edit {
                changed |= remap_terrain_edit_paths(edit, remap)?;
            }
        }
        changed |= terrains.remap_paths(remap)?;
        let disk_text = if on_disk {
            self.disk_text
                .as_deref()
                .map(|text| {
                    crate::asset_refs::rewrite_text(text, remap)
                        .map(|rewritten| rewritten.unwrap_or_else(|| text.to_owned()))
                })
                .transpose()?
        } else {
            None
        };
        if disk_text
            .as_ref()
            .zip(self.disk_text.as_ref())
            .is_some_and(|(after, before)| after != before)
        {
            changed = true;
        }
        if !changed {
            return Ok(false);
        }
        self.document = document;
        self.undo = undo;
        self.redo = redo;
        self.terrains = terrains;
        if let Some(expansion) = expansion {
            self.expansion = expansion;
        }
        if let Some(disk_text) = disk_text {
            self.disk_text = Some(disk_text);
        }
        if on_disk && !was_dirty {
            self.dirty = false;
        } else if document_changed {
            self.dirty = true;
        }
        self.revision += 1;
        Ok(true)
    }
}

fn remap_document_paths(
    document: &mut SceneDocument,
    path: &VirtualPath,
    remap: &crate::asset_refs::PathRemap,
) -> Result<bool, String> {
    let text = document.to_toml().map_err(|error| error.to_string())?;
    let Some(rewritten) = crate::asset_refs::rewrite_text(&text, remap)? else {
        return Ok(false);
    };
    *document = parse_document(path, &rewritten).map_err(|error| error.to_string())?;
    Ok(true)
}

fn remap_terrain_edit_paths(
    edit: &mut TerrainEdit,
    remap: &crate::asset_refs::PathRemap,
) -> Result<bool, String> {
    let mut changed = false;
    match edit {
        TerrainEdit::CreateTerrain { entry } => return entry.remap_creation(remap),
        TerrainEdit::SetGenerator { before, after, .. } => {
            changed |= crate::terrain_edit::remap_generator(before, remap);
            changed |= crate::terrain_edit::remap_generator(after, remap);
        }
        TerrainEdit::Generate {
            before_manifest: before,
            after_manifest: after,
            ..
        }
        | TerrainEdit::SetManifest { before, after, .. } => {
            let before_changed = before.clone();
            let after_changed = after.clone();
            changed |= remap_terrain_desc_paths(before, remap);
            changed |= remap_terrain_desc_paths(after, remap);
            changed |= *before != before_changed || *after != after_changed;
        }
        TerrainEdit::RemoveLayer { before, .. } | TerrainEdit::RemoveFoliageType { before, .. } => {
            let before_changed = before.clone();
            changed |= remap_terrain_desc_paths(before, remap);
            changed |= *before != before_changed;
        }
        TerrainEdit::Stroke { .. }
        | TerrainEdit::PagedStroke { .. }
        | TerrainEdit::AddChunk { .. }
        | TerrainEdit::RemoveChunk { .. } => {}
    }
    Ok(changed)
}

fn is_prefab_path(path: &VirtualPath) -> bool {
    std::path::Path::new(path.as_str())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rveprefab"))
}

/// Разбирает файл по расширению: `.rveprefab` — префаб, иначе сцена.
fn parse_document(path: &VirtualPath, contents: &str) -> Result<SceneDocument, SceneError> {
    if is_prefab_path(path) {
        SceneDocument::parse_prefab(path.as_str(), contents)
    } else {
        SceneDocument::parse(path.as_str(), contents)
    }
}

/// Раскрывает документ. Если это префаб с путём `own`, ссылка на этот путь получает сам
/// документ, а не файл с диска: так цикл через несохранённую правку обнаруживается сразу.
fn expand_document(
    document: &SceneDocument,
    own: Option<&VirtualPath>,
    loader: &PrefabLoader,
) -> Result<Expansion, String> {
    expand_document_with(document, own, loader, None)
}

/// Как [`expand_document`]; `skip_overrides` — экземпляр, чьи overrides не применяются.
fn expand_document_with(
    document: &SceneDocument,
    own: Option<&VirtualPath>,
    loader: &PrefabLoader,
    skip_overrides: Option<&str>,
) -> Result<Expansion, String> {
    let own = own.filter(|_| document.is_prefab());
    let mut load = |path: &VirtualPath| match own {
        Some(own) if own == path => Ok(document.clone()),
        _ => loader(path),
    };
    match skip_overrides {
        Some(instance) => engine_scene::expand_without_overrides(document, instance, &mut load),
        None => engine_scene::expand(document, &mut load),
    }
    .map_err(|error| error.to_string())
}

fn file_stem(path: &VirtualPath) -> &str {
    path.as_str()
        .rsplit('/')
        .next()
        .and_then(|file| file.split('.').next())
        .unwrap_or("object")
}

/// Ссылка на переименованный объект: сам id или объект внутри переименованного
/// экземпляра (`old.child` → `new.child`).
fn rename_reference(renamed: &std::collections::HashMap<String, String>, id: String) -> String {
    if let Some(new) = renamed.get(&id) {
        return new.clone();
    }
    if let Some((head, rest)) = id.split_once('.')
        && let Some(new) = renamed.get(head)
    {
        return format!("{new}.{rest}");
    }
    id
}

/// Переносит ссылки на объекты в параметрах скриптов и соединении.
pub(super) fn remap_object_refs(object: &mut SceneObject, mut remap: impl FnMut(&str) -> String) {
    fn remap_params(
        params: &mut BTreeMap<String, ParamValue>,
        remap: &mut impl FnMut(&str) -> String,
    ) {
        fn visit(value: &mut ParamValue, remap: &mut impl FnMut(&str) -> String) {
            match value {
                ParamValue::Object(id) if !id.is_empty() => *id = remap(id),
                ParamValue::Array(values) => {
                    for value in values {
                        visit(value, remap);
                    }
                }
                _ => {}
            }
        }
        for value in params.values_mut() {
            visit(value, remap);
        }
    }
    remap_character_refs(
        object.player_controller.as_deref_mut(),
        object.npc_controller.as_deref_mut(),
        &mut remap,
    );
    remap_joint(&mut object.joint, &mut remap);
    for script in &mut object.lite_scripts {
        remap_params(&mut script.params, &mut remap);
    }
    for script in &mut object.heavy_scripts {
        remap_params(&mut script.params, &mut remap);
    }
}

pub(super) fn remap_document_refs(
    document: &mut SceneDocument,
    mut remap: impl FnMut(&str) -> String,
) {
    for object in &mut document.objects {
        remap_object_refs(object, &mut remap);
    }
    for instance in &mut document.instances {
        remap_instance_refs(instance, &mut remap);
    }
}

fn remap_instance_refs(instance: &mut PrefabInstance, mut remap: impl FnMut(&str) -> String) {
    for change in &mut instance.overrides {
        remap_character_refs(
            change.player_controller.as_deref_mut(),
            change.npc_controller.as_deref_mut(),
            &mut remap,
        );
        remap_joint(&mut change.joint, &mut remap);
        for params in &mut change.lite_params {
            for value in params.params.values_mut() {
                remap_param_value(value, &mut remap);
            }
        }
        for params in &mut change.heavy_params {
            for value in params.params.values_mut() {
                remap_param_value(value, &mut remap);
            }
        }
    }
}

fn remap_character_refs(
    player: Option<&mut engine_scene::PlayerControllerComponent>,
    npc: Option<&mut engine_scene::NpcControllerComponent>,
    mut remap: impl FnMut(&str) -> String,
) {
    if let Some(player) = player {
        player.camera = remap(&player.camera);
        if let Some(id) = &mut player.profile.model {
            *id = remap(id);
        }
    }
    if let Some(id) = npc.and_then(|npc| npc.profile.model.as_mut()) {
        *id = remap(id);
    }
}

fn remap_joint(joint: &mut Option<JointComponent>, remap: &mut impl FnMut(&str) -> String) {
    if let Some(connected) = joint.as_mut().and_then(|joint| joint.connected.as_mut()) {
        *connected = remap(connected);
    }
}

/// Удаляет соединения с объектами, для которых `gone` верно, и такие же overrides экземпляров.
fn detach_joints(document: &mut SceneDocument, gone: impl Fn(&str) -> bool) {
    let detach = |joint: &mut Option<JointComponent>| {
        if joint
            .as_ref()
            .and_then(|joint| joint.connected.as_deref())
            .is_some_and(&gone)
        {
            *joint = None;
        }
    };
    for object in &mut document.objects {
        detach(&mut object.joint);
    }
    for instance in &mut document.instances {
        for change in &mut instance.overrides {
            detach(&mut change.joint);
        }
        instance
            .overrides
            .retain(|change| !prefabs::is_empty(change));
    }
}

fn remap_param_value(value: &mut ParamValue, remap: &mut impl FnMut(&str) -> String) {
    match value {
        ParamValue::Object(id) if !id.is_empty() => *id = remap(id),
        ParamValue::Array(values) => {
            for value in values {
                remap_param_value(value, remap);
            }
        }
        _ => {}
    }
}

/// Светлая настройка по умолчанию для нового directional light.
pub fn default_light() -> DirectionalLightComponent {
    DirectionalLightComponent {
        color: [1.0; 3],
        ambient: [0.18, 0.18, 0.2],
        shadows: true,
        shadow_distance: 20.0,
        shadow_cascades: 4,
    }
}

/// Ключ JSON, по которому редактор узнаёт свои объекты в буфере обмена ОС.
const CLIPBOARD_KEY: &str = "rve_editor_objects";

/// Текст буфера обмена с объектами, например из `EditorScene::subtrees`.
pub fn objects_to_clipboard(objects: &[SceneObject]) -> Result<String, String> {
    serde_json::to_string_pretty(&serde_json::json!({ CLIPBOARD_KEY: objects }))
        .map_err(|error| error.to_string())
}

/// Объекты из буфера обмена; `None` — в буфере не объекты редактора.
pub fn objects_from_clipboard(text: &str) -> Option<Result<Vec<SceneObject>, String>> {
    let mut value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let objects = value.get_mut(CLIPBOARD_KEY)?.take();
    Some(
        serde_json::from_value(objects)
            .map_err(|error| format!("объекты в буфере обмена повреждены: {error}")),
    )
}

pub fn default_decal(material: VirtualPath) -> engine_scene::DecalComponent {
    engine_scene::DecalComponent {
        size: [1.0; 3],
        material,
        order: 0,
        layer_mask: u32::MAX,
    }
}

/// Spot-свет нового проектора: предметы в луче отбрасывают тени.
fn projector_light() -> SpotLightComponent {
    SpotLightComponent {
        shadows: true,
        ..SpotLightComponent::default()
    }
}

pub fn default_probe() -> engine_scene::ReflectionProbeComponent {
    engine_scene::ReflectionProbeComponent::Box {
        size: [4.; 3],
        blend_distance: 0.,
    }
}

fn write_camera(
    document: &mut SceneDocument,
    camera_id: String,
    origin: Option<ObjectOrigin>,
    camera: CameraComponent,
) -> Result<(), String> {
    if let Some(origin) = origin {
        if let Some(settings) = &camera.settings {
            ensure_asset(document, settings);
        }
        let instance = document
            .instances
            .iter_mut()
            .find(|instance| instance.id == origin.instance)
            .ok_or_else(|| format!("экземпляр {:?} не найден", origin.instance))?;
        if let Some(change) = instance
            .overrides
            .iter_mut()
            .find(|change| change.target == origin.target)
        {
            change.camera = Some(camera);
        } else {
            instance.overrides.push(PrefabOverride {
                target: origin.target,
                camera: Some(camera),
                ..PrefabOverride::default()
            });
        }
    } else {
        find_object_mut(document, &camera_id)?.camera = Some(camera);
    }
    Ok(())
}

/// Камера нового объекта или компонента.
pub fn default_camera() -> CameraComponent {
    CameraComponent::default()
}

/// Процедурное окружение по умолчанию для нового компонента.
pub fn default_environment() -> EnvironmentComponent {
    EnvironmentComponent {
        hdr: None,
        procedural: Some(ProceduralSkyComponent {
            zenith_color: [0.18, 0.32, 0.58],
            horizon_color: [0.68, 0.74, 0.82],
            ground_color: [0.12, 0.11, 0.10],
            sun_size_deg: 1.0,
            sun_intensity: 1.0,
        }),
        intensity: 1.0,
        skybox: true,
    }
}

/// Материалы ленты сплайна и следа.
fn ribbon_materials<'a>(
    mesh: &'a Option<engine_scene::SplineMeshComponent>,
    trail: &'a Option<engine_scene::TrailRendererComponent>,
) -> impl Iterator<Item = &'a VirtualPath> {
    let mesh = mesh.as_ref().and_then(|mesh| mesh.material.as_ref());
    let trail = trail.as_ref().and_then(|trail| trail.material.as_ref());
    mesh.into_iter().chain(trail)
}

/// Добавляет в список ресурсов сцены все пути, на которые ссылаются компоненты объекта.
fn register_object_assets(
    document: &mut SceneDocument,
    object: &SceneObject,
) -> Result<(), String> {
    if let Some(decal) = &object.decal {
        ensure_asset(document, &decal.material);
    }
    if let Some(terrain) = &object.terrain {
        ensure_asset(document, &terrain.terrain);
        if let Some(material) = &terrain.physics_material {
            ensure_asset(document, material);
        }
    }
    if let Some(mesh) = &object.mesh_renderer {
        ensure_asset(document, &mesh.model);
        for path in mesh.materials.iter().flatten() {
            ensure_asset(document, path);
        }
        let material = mesh.material.as_ref();
        for path in [
            mesh.texture.as_ref(),
            material.and_then(|material| material.metallic_roughness_texture.as_ref()),
            material.and_then(|material| material.normal_texture.as_ref()),
            material.and_then(|material| material.emissive_texture.as_ref()),
            material.and_then(|material| material.occlusion_texture.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            ensure_asset(document, path);
        }
    }
    if let Some(group) = &object.lod_group {
        for level in &group.levels {
            let model = parse_lod_path(&object.id, &level.model, "lod_group.levels.model")?;
            ensure_asset(document, &model);
            if let Some(texture) = &level.texture {
                let texture = parse_lod_path(&object.id, texture, "lod_group.levels.texture")?;
                ensure_asset(document, &texture);
            }
        }
    }
    if let Some(audio) = &object.audio_source {
        ensure_asset(document, &audio.clip);
    }
    if let Some(zone) = &object.audio_zone {
        if let Some(loop_clip) = &zone.loop_clip {
            ensure_asset(document, loop_clip);
        }
        for rule in &zone.rules {
            ensure_asset(document, &rule.event);
        }
    }
    if let Some(path) = object
        .acoustic_shape
        .as_ref()
        .and_then(|shape| shape.material.as_ref())
    {
        ensure_asset(document, path);
    }
    if let Some(animator) = &object.animator {
        for clip in &animator.clips {
            ensure_asset(document, clip);
        }
    }
    if let Some(texture) = object
        .particle_emitter
        .as_ref()
        .and_then(|emitter| emitter.texture.as_ref())
    {
        ensure_asset(document, texture);
    }
    if let Some(file) = object
        .projector
        .as_ref()
        .and_then(|projector| projector.file())
    {
        ensure_asset(document, file);
    }
    for material in ribbon_materials(&object.spline_mesh, &object.trail_renderer) {
        ensure_asset(document, material);
    }
    for script in &object.lite_scripts {
        ensure_asset(document, &script.path);
    }
    if let Some(settings) = object
        .camera
        .as_ref()
        .and_then(|camera| camera.settings.as_ref())
    {
        ensure_asset(document, settings);
    }
    if let Some(hdr) = object
        .environment
        .as_ref()
        .and_then(|environment| environment.hdr.as_ref())
    {
        ensure_asset(document, hdr);
    }
    if let Some(canvas) = &object.ui_canvas {
        ensure_asset(document, &canvas.document);
    }
    Ok(())
}

fn is_empty_material(material: &MaterialOverride) -> bool {
    material.base_color.is_none()
        && material.metallic.is_none()
        && material.roughness.is_none()
        && material.wetness.is_none()
        && material.ripple_strength.is_none()
        && material.emissive.is_none()
        && material.opacity.is_none()
        && material.alpha_mode.is_none()
        && material.alpha_cutoff.is_none()
        && material.metallic_roughness_texture.is_none()
        && material.normal_texture.is_none()
        && material.emissive_texture.is_none()
        && material.occlusion_texture.is_none()
        && material.normal_scale.is_none()
        && material.occlusion_strength.is_none()
}

/// Окончание имени временного файла [`write_atomic`]; наблюдатель Assets пропускает такие файлы.
pub(crate) const ATOMIC_TEMP_SUFFIX: &str = ".rve-tmp";

/// Заменяет файл целиком через временный файл рядом с ним. При ошибке прежнее содержимое
/// остаётся на месте, а временный файл удаляется.
pub fn write_atomic(file: &Path, contents: &[u8]) -> Result<(), String> {
    write_atomic_with(file, |output| {
        std::io::Write::write_all(output, contents)
            .map_err(|error| format!("{}: {error}", file.display()))
    })
}

/// Пишет файл частями рядом с `file` и заменяет его только после успеха `write`.
pub fn write_atomic_with<T>(
    file: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<T, String>,
) -> Result<T, String> {
    let describe = |error: std::io::Error| format!("{}: {error}", file.display());
    let name = file
        .file_name()
        .ok_or_else(|| format!("{}: нет имени файла", file.display()))?;
    let mut temporary_name = name.to_owned();
    temporary_name.push(ATOMIC_TEMP_SUFFIX);
    let temporary = file.with_file_name(temporary_name);
    // Остаток прерванной записи или ссылка на этом месте не должны получить новое содержимое.
    let _ = fs::remove_file(&temporary);
    let mut output = fs::File::create_new(&temporary).map_err(describe)?;
    let written = write(&mut output);
    drop(output);
    let result = written.and_then(|value| {
        fs::rename(&temporary, file).map_err(describe)?;
        Ok(value)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn find_object_mut<'a>(
    document: &'a mut SceneDocument,
    id: &str,
) -> Result<&'a mut SceneObject, String> {
    document
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .ok_or_else(|| format!("объект {id:?} не найден"))
}

fn find_object<'a>(document: &'a SceneDocument, id: &str) -> Result<&'a SceneObject, String> {
    document
        .objects
        .iter()
        .find(|object| object.id == id)
        .ok_or_else(|| format!("объект {id:?} не найден"))
}

fn ensure_param_assets(document: &mut SceneDocument, params: impl IntoIterator<Item = ParamValue>) {
    fn collect(value: &ParamValue, paths: &mut Vec<VirtualPath>) {
        match value {
            ParamValue::Asset(path) => paths.push(path.clone()),
            ParamValue::Array(values) => {
                for value in values {
                    collect(value, paths);
                }
            }
            _ => {}
        }
    }
    let mut paths = Vec::new();
    for value in params {
        collect(&value, &mut paths);
    }
    for path in paths {
        ensure_asset(document, &path);
    }
}

fn ensure_asset(document: &mut SceneDocument, path: &VirtualPath) {
    if !document.assets.iter().any(|asset| &asset.path == path) {
        document.assets.push(SceneAsset {
            path: path.clone(),
            auto_character: false,
            archive: None,
            max_instances: None,
        });
    }
}

fn require_prefab_path(path: &VirtualPath) -> Result<(), String> {
    if is_prefab_path(path) {
        Ok(())
    } else {
        Err(format!("/{}: ожидается ресурс .rveprefab", path.as_str()))
    }
}

fn scene_asset_index(document: &SceneDocument, path: &VirtualPath) -> Result<usize, String> {
    document
        .assets
        .iter()
        .position(|asset| &asset.path == path)
        .ok_or_else(|| format!("/{} нет в ресурсах сцены", path.as_str()))
}

fn parse_lod_path(id: &str, value: &str, field: &str) -> Result<VirtualPath, String> {
    VirtualPath::parse(value).map_err(|_| {
        let path = value.strip_prefix('/').unwrap_or(value);
        format!("объект {id:?}: {field} /{path}: некорректный virtual path")
    })
}

/// Идентификаторы объекта и всех его потомков.
fn subtree_ids(document: &SceneDocument, id: &str) -> Result<HashSet<String>, String> {
    if !document.objects.iter().any(|object| object.id == id) {
        return Err(format!("объект {id:?} не найден"));
    }
    let mut ids = HashSet::from([id.to_owned()]);
    loop {
        let before = ids.len();
        for object in &document.objects {
            if object.parent.as_ref().is_some_and(|p| ids.contains(p)) {
                ids.insert(object.id.clone());
            }
        }
        if ids.len() == before {
            return Ok(ids);
        }
    }
}

/// Подбирает свободный идентификатор вида `[A-Za-z0-9_-]{1,64}` на основе `base`.
fn unique_id(document: &SceneDocument, base: &str, reserved: &HashSet<String>) -> String {
    let mut sanitized = base
        .chars()
        .map(|symbol| {
            if symbol.is_ascii_alphanumeric() || symbol == '_' || symbol == '-' {
                symbol
            } else {
                '-'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        sanitized.push_str("object");
    }
    let taken = |candidate: &str| {
        reserved.contains(candidate)
            || document.objects.iter().any(|object| object.id == candidate)
            || document
                .instances
                .iter()
                .any(|instance| instance.id == candidate)
    };
    sanitized.truncate(MAX_ID_LENGTH);
    if !taken(&sanitized) {
        return sanitized;
    }
    for number in 1_u32.. {
        let suffix = format!("-{number}");
        let stem = &sanitized[..sanitized.len().min(MAX_ID_LENGTH - suffix.len())];
        let candidate = format!("{stem}{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!("u32 суффиксов больше, чем объектов в сцене")
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::{LodLevel, ScenePosition, WorldPosition};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn scene() -> EditorScene {
        EditorScene::new_untitled().unwrap()
    }

    fn file_names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn interrupted_atomic_write_keeps_the_previous_file_and_no_temporary_file() {
        let directory = TempDir::new();
        let file = directory.0.join("asset.rveui");
        write_atomic(&file, b"old").unwrap();

        let error = write_atomic_with(&file, |output| {
            std::io::Write::write_all(output, b"ne").map_err(|error| error.to_string())?;
            Err::<(), _>("disk full".to_owned())
        })
        .unwrap_err();
        assert!(error.contains("disk full"), "{error}");
        assert_eq!(fs::read(&file).unwrap(), b"old");
        assert_eq!(file_names(&directory.0), ["asset.rveui"]);

        // Остаток прежнего аварийного завершения не мешает следующей записи.
        fs::write(directory.0.join("asset.rveui.rve-tmp"), "partial").unwrap();
        write_atomic(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert_eq!(file_names(&directory.0), ["asset.rveui"]);
    }

    #[test]
    fn failed_atomic_replace_removes_the_temporary_file() {
        let directory = TempDir::new();
        let target = directory.0.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "user").unwrap();
        assert!(write_atomic(&target, b"new").is_err());
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"user");
        assert_eq!(file_names(&directory.0), ["target"]);
    }

    #[test]
    fn static_flag_follows_the_ancestor_rule_in_one_undoable_edit() {
        let mut scene = scene();
        let base = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene.create_object(&NewObject::Empty, None).unwrap();
        let leaf = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.set_parent(&child, Some(&base)).unwrap();
        scene.set_parent(&leaf, Some(&child)).unwrap();
        let is_static = |scene: &EditorScene, id: &str| scene.object(id).unwrap().is_static;

        let error = scene.set_static(&child, true, false).unwrap_err();
        assert!(error.contains("должен быть статическим"), "{error}");
        assert!(!is_static(&scene, &child));

        scene.set_static(&base, true, false).unwrap();
        assert!(is_static(&scene, &base) && !is_static(&scene, &child));
        scene.set_static(&base, true, true).unwrap();
        assert!(is_static(&scene, &child) && is_static(&scene, &leaf));

        scene.set_static(&base, false, false).unwrap();
        assert!(
            [&base, &child, &leaf]
                .iter()
                .all(|id| !is_static(&scene, id))
        );
        assert!(scene.undo());
        assert!(
            [&base, &child, &leaf]
                .iter()
                .all(|id| is_static(&scene, id))
        );
    }

    #[test]
    fn saving_switches_position_fields_and_keeps_the_rest_of_the_file() {
        let dir =
            std::env::temp_dir().join(format!("rve-editor-precise-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("far.rvescene");
        let far = ScenePosition::from(WorldPosition::from_meters([600.1, 0.0, 0.0]).unwrap());
        for (start, field) in [
            (
                "# старая сцена\n[[objects]]\nid = \"camera\"\n[objects.camera]\n\n[[objects]]\nid = \"far\" # объект\n[objects.transform]\nposition = [600.1, 0.0, 0.0]\nrotation = [0.0, 45.0, 0.0] # угол\n",
                "position = [600.1, 0.0, 0.0]\n",
            ),
            (
                "# старая сцена\n[[objects]]\nid = \"camera\"\n[objects.camera]\n\n[[objects]]\nid = \"far\" # объект\ntransform = { position = [600.1, 0.0, 0.0], rotation = [0.0, 45.0, 0.0], scale = [1.0, 1.0, 1.0] } # угол\n",
                "position = [600.1, 0.0, 0.0]",
            ),
        ] {
            let virtual_path = path("far.rvescene");
            std::fs::write(&file, start).unwrap();
            let mut scene = EditorScene::parse(virtual_path.clone(), start, no_prefabs()).unwrap();
            scene.disk_text = Some(start.to_owned());
            let original = scene.object("far").unwrap().transform;
            assert!(!original.position.needs_parts());
            scene.save(&file, virtual_path.clone()).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), start);

            // Из position в position_parts.
            let precise = SceneTransform {
                position: far,
                ..original
            };
            scene.set_transform("far", precise, None).unwrap();
            for _ in 0..3 {
                scene.save(&file, virtual_path.clone()).unwrap();
                let text = std::fs::read_to_string(&file).unwrap();
                assert!(text.contains("position_parts"), "{text}");
                assert!(!text.contains(field), "{text}");
                for kept in ["# старая сцена", "# объект", "rotation = [0.0, 45.0, 0.0]"]
                {
                    assert!(text.contains(kept), "{kept}: {text}");
                }
                scene = EditorScene::parse(virtual_path.clone(), &text, no_prefabs()).unwrap();
                scene.disk_text = Some(text);
                assert_eq!(scene.object("far").unwrap().transform, precise);
            }

            // И обратно; неудачная запись не трогает ни файл, ни правку.
            scene.set_transform("far", original, None).unwrap();
            let saved = std::fs::read_to_string(&file).unwrap();
            assert!(
                scene
                    .save(&dir.join("missing/far.rvescene"), virtual_path.clone())
                    .is_err()
            );
            assert!(scene.is_dirty());
            assert_eq!(scene.object("far").unwrap().transform, original);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
            scene.save(&file, virtual_path.clone()).unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(!text.contains("position_parts"), "{text}");
            assert!(text.contains("# старая сцена"), "{text}");
            let reopened = EditorScene::parse(virtual_path, &text, no_prefabs()).unwrap();
            assert_eq!(reopened.object("far").unwrap().transform, original);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ui_canvas_component_is_undoable_and_registers_its_document() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let canvas = engine_scene::UiCanvasComponent {
            document: path("ui/hud.rveui"),
            visible: false,
            layer: Some(4),
        };
        scene
            .set_component(&id, Component::UiCanvas(canvas.clone()))
            .unwrap();
        assert_eq!(scene.object(&id).unwrap().ui_canvas, Some(canvas.clone()));
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == canvas.document)
        );
        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().ui_canvas.is_none());
        assert!(scene.redo());
        assert_eq!(scene.object(&id).unwrap().ui_canvas, Some(canvas));
    }

    fn path(value: &str) -> VirtualPath {
        VirtualPath::parse(value).unwrap()
    }

    fn position(scene: &EditorScene, id: &str) -> [f32; 3] {
        scene.object(id).unwrap().transform.position.to_array()
    }

    fn moved(x: f32) -> SceneTransform {
        SceneTransform {
            position: [x, 0.0, 0.0].into(),
            ..SceneTransform::default()
        }
    }

    #[test]
    fn new_scene_is_valid_and_clean() {
        let scene = scene();
        assert!(!scene.is_dirty());
        assert_eq!(scene.document().objects.len(), 2);
        assert!(!scene.can_undo());
    }

    #[test]
    fn created_objects_get_unique_ids_and_become_selected() {
        let mut scene = scene();
        let first = scene.create_object(&NewObject::Empty, None).unwrap();
        let second = scene.create_object(&NewObject::Empty, None).unwrap();
        assert_ne!(first, second);
        assert_eq!(scene.selection(), Some(second.as_str()));
        assert!(scene.is_dirty());
    }

    #[test]
    fn environment_object_is_valid_and_scene_allows_only_one() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Environment, None).unwrap();
        let environment = scene.object(&id).unwrap().environment.as_ref().unwrap();
        assert!(environment.hdr.is_none());
        assert!(environment.procedural.is_some());
        assert!(environment.skybox);
        assert!(scene.document().validate().is_ok());
        assert!(scene.create_object(&NewObject::Environment, None).is_err());
        assert_eq!(
            scene
                .view()
                .objects
                .iter()
                .filter(|object| object.environment.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn mesh_object_registers_its_model_as_an_asset_once() {
        let mut scene = scene();
        let model = path("/models/My Cube.v2.fbx");
        let first = scene
            .create_object(
                &NewObject::Mesh(model.clone(), [1.0, 0.0, 2.0].into()),
                None,
            )
            .unwrap();
        assert_eq!(
            scene.object(&first).unwrap().transform.position,
            [1.0, 0.0, 2.0]
        );
        scene
            .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
            .unwrap();
        assert_eq!(first, "My-Cube");
        assert_eq!(scene.document().assets.len(), 1);
    }

    #[test]
    fn invalid_edit_is_rolled_back_with_a_message() {
        let mut scene = scene();
        let revision = scene.revision();
        let error = scene
            .create_object(&NewObject::DirectionalLight, None)
            .unwrap_err();
        assert!(error.contains("directional_light"));
        assert_eq!(scene.document().objects.len(), 2);
        assert_eq!(scene.revision(), revision);
        assert!(!scene.can_undo());
        assert!(!scene.is_dirty());
    }

    #[test]
    fn the_only_camera_cannot_be_deleted() {
        let mut scene = scene();
        assert!(scene.delete_object("camera").is_err());
        assert!(scene.object("camera").is_some());
    }

    #[test]
    fn second_directional_light_is_rejected() {
        let mut scene = scene();
        assert!(
            scene
                .create_object(&NewObject::DirectionalLight, None)
                .is_err()
        );
    }

    #[test]
    fn delete_removes_descendants_and_clears_selection() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        scene.select(Some(&child));
        scene.delete_object(&parent).unwrap();
        assert!(scene.object(&parent).is_none());
        assert!(scene.object(&child).is_none());
        assert_eq!(scene.selection(), None);
    }

    #[test]
    fn duplicate_copies_subtree_with_remapped_parents() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        let copy = scene.duplicate_object(&parent).unwrap();
        let copied_child = scene
            .document()
            .objects
            .iter()
            .find(|object| object.parent.as_deref() == Some(copy.as_str()))
            .unwrap();
        assert_ne!(copied_child.id, child);
        assert_eq!(scene.object(&child).unwrap().parent.as_ref(), Some(&parent));
    }

    #[test]
    fn decal_history_groups_size_edits_and_reset_keeps_the_material() {
        let mut scene = scene();
        let path_a = path("/materials/a.rvemat");
        let id = scene
            .create_object(&NewObject::Decal(path_a.clone()), None)
            .unwrap();
        assert!(scene.undo());
        assert!(scene.document().assets.is_empty());
        assert!(scene.redo());
        for size in [2., 3.] {
            scene
                .edit_object(&id, Some("decal_size"), |o| {
                    o.decal.as_mut().unwrap().size = [size; 3];
                    Ok(())
                })
                .unwrap();
        }
        scene.end_continuous_edit();
        assert!(scene.undo());
        assert_eq!(
            scene.object(&id).unwrap().decal,
            Some(default_decal(path_a))
        );
        assert!(scene.redo());
        let mut value = scene.object(&id).unwrap().decal.clone().unwrap();
        assert_eq!(value.size, [3.; 3]);
        value.size[0] = 0.;
        assert!(scene.set_component(&id, Component::Decal(value)).is_err());
        let mut edited = default_decal(path("/materials/b.rvemat"));
        edited.order = -5;
        edited.layer_mask = 0;
        scene
            .set_component(&id, Component::Decal(edited.clone()))
            .unwrap();
        let reset = Component::reset(scene.object(&id).unwrap(), ComponentKind::Decal).unwrap();
        scene.set_component(&id, reset).unwrap();
        assert_eq!(
            scene.object(&id).unwrap().decal,
            Some(default_decal(edited.material.clone()))
        );
        assert!(scene.undo());
        scene
            .edit_object(&id, None, |o| {
                o.decal = None;
                Ok(())
            })
            .unwrap();
        assert!(scene.undo());
        assert_eq!(scene.object(&id).unwrap().decal, Some(edited));
        assert!(scene.redo());
        assert!(scene.object(&id).unwrap().decal.is_none());
    }

    #[test]
    fn reflection_probe_edits_validate_and_follow_history() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::ReflectionProbe, None)
            .unwrap();
        let sphere = |radius| {
            Component::ReflectionProbe(engine_scene::ReflectionProbeComponent::Sphere {
                radius,
                blend_distance: 0.5,
            })
        };
        assert!(scene.set_component(&id, sphere(-1.)).is_err());
        scene.set_component(&id, sphere(2.)).unwrap();
        assert!(scene.undo());
        assert_eq!(
            scene.object(&id).unwrap().reflection_probe,
            Some(default_probe())
        );
        assert!(scene.redo());
        scene
            .edit_object(&id, None, |object| {
                object.reflection_probe = None;
                Ok(())
            })
            .unwrap();
        assert!(scene.object(&id).unwrap().reflection_probe.is_none());
        assert!(scene.undo());
        assert!(matches!(
            scene.object(&id).unwrap().reflection_probe,
            Some(engine_scene::ReflectionProbeComponent::Sphere { .. })
        ));
    }

    #[test]
    fn cameras_can_be_added_and_duplicated_but_the_light_cannot() {
        let mut scene = scene();
        let created = scene.create_object(&NewObject::Camera, None).unwrap();
        let copy = scene.duplicate_object("camera").unwrap();
        for id in [created, copy] {
            assert!(scene.object(&id).unwrap().camera.is_some());
        }
        assert_eq!(
            scene
                .document()
                .objects
                .iter()
                .filter(|object| object.camera.as_ref().is_some_and(|camera| camera.active))
                .count(),
            1
        );
        scene.document().validate().unwrap();
        assert!(scene.duplicate_object("sun").is_err());
    }

    #[test]
    fn removing_the_active_camera_selects_a_remaining_camera() {
        let mut scene = scene();
        let second = scene.create_object(&NewObject::Camera, None).unwrap();
        scene.remove_camera("camera").unwrap();
        assert!(
            scene
                .object(&second)
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        scene.document().validate().unwrap();
        assert!(scene.remove_camera(&second).is_err());
    }

    #[test]
    fn camera_activation_switches_atomically_and_one_camera_can_be_implicit() {
        let mut editor_scene = scene();
        let second = editor_scene
            .create_object(&NewObject::Camera, None)
            .unwrap();
        editor_scene.set_camera_active(&second, true).unwrap();
        assert!(
            !editor_scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        assert!(
            editor_scene
                .object(&second)
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        editor_scene.set_camera_active(&second, false).unwrap();
        assert!(
            editor_scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        assert!(
            !editor_scene
                .object(&second)
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        editor_scene.document().validate().unwrap();

        let mut single = scene();
        single.set_camera_active("camera", false).unwrap();
        assert!(
            !single
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        single.document().validate().unwrap();
    }

    #[test]
    fn id_change_updates_children_selection_and_rejects_bad_values() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        scene.select(Some(&parent));
        scene.change_id(&parent, "renamed").unwrap();
        assert_eq!(
            scene.object(&child).unwrap().parent.as_deref(),
            Some("renamed")
        );
        assert_eq!(scene.selection(), Some("renamed"));
        assert!(scene.change_id("renamed", "bad id!").is_err());
        assert!(scene.change_id("renamed", "camera").is_err());
        assert!(scene.object("renamed").is_some());
    }

    #[test]
    fn reparenting_into_own_subtree_is_rejected() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        assert!(scene.set_parent(&parent, Some(&child)).is_err());
        assert!(scene.set_parent(&parent, Some(&parent)).is_err());
        assert_eq!(scene.object(&parent).unwrap().parent, None);
        scene.set_parent(&child, None).unwrap();
        assert_eq!(scene.object(&child).unwrap().parent, None);
    }

    #[test]
    fn component_edit_with_invalid_values_is_rolled_back() {
        let mut scene = scene();
        let second = scene.create_object(&NewObject::Camera, None).unwrap();
        let result = scene.edit_object("camera", None, |object| {
            object.camera.as_mut().unwrap().active = false;
            Ok(())
        });
        assert!(result.is_err());
        assert!(
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
        assert!(
            !scene
                .object(&second)
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .active
        );
    }

    #[test]
    fn assigning_assets_registers_paths_and_rejects_wrong_extensions() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene
            .set_mesh(&id, path("/m.fbx"), Some(path("/t.png")))
            .unwrap();
        scene.add_lite_script(&id, path("/s.lua")).unwrap();
        assert_eq!(scene.document().assets.len(), 3);
        assert!(scene.set_mesh(&id, path("/t.png"), None).is_err());
        assert!(scene.add_lite_script(&id, path("/m.fbx")).is_err());
    }

    #[test]
    fn material_slots_register_assets_and_undo_as_one_edit() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.set_mesh(&id, path("/mesh.fbx"), None).unwrap();
        let slots = vec![Some(path("/materials/metal.rvemat")), None];
        scene.set_mesh_materials(&id, slots.clone()).unwrap();
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .mesh_renderer
                .as_ref()
                .unwrap()
                .materials,
            slots
        );
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == path("/materials/metal.rvemat"))
        );
        assert!(
            scene
                .set_mesh_materials(&id, vec![Some(path("/bad.png"))])
                .is_err()
        );
        assert!(scene.undo());
        assert!(
            scene
                .object(&id)
                .unwrap()
                .mesh_renderer
                .as_ref()
                .unwrap()
                .materials
                .is_empty()
        );
        assert!(
            !scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == path("/materials/metal.rvemat"))
        );
    }

    #[test]
    fn camera_cursor_flags_are_written_to_the_document_and_undoable() {
        let mut scene = scene();
        let cursor = CameraCursor {
            hide_on_start: true,
            lock_on_start: true,
        };
        scene.set_camera_cursor("camera", cursor).unwrap();
        let stored = |scene: &EditorScene| {
            scene
                .document()
                .objects
                .iter()
                .find(|object| object.id == "camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .cursor
        };
        assert_eq!(stored(&scene), cursor);
        assert!(scene.undo());
        assert_eq!(stored(&scene), CameraCursor::default());
        assert!(scene.redo());
        assert_eq!(stored(&scene), cursor);
        assert!(scene.set_camera_cursor("missing", cursor).is_err());
    }

    #[test]
    fn assigning_camera_settings_registers_a_valid_asset_path() {
        let mut scene = scene();
        let settings = path("/cameras/main.camerasettings");
        scene
            .set_camera_settings("camera", Some(settings.clone()))
            .unwrap();
        assert_eq!(
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .settings,
            Some(settings.clone())
        );
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == settings)
        );
        assert!(
            scene
                .set_camera_settings("camera", Some(path("/cameras/main.toml")))
                .is_err()
        );
    }

    #[test]
    fn screen_shaders_are_validated_registered_and_undoable() {
        let mut scene = scene();
        let shader = |name: &str| engine_scene::ScreenShaderRef {
            shader: path(name),
            stage: engine_scene::ScreenShaderStage::AfterPost,
            enabled: true,
            params: vec![0.5],
        };
        let camera_shaders = |scene: &EditorScene| {
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .screen_shaders
                .clone()
        };
        assert!(
            scene
                .set_camera_screen_shaders("camera", vec![shader("/fx/vhs.glsl"); 5], None)
                .is_err(),
            "больше четырёх шейдеров отклоняется"
        );
        assert!(
            scene
                .set_camera_screen_shaders("camera", vec![shader("/fx/look.postprocess")], None)
                .is_err(),
            "ожидается .glsl"
        );
        scene
            .set_camera_screen_shaders("camera", vec![shader("/fx/vhs.glsl")], None)
            .unwrap();
        assert_eq!(camera_shaders(&scene), vec![shader("/fx/vhs.glsl")]);
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == path("/fx/vhs.glsl"))
        );
        assert!(scene.undo());
        assert!(camera_shaders(&scene).is_empty());
    }

    #[test]
    fn screen_shader_param_edits_with_one_key_are_one_undo_step() {
        let mut scene = scene();
        let key = "screen-shader-camera-0-p1";
        let with_param = |value: f32| {
            vec![engine_scene::ScreenShaderRef {
                shader: path("/fx/vhs.glsl"),
                stage: engine_scene::ScreenShaderStage::AfterPost,
                enabled: true,
                params: vec![0.0, value],
            }]
        };
        let second_param = |scene: &EditorScene| {
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .screen_shaders
                .first()
                .map(|shader| shader.params[1])
        };
        scene
            .set_camera_screen_shaders("camera", with_param(0.1), None)
            .unwrap();
        for value in [0.2, 0.3, 0.4] {
            scene
                .set_camera_screen_shaders("camera", with_param(value), Some(key))
                .unwrap();
        }
        assert_eq!(second_param(&scene), Some(0.4));
        assert!(scene.undo());
        assert_eq!(
            second_param(&scene),
            Some(0.1),
            "все шаги перетаскивания откатываются одним undo"
        );
        assert!(scene.undo());
        assert_eq!(
            second_param(&scene),
            None,
            "добавление шейдера — отдельный шаг"
        );
    }

    #[test]
    fn assigning_post_process_registers_asset_and_supports_undo() {
        let mut scene = scene();
        let post = path("/cameras/look.postprocess");
        scene
            .set_camera_post_process("camera", Some(post.clone()))
            .unwrap();
        assert_eq!(
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .post_process,
            Some(post.clone())
        );
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == post)
        );
        assert!(
            scene
                .set_camera_post_process("camera", Some(path("/cameras/look.toml")))
                .is_err()
        );
        assert!(scene.undo());
        assert_eq!(
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .post_process,
            None
        );
        assert!(scene.redo());
        assert!(
            scene
                .object("camera")
                .unwrap()
                .camera
                .as_ref()
                .unwrap()
                .post_process
                .is_some()
        );
    }

    #[test]
    fn assigning_collider_material_registers_asset_and_inline_clears_it() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene
            .set_component(&id, Component::Collider(ColliderComponent::default()))
            .unwrap();
        let material = path("/materials/ice.rvephysmat");
        scene
            .set_collider_material(&id, Some(material.clone()))
            .unwrap();
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .collider
                .as_ref()
                .unwrap()
                .material,
            Some(material.clone())
        );
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == material)
        );
        assert!(
            scene
                .set_collider_material(&id, Some(path("/materials/ice.toml")))
                .is_err()
        );
        scene.set_collider_material(&id, None).unwrap();
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .collider
                .as_ref()
                .unwrap()
                .material,
            None
        );
    }

    #[test]
    fn lod_group_registers_assets_and_supports_undo_redo() {
        let mut scene = scene();
        let id = scene
            .create_object(
                &NewObject::Mesh(path("/models/base.fbx"), [0.0; 3].into()),
                None,
            )
            .unwrap();
        let group = LodGroup {
            levels: vec![LodLevel {
                model: "/models/lod.fbx".to_owned(),
                texture: Some("/textures/lod.png".to_owned()),
                distance: Some(10.0),
                ..LodLevel::default()
            }],
            cull_distance: Some(20.0),
            ..LodGroup::default()
        };
        scene.set_lod_group(&id, Some(group)).unwrap();

        let assets = scene
            .document()
            .assets
            .iter()
            .map(|asset| asset.path.as_str())
            .collect::<Vec<_>>();
        assert!(assets.contains(&"models/lod.fbx"));
        assert!(assets.contains(&"textures/lod.png"));
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .lod_group
                .as_ref()
                .unwrap()
                .levels
                .len(),
            1
        );
        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().lod_group.is_none());
        assert!(scene.redo());
        assert!(scene.object(&id).unwrap().lod_group.is_some());
    }

    #[test]
    fn invalid_lod_level_count_and_order_roll_back_with_validation_messages() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::Mesh(path("/base.fbx"), [0.0; 3].into()), None)
            .unwrap();
        let before = scene.document().to_toml().unwrap();
        let seven = LodGroup {
            levels: (0..7)
                .map(|index| LodLevel {
                    model: format!("/lod{index}.fbx"),
                    texture: None,
                    distance: Some((index + 1) as f32 * 10.0),
                    ..LodLevel::default()
                })
                .collect(),
            cull_distance: None,
            ..LodGroup::default()
        };
        let error = scene.set_lod_group(&id, Some(seven)).unwrap_err();
        assert!(error.contains("от 1 до 6 уровней"), "{error}");
        assert_eq!(scene.document().to_toml().unwrap(), before);

        let unordered = LodGroup {
            levels: vec![
                LodLevel {
                    model: "/lod1.fbx".to_owned(),
                    texture: None,
                    distance: Some(20.0),
                    ..LodLevel::default()
                },
                LodLevel {
                    model: "/lod2.fbx".to_owned(),
                    texture: None,
                    distance: Some(10.0),
                    ..LodLevel::default()
                },
            ],
            cull_distance: None,
            ..LodGroup::default()
        };
        let error = scene.set_lod_group(&id, Some(unordered)).unwrap_err();
        assert!(
            error.contains("distance должен быть конечным, положительным и строго возрастать"),
            "{error}"
        );
        assert_eq!(scene.document().to_toml().unwrap(), before);
    }

    #[test]
    fn removing_mesh_renderer_also_removes_lod_group_and_history_restores_both() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::Mesh(path("/base.fbx"), [0.0; 3].into()), None)
            .unwrap();
        scene
            .set_lod_group(
                &id,
                Some(LodGroup {
                    levels: vec![LodLevel {
                        model: "/lod.fbx".to_owned(),
                        texture: None,
                        distance: Some(10.0),
                        ..LodLevel::default()
                    }],
                    cull_distance: None,
                    ..LodGroup::default()
                }),
            )
            .unwrap();
        scene.remove_mesh_renderer(&id).unwrap();
        let object = scene.object(&id).unwrap();
        assert!(object.mesh_renderer.is_none());
        assert!(object.lod_group.is_none());
        assert!(scene.undo());
        let object = scene.object(&id).unwrap();
        assert!(object.mesh_renderer.is_some());
        assert!(object.lod_group.is_some());
        assert!(scene.redo());
        let object = scene.object(&id).unwrap();
        assert!(object.mesh_renderer.is_none());
        assert!(object.lod_group.is_none());
    }

    #[test]
    fn assigning_a_new_mesh_preserves_its_material_override() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.set_mesh(&id, path("/first.fbx"), None).unwrap();
        scene
            .edit_object(&id, None, |object| {
                object.mesh_renderer.as_mut().unwrap().material =
                    Some(engine_scene::document::MaterialOverride {
                        base_color: Some([0.3, 0.4, 0.5]),
                        metallic: Some(1.0),
                        roughness: Some(0.25),
                        metallic_roughness_texture: None,
                        normal_texture: None,
                        normal_scale: Some(0.5),
                        double_sided: None,
                        ..MaterialOverride::default()
                    });
                Ok(())
            })
            .unwrap();

        scene.set_mesh(&id, path("/second.fbx"), None).unwrap();

        let material = scene
            .object(&id)
            .unwrap()
            .mesh_renderer
            .as_ref()
            .unwrap()
            .material
            .as_ref()
            .unwrap();
        assert_eq!(material.base_color, Some([0.3, 0.4, 0.5]));
        assert_eq!(material.metallic, Some(1.0));
        assert_eq!(material.roughness, Some(0.25));
        assert_eq!(material.normal_scale, Some(0.5));
    }

    fn material(roughness: Option<f32>) -> MaterialOverride {
        MaterialOverride {
            base_color: None,
            metallic: None,
            roughness,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: None,
            double_sided: None,
            ..MaterialOverride::default()
        }
    }

    fn mesh_material(scene: &EditorScene, id: &str) -> Option<MaterialOverride> {
        scene.object(id)?.mesh_renderer.as_ref()?.material.clone()
    }

    #[test]
    fn material_override_registers_textures_and_empty_override_is_removed() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::Mesh(path("/m.fbx"), [0.0; 3].into()), None)
            .unwrap();
        let mut textured = material(Some(0.3));
        textured.normal_texture = Some(path("/textures/n.png"));
        textured.emissive = Some([1.0, 0.25, 0.0]);
        textured.emissive_texture = Some(path("/textures/emissive.png"));
        textured.occlusion_texture = Some(path("/textures/occlusion.png"));
        textured.occlusion_strength = Some(0.4);
        scene.set_material(&id, Some(textured), None).unwrap();
        let assets = scene
            .document()
            .assets
            .iter()
            .map(|asset| asset.path.as_str())
            .collect::<Vec<_>>();
        assert!(assets.contains(&"textures/n.png"));
        assert!(assets.contains(&"textures/emissive.png"));
        assert!(assets.contains(&"textures/occlusion.png"));
        assert_eq!(mesh_material(&scene, &id).unwrap().roughness, Some(0.3));
        assert_eq!(
            mesh_material(&scene, &id).unwrap().emissive,
            Some([1.0, 0.25, 0.0])
        );
        assert_eq!(
            mesh_material(&scene, &id).unwrap().occlusion_strength,
            Some(0.4)
        );
        scene.set_material(&id, Some(material(None)), None).unwrap();
        assert!(mesh_material(&scene, &id).is_none());
        assert!(scene.undo());
        assert!(mesh_material(&scene, &id).is_some());
    }

    #[test]
    fn invalid_material_values_and_objects_without_mesh_are_rejected() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::Mesh(path("/m.fbx"), [0.0; 3].into()), None)
            .unwrap();
        let error = scene
            .set_material(&id, Some(material(Some(1.5))), None)
            .unwrap_err();
        assert!(error.contains("material.roughness"), "{error}");
        assert!(mesh_material(&scene, &id).is_none());
        let mut wrong = material(None);
        wrong.normal_texture = Some(path("/n.jpg"));
        assert!(scene.set_material(&id, Some(wrong), None).is_err());
        assert!(
            scene
                .set_material("camera", Some(material(Some(0.5))), None)
                .is_err()
        );
    }

    #[test]
    fn pasted_components_register_assets_and_reset_keeps_the_mesh_model() {
        let mut scene = scene();
        let source = scene
            .create_object(&NewObject::Mesh(path("/a.fbx"), [0.0; 3].into()), None)
            .unwrap();
        scene
            .set_mesh(&source, path("/a.fbx"), Some(path("/t.png")))
            .unwrap();
        let copied =
            Component::read(scene.object(&source).unwrap(), ComponentKind::MeshRenderer).unwrap();
        // Вставка в другую сцену, где этих ресурсов ещё нет.
        let mut target = EditorScene::new_untitled().unwrap();
        let empty = target.create_object(&NewObject::Empty, None).unwrap();
        target.set_component(&empty, copied).unwrap();
        let assets = target
            .document()
            .assets
            .iter()
            .map(|asset| asset.path.as_str().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(assets, ["a.fbx", "t.png"]);

        let object = target.object(&empty).unwrap();
        assert!(Component::reset(object, ComponentKind::LodGroup).is_none());
        let reset = Component::reset(object, ComponentKind::MeshRenderer).unwrap();
        target.set_component(&empty, reset).unwrap();
        let mesh = target
            .object(&empty)
            .unwrap()
            .mesh_renderer
            .clone()
            .unwrap();
        assert_eq!(mesh.model.as_str(), "a.fbx");
        assert!(mesh.texture.is_none());
    }

    #[test]
    fn point_and_spot_components_copy_paste_reset_and_undo_as_whole_values() {
        let mut source = scene();
        let point_id = source.create_object(&NewObject::PointLight, None).unwrap();
        source
            .edit_object(&point_id, None, |object| {
                let light = object.point_light.as_mut().unwrap();
                light.color = [0.5, 0.25, 2.0];
                light.intensity = 3.0;
                light.range = 14.0;
                Ok(())
            })
            .unwrap();
        let point =
            Component::read(source.object(&point_id).unwrap(), ComponentKind::PointLight).unwrap();
        let spot_id = source.create_object(&NewObject::SpotLight, None).unwrap();
        source
            .edit_object(&spot_id, None, |object| {
                let light = object.spot_light.as_mut().unwrap();
                light.intensity = 2.5;
                light.inner_angle_deg = 12.0;
                light.outer_angle_deg = 24.0;
                Ok(())
            })
            .unwrap();
        let spot =
            Component::read(source.object(&spot_id).unwrap(), ComponentKind::SpotLight).unwrap();

        let mut target = scene();
        let target_id = target.create_object(&NewObject::Empty, None).unwrap();
        target.set_component(&target_id, point).unwrap();
        target.set_component(&target_id, spot).unwrap();
        assert_eq!(
            target
                .object(&target_id)
                .unwrap()
                .point_light
                .unwrap()
                .range,
            14.0
        );
        assert_eq!(
            target
                .object(&target_id)
                .unwrap()
                .spot_light
                .unwrap()
                .outer_angle_deg,
            24.0
        );

        let clipboard = objects_to_clipboard(&[
            source.object(&point_id).unwrap().clone(),
            source.object(&spot_id).unwrap().clone(),
        ])
        .unwrap();
        let copied = objects_from_clipboard(&clipboard).unwrap().unwrap();
        assert_eq!(
            copied[0].point_light,
            source.object(&point_id).unwrap().point_light
        );
        assert_eq!(
            copied[1].spot_light,
            source.object(&spot_id).unwrap().spot_light
        );

        let reset = Component::reset(
            target.object(&target_id).unwrap(),
            ComponentKind::PointLight,
        )
        .unwrap();
        target.set_component(&target_id, reset).unwrap();
        assert_eq!(
            target.object(&target_id).unwrap().point_light,
            Some(PointLightComponent::default())
        );
        assert!(target.undo());
        assert_eq!(
            target
                .object(&target_id)
                .unwrap()
                .point_light
                .unwrap()
                .range,
            14.0
        );
        assert!(target.redo());
        assert_eq!(
            target.object(&target_id).unwrap().point_light,
            Some(PointLightComponent::default())
        );
    }

    #[test]
    fn physics_components_add_edit_and_remove_as_undoable_steps() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene
            .set_component(&id, Component::Collider(ColliderComponent::default()))
            .unwrap();
        scene
            .set_component(&id, Component::RigidBody(RigidBodyComponent::default()))
            .unwrap();
        scene
            .edit_object(&id, Some("collider-friction"), |object| {
                object.collider.as_mut().unwrap().friction = 0.9;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .collider
                .as_ref()
                .unwrap()
                .friction,
            0.9
        );
        assert!(scene.undo());
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .collider
                .as_ref()
                .unwrap()
                .friction,
            0.5
        );

        // Коллайдер нельзя убрать, оставив тело: удаление идёт одной правкой, один undo вернёт оба.
        scene
            .remove_physics_component(&id, ComponentKind::Collider)
            .unwrap();
        let object = scene.object(&id).unwrap();
        assert!(object.collider.is_none() && object.rigid_body.is_none());
        assert!(scene.undo());
        let object = scene.object(&id).unwrap();
        assert!(object.collider.is_some() && object.rigid_body.is_some());
        assert!(scene.redo());
        assert!(scene.object(&id).unwrap().collider.is_none());
    }

    /// Два dynamic тела: `crate` соединён с `anchor`.
    fn joint_scene() -> EditorScene {
        let mut scene = scene();
        for name in ["anchor", "crate"] {
            let id = scene.create_object(&NewObject::Empty, None).unwrap();
            scene.change_id(&id, name).unwrap();
            scene
                .set_component(name, Component::Collider(ColliderComponent::default()))
                .unwrap();
            scene
                .set_component(name, Component::RigidBody(RigidBodyComponent::default()))
                .unwrap();
        }
        let joint = JointComponent {
            kind: engine_scene::JointType::Hinge,
            connected: Some("anchor".to_owned()),
            ..JointComponent::default()
        };
        scene
            .set_component("crate", Component::Joint(joint))
            .unwrap();
        scene
    }

    fn connected(scene: &EditorScene, id: &str) -> Option<String> {
        scene.object(id)?.joint.clone()?.connected
    }

    #[test]
    fn joint_references_follow_renames_copies_and_pastes() {
        let mut scene = joint_scene();
        scene.change_id("anchor", "hook").unwrap();
        assert_eq!(connected(&scene, "crate").as_deref(), Some("hook"));
        assert!(scene.undo());
        assert_eq!(connected(&scene, "crate").as_deref(), Some("anchor"));

        // Копия одного владельца держится за прежний объект, копия пары — за копию.
        let copy = scene.duplicate_object("crate").unwrap();
        assert_eq!(connected(&scene, &copy).as_deref(), Some("anchor"));
        let roots = ["anchor".to_owned(), "crate".to_owned()];
        let pair = scene.duplicate_roots(&roots).unwrap();
        assert_eq!(connected(&scene, &pair[1]), Some(pair[0].clone()));

        // В другой сцене второго объекта нет: владелец вставляется без соединения.
        let alone = scene.subtrees(&roots[1..]).unwrap();
        let both = scene.subtrees(&roots).unwrap();
        let mut target = EditorScene::new_untitled().unwrap();
        let pasted = target.insert_copies(alone).unwrap();
        let object = target.object(&pasted[0]).unwrap();
        assert!(object.rigid_body.is_some() && object.joint.is_none());
        let pasted = target.insert_copies(both).unwrap();
        assert_eq!(connected(&target, &pasted[1]), Some(pasted[0].clone()));
    }

    #[test]
    fn deleting_a_joint_participant_or_its_collider_removes_the_joint_in_one_step() {
        let mut scene = joint_scene();
        scene.delete_object("anchor").unwrap();
        assert!(scene.object("crate").unwrap().joint.is_none());
        assert!(scene.undo());
        assert_eq!(connected(&scene, "crate").as_deref(), Some("anchor"));

        scene
            .remove_physics_component("anchor", ComponentKind::Collider)
            .unwrap();
        assert!(scene.object("anchor").unwrap().collider.is_none());
        assert!(scene.object("crate").unwrap().joint.is_none());
        assert!(scene.undo());
        assert!(scene.object("crate").unwrap().joint.is_some());

        scene
            .remove_physics_component("crate", ComponentKind::Collider)
            .unwrap();
        let object = scene.object("crate").unwrap();
        assert!(object.collider.is_none());
        assert!(object.rigid_body.is_none() && object.joint.is_none());
        assert!(scene.undo());

        scene
            .remove_physics_component("crate", ComponentKind::Joint)
            .unwrap();
        let object = scene.object("crate").unwrap();
        assert!(object.joint.is_none() && object.rigid_body.is_some());
    }

    #[test]
    fn joint_component_resets_keeping_its_object_and_rejects_invalid_pairs() {
        let mut scene = joint_scene();
        let Some(Component::Joint(reset)) =
            Component::reset(scene.object("crate").unwrap(), ComponentKind::Joint)
        else {
            panic!("joint сбрасывается");
        };
        assert_eq!(reset.connected.as_deref(), Some("anchor"));
        assert_eq!(reset.kind, engine_scene::JointType::Fixed);

        let itself = JointComponent {
            connected: Some("crate".to_owned()),
            ..JointComponent::default()
        };
        assert!(
            scene
                .set_component("crate", Component::Joint(itself))
                .is_err()
        );
        scene
            .remove_physics_component("anchor", ComponentKind::RigidBody)
            .unwrap();
        // Последнее dynamic тело пары убрать нельзя, пока соединение на месте.
        let error = scene
            .remove_physics_component("crate", ComponentKind::RigidBody)
            .unwrap_err();
        assert!(error.contains("dynamic"), "{error}");
        assert!(scene.object("crate").unwrap().rigid_body.is_some());
    }

    #[test]
    fn controller_and_body_components_follow_document_rules_and_roll_back() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let body = Component::RigidBody(RigidBodyComponent::default());
        let error = scene.set_component(&id, body).unwrap_err();
        assert!(error.contains("требует collider"), "{error}");
        assert!(scene.object(&id).unwrap().rigid_body.is_none());

        let mesh = Component::Collider(ColliderComponent {
            shape: engine_scene::ColliderShape::TriangleMesh,
            ..ColliderComponent::default()
        });
        let error = scene.set_component(&id, mesh).unwrap_err();
        assert!(error.contains("mesh_renderer"), "{error}");

        scene
            .set_component(
                &id,
                Component::CharacterController(CharacterControllerComponent::default()),
            )
            .unwrap();
        let error = scene
            .set_component(&id, Component::Collider(ColliderComponent::default()))
            .unwrap_err();
        assert!(error.contains("несовместим"), "{error}");
        assert!(scene.object(&id).unwrap().collider.is_none());

        scene
            .remove_physics_component(&id, ComponentKind::CharacterController)
            .unwrap();
        assert!(scene.object(&id).unwrap().character_controller.is_none());
        assert!(
            scene
                .remove_physics_component(&id, ComponentKind::PointLight)
                .is_err()
        );
    }

    #[test]
    fn audio_source_registers_its_clip_resets_keeping_it_and_rolls_back_invalid_values() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let clip = VirtualPath::parse("audio/hum.wav").unwrap();
        let loud = AudioSourceComponent {
            volume: 0.5,
            looping: true,
            ..AudioSourceComponent::with_clip(clip.clone())
        };
        scene
            .set_component(&id, Component::AudioSource(loud))
            .unwrap();
        assert!(scene.view().assets.iter().any(|asset| asset.path == clip));

        let copied =
            Component::read(scene.object(&id).unwrap(), ComponentKind::AudioSource).unwrap();
        assert!(matches!(
            copied,
            Component::AudioSource(ref audio) if audio.volume == 0.5 && audio.looping
        ));

        let reset =
            Component::reset(scene.object(&id).unwrap(), ComponentKind::AudioSource).unwrap();
        scene.set_component(&id, reset).unwrap();
        let audio = scene.object(&id).unwrap().audio_source.clone().unwrap();
        assert_eq!(audio, AudioSourceComponent::with_clip(clip.clone()));

        let invalid = AudioSourceComponent {
            volume: -1.0,
            ..AudioSourceComponent::with_clip(clip)
        };
        let error = scene
            .set_component(&id, Component::AudioSource(invalid))
            .unwrap_err();
        assert!(error.contains("volume"), "{error}");
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .audio_source
                .as_ref()
                .unwrap()
                .volume,
            1.0
        );

        scene.remove_audio_source(&id).unwrap();
        assert!(scene.object(&id).unwrap().audio_source.is_none());
        assert!(Component::reset(scene.object(&id).unwrap(), ComponentKind::AudioSource).is_none());
    }

    #[test]
    fn audio_zone_round_trips_assets_and_supports_undo_redo_and_removal() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let loop_clip = VirtualPath::parse("audio/wind.ogg").unwrap();
        let event = VirtualPath::parse("audio/birds.rvesound").unwrap();
        let zone = AudioZoneComponent {
            shape: engine_scene::AudioZoneShape::Line {
                start: [-1.0, 0.0, 0.0],
                end: [2.0, 1.0, 0.0],
            },
            margin: 3.0,
            loop_clip: Some(loop_clip.clone()),
            rules: vec![engine_scene::AudioZoneRule {
                event: event.clone(),
                per_minute: 8.0,
                burst: 2,
                height: 1.5,
            }],
        };
        scene
            .set_component(&id, Component::AudioZone(zone.clone()))
            .unwrap();
        assert!(
            scene
                .view()
                .assets
                .iter()
                .any(|asset| asset.path == loop_clip)
        );
        assert!(scene.view().assets.iter().any(|asset| asset.path == event));

        let source = scene.document().to_toml().unwrap();
        let round_trip = SceneDocument::parse("round-trip.rvescene", &source).unwrap();
        assert_eq!(
            round_trip
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap()
                .audio_zone,
            Some(zone.clone())
        );
        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().audio_zone.is_none());
        assert!(scene.redo());
        assert_eq!(scene.object(&id).unwrap().audio_zone, Some(zone));

        scene.remove_audio_zone(&id).unwrap();
        assert!(scene.object(&id).unwrap().audio_zone.is_none());
        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().audio_zone.is_some());
    }

    #[test]
    fn acoustic_components_round_trip_assets_and_support_undo_redo_and_removal() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let material = path("/materials/brick.rveacoustic");
        let shape = AcousticShapeComponent {
            shape: engine_scene::AcousticShapeKind::Capsule,
            radius: 0.75,
            height: 1.5,
            offset: [0.0, 0.5, 0.0],
            material: Some(material.clone()),
            group: "walls".to_owned(),
            role: Some(engine_scene::AcousticShapeRole::Proxy),
            ..AcousticShapeComponent::default()
        };
        let probes = AcousticProbesComponent {
            half_extents: [4.0, 2.0, 5.0],
            spacing: 1.5,
            height: 0.8,
        };
        scene
            .set_component(&id, Component::AcousticShape(shape.clone()))
            .unwrap();
        assert!(
            scene
                .view()
                .assets
                .iter()
                .any(|asset| asset.path == material)
        );
        scene
            .set_component(&id, Component::AcousticProbes(probes))
            .unwrap();

        let source = scene.document().to_toml().unwrap();
        let round_trip = SceneDocument::parse("round-trip.rvescene", &source).unwrap();
        let object = round_trip
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        assert_eq!(object.acoustic_shape, Some(shape));
        assert_eq!(object.acoustic_probes, Some(probes));

        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().acoustic_probes.is_none());
        assert!(scene.redo());
        assert_eq!(scene.object(&id).unwrap().acoustic_probes, Some(probes));
        scene.remove_acoustic_shape(&id).unwrap();
        scene.remove_acoustic_probes(&id).unwrap();
        assert!(scene.object(&id).unwrap().acoustic_shape.is_none());
        assert!(scene.object(&id).unwrap().acoustic_probes.is_none());
    }

    #[test]
    fn animator_registers_its_clips_resets_keeping_them_and_rolls_back_invalid_values() {
        let mut scene = scene();
        let model = VirtualPath::parse("models/hero.fbx").unwrap();
        let id = scene
            .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
            .unwrap();
        let clip = VirtualPath::parse("anims/walk.fbx").unwrap();
        let animator = AnimatorComponent {
            clips: vec![clip.clone()],
            speed: 2.0,
            ..AnimatorComponent::new()
        };
        scene
            .set_component(&id, Component::Animator(animator))
            .unwrap();
        assert!(scene.view().assets.iter().any(|asset| asset.path == clip));

        let copied = Component::read(scene.object(&id).unwrap(), ComponentKind::Animator).unwrap();
        assert!(matches!(
            copied,
            Component::Animator(ref value) if value.speed == 2.0
        ));

        // Reset сохраняет клипы: без них аниматор пуст, как и источник звука без клипа.
        let reset = Component::reset(scene.object(&id).unwrap(), ComponentKind::Animator).unwrap();
        scene.set_component(&id, reset).unwrap();
        assert_eq!(
            scene.object(&id).unwrap().animator.clone().unwrap(),
            AnimatorComponent {
                clips: vec![clip],
                ..AnimatorComponent::new()
            }
        );

        let invalid = AnimatorComponent {
            speed: -1.0,
            ..AnimatorComponent::new()
        };
        let error = scene
            .set_component(&id, Component::Animator(invalid))
            .unwrap_err();
        assert!(error.contains("speed"), "{error}");
        assert_eq!(
            scene.object(&id).unwrap().animator.as_ref().unwrap().speed,
            1.0
        );

        scene.remove_animator(&id).unwrap();
        assert!(scene.object(&id).unwrap().animator.is_none());
        assert!(Component::reset(scene.object(&id).unwrap(), ComponentKind::Animator).is_none());
    }

    #[test]
    fn animator_edits_and_removal_are_undoable_as_whole_components() {
        let mut scene = scene();
        let model = VirtualPath::parse("models/hero.fbx").unwrap();
        let id = scene
            .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
            .unwrap();
        let speed = |scene: &EditorScene| {
            scene
                .object(&id)
                .unwrap()
                .animator
                .as_ref()
                .map(|a| a.speed)
        };
        scene
            .set_component(
                &id,
                Component::Animator(AnimatorComponent {
                    speed: 2.0,
                    ..AnimatorComponent::new()
                }),
            )
            .unwrap();
        scene
            .set_component(
                &id,
                Component::Animator(AnimatorComponent {
                    speed: 3.0,
                    ..AnimatorComponent::new()
                }),
            )
            .unwrap();
        assert_eq!(speed(&scene), Some(3.0));

        assert!(scene.undo());
        assert_eq!(speed(&scene), Some(2.0));
        assert!(scene.redo());
        assert_eq!(speed(&scene), Some(3.0));

        scene.remove_animator(&id).unwrap();
        assert_eq!(speed(&scene), None);
        assert!(scene.undo());
        assert_eq!(
            speed(&scene),
            Some(3.0),
            "удаление откатывается целым компонентом"
        );
    }

    #[test]
    fn animator_marker_edits_are_undoable_and_invalid_markers_are_rejected() {
        let mut scene = scene();
        let model = VirtualPath::parse("models/hero.fbx").unwrap();
        let id = scene
            .create_object(&NewObject::Mesh(model, [0.0; 3].into()), None)
            .unwrap();
        let original = AnimatorComponent {
            markers: vec![engine_scene::AnimationMarker {
                clip: "Walk".to_owned(),
                name: "FootDown".to_owned(),
                time: 0.25,
            }],
            ..AnimatorComponent::new()
        };
        scene
            .set_component(&id, Component::Animator(original.clone()))
            .unwrap();

        let changed_markers = vec![
            engine_scene::AnimationMarker {
                clip: "Walk".to_owned(),
                name: "FootDown".to_owned(),
                time: 0.5,
            },
            engine_scene::AnimationMarker {
                clip: "Walk".to_owned(),
                name: "FootUp".to_owned(),
                time: 0.75,
            },
        ];
        scene
            .edit_object(&id, Some("hero/animator"), |object| {
                let animator = object.animator.as_mut().unwrap();
                animator.marker_min_weight = 0.8;
                animator.markers = changed_markers.clone();
                Ok(())
            })
            .unwrap();
        let changed = scene.object(&id).unwrap().animator.as_ref().unwrap();
        assert_eq!(changed.marker_min_weight, 0.8);
        assert_eq!(changed.markers, changed_markers);

        assert!(scene.undo());
        assert_eq!(
            scene.object(&id).unwrap().animator.as_ref().unwrap(),
            &original
        );

        let error = scene
            .edit_object(&id, Some("hero/animator"), |object| {
                object.animator.as_mut().unwrap().markers[0].name.clear();
                Ok(())
            })
            .unwrap_err();
        assert!(error.contains("имя маркера"), "{error}");
        assert_eq!(
            scene.object(&id).unwrap().animator.as_ref().unwrap(),
            &original
        );
    }

    #[test]
    fn particle_emitter_adds_registers_texture_and_undoes_removal() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let texture = VirtualPath::parse("fx/smoke.png").unwrap();
        let emitter = engine_scene::ParticleEmitterComponent {
            texture: Some(texture.clone()),
            ..engine_scene::ParticleEmitterComponent::default()
        };
        scene
            .set_component(&id, Component::ParticleEmitter(emitter.clone()))
            .unwrap();
        assert_eq!(
            scene.object(&id).unwrap().particle_emitter.as_ref(),
            Some(&emitter)
        );
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == texture),
            "texture must be declared in [[assets]]"
        );

        let reset =
            Component::reset(scene.object(&id).unwrap(), ComponentKind::ParticleEmitter).unwrap();
        scene.set_component(&id, reset).unwrap();
        let kept = scene.object(&id).unwrap().particle_emitter.clone().unwrap();
        assert_eq!(
            kept.texture,
            Some(texture.clone()),
            "reset keeps the texture"
        );
        assert_eq!(
            kept.capacity,
            engine_scene::ParticleEmitterComponent::default().capacity
        );

        scene.remove_particle_emitter(&id).unwrap();
        assert!(scene.object(&id).unwrap().particle_emitter.is_none());
        assert!(scene.undo());
        assert_eq!(
            scene
                .object(&id)
                .unwrap()
                .particle_emitter
                .as_ref()
                .map(|value| value.capacity),
            Some(kept.capacity)
        );
    }

    #[test]
    fn mesh_particles_need_the_mesh_renderer_and_copy_with_it() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let mesh_emitter = Component::ParticleEmitter(engine_scene::ParticleEmitterComponent {
            render_mode: engine_scene::ParticleRenderMode::Mesh,
            shape: engine_scene::ParticleShapeComponent::Segment {
                length: 3.0,
                angle: 0.2,
            },
            ..engine_scene::ParticleEmitterComponent::default()
        });
        let error = scene.set_component(&id, mesh_emitter.clone()).unwrap_err();
        assert!(error.contains("требует mesh_renderer"), "{error}");

        scene
            .set_component(
                &id,
                Component::MeshRenderer(MeshRenderer {
                    model: VirtualPath::parse("rock.fbx").unwrap(),
                    texture: None,
                    material: None,
                    materials: Vec::new(),
                }),
            )
            .unwrap();
        scene.set_component(&id, mesh_emitter).unwrap();
        let before = scene.object(&id).unwrap().clone();
        let error = scene.remove_mesh_renderer(&id).unwrap_err();
        assert!(error.contains("требует mesh_renderer"), "{error}");
        assert_eq!(scene.object(&id).unwrap(), &before);

        let copied =
            Component::read(scene.object(&id).unwrap(), ComponentKind::ParticleEmitter).unwrap();
        scene.remove_particle_emitter(&id).unwrap();
        scene.remove_mesh_renderer(&id).unwrap();
        assert!(scene.undo());
        scene.set_component(&id, copied).unwrap();
        assert_eq!(
            scene.object(&id).unwrap().particle_emitter,
            before.particle_emitter
        );
    }

    #[test]
    fn spline_is_added_copied_reset_removed_and_undone() {
        let mut scene = EditorScene::new_untitled().unwrap();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let spline = |scene: &EditorScene, id: &str| scene.object(id).unwrap().spline.clone();
        scene
            .set_component(&id, Component::Spline(default_spline()))
            .unwrap();
        assert_eq!(spline(&scene, &id).unwrap().points.len(), 2);

        let mut edited = default_spline();
        edited.convert_kind(engine_scene::SplineKind::Bezier);
        edited.closed = true;
        edited.split_segment(0, 0.5);
        scene
            .set_component(&id, Component::Spline(edited.clone()))
            .unwrap();
        let mut invalid = edited.clone();
        invalid.points[1].position[2] = f32::NAN;
        let error = scene
            .set_component(&id, Component::Spline(invalid))
            .unwrap_err();
        assert!(error.contains("spline.points[1].position"), "{error}");
        assert_eq!(spline(&scene, &id), Some(edited.clone()));

        // Копия компонента вставляется в другой объект.
        let other = scene.create_object(&NewObject::Empty, None).unwrap();
        let copied = Component::read(scene.object(&id).unwrap(), ComponentKind::Spline).unwrap();
        scene.set_component(&other, copied).unwrap();
        assert_eq!(spline(&scene, &other), Some(edited.clone()));
        assert!(scene.undo());
        assert_eq!(spline(&scene, &other), None);

        let reset = Component::reset(scene.object(&id).unwrap(), ComponentKind::Spline).unwrap();
        scene.set_component(&id, reset).unwrap();
        assert_eq!(spline(&scene, &id), Some(default_spline()));
        scene.remove_spline(&id).unwrap();
        assert_eq!(spline(&scene, &id), None);
        assert!(scene.undo());
        assert_eq!(spline(&scene, &id), Some(default_spline()));
        assert!(scene.undo());
        assert_eq!(spline(&scene, &id), Some(edited));
        assert!(scene.redo());
        assert_eq!(spline(&scene, &id), Some(default_spline()));
    }

    #[test]
    fn ribbons_are_added_copied_reset_removed_and_undone() {
        let mut scene = EditorScene::new_untitled().unwrap();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let material = VirtualPath::parse("/materials/road.rvemat").unwrap();
        let mesh = engine_scene::SplineMeshComponent {
            material: Some(material.clone()),
            width: 3.0,
            ..Default::default()
        };
        // Недостающий сплайн появляется и отменяется той же правкой, материал попадает в assets.
        scene
            .set_component(&id, Component::SplineMesh(mesh.clone()))
            .unwrap();
        let object = scene.object(&id).unwrap();
        assert_eq!(object.spline, Some(default_spline()));
        assert_eq!(object.spline_mesh, Some(mesh.clone()));
        assert_eq!(scene.document().assets.len(), 1);
        assert_eq!(scene.document().assets[0].path, material);
        assert!(scene.undo());
        assert!(scene.object(&id).unwrap().spline.is_none());
        assert!(scene.object(&id).unwrap().spline_mesh.is_none());
        assert!(scene.redo());

        // Удаление ленты оставляет сплайн, удаление сплайна забирает и ленту.
        scene.remove_spline_mesh(&id).unwrap();
        assert!(scene.object(&id).unwrap().spline.is_some());
        assert!(scene.object(&id).unwrap().spline_mesh.is_none());
        assert!(scene.undo());
        scene.remove_spline(&id).unwrap();
        assert!(scene.object(&id).unwrap().spline.is_none());
        assert!(scene.object(&id).unwrap().spline_mesh.is_none());
        assert!(scene.undo());
        assert_eq!(scene.object(&id).unwrap().spline_mesh, Some(mesh));

        let trail = engine_scene::TrailRendererComponent {
            source: engine_scene::TrailSource::Blade,
            material: Some(material.clone()),
            lifetime: 0.3,
            fade_time: 0.1,
            ..Default::default()
        };
        scene
            .set_component(&id, Component::TrailRenderer(trail.clone()))
            .unwrap();
        let mut invalid = trail.clone();
        invalid.fade_time = 1.0;
        let error = scene
            .set_component(&id, Component::TrailRenderer(invalid))
            .unwrap_err();
        assert!(error.contains("trail_renderer.fade_time"), "{error}");

        let other = scene.create_object(&NewObject::Empty, None).unwrap();
        let copied =
            Component::read(scene.object(&id).unwrap(), ComponentKind::TrailRenderer).unwrap();
        scene.set_component(&other, copied).unwrap();
        assert_eq!(
            scene.object(&other).unwrap().trail_renderer,
            Some(trail.clone())
        );

        // Сброс возвращает значения по умолчанию и сохраняет материал.
        for kind in [ComponentKind::SplineMesh, ComponentKind::TrailRenderer] {
            let reset = Component::reset(scene.object(&id).unwrap(), kind).unwrap();
            scene.set_component(&id, reset).unwrap();
        }
        let object = scene.object(&id).unwrap();
        assert_eq!(
            object.spline_mesh,
            Some(engine_scene::SplineMeshComponent {
                material: Some(material.clone()),
                ..Default::default()
            })
        );
        assert_eq!(
            object.trail_renderer,
            Some(engine_scene::TrailRendererComponent {
                material: Some(material),
                ..Default::default()
            })
        );
        scene.remove_trail_renderer(&id).unwrap();
        assert!(scene.object(&id).unwrap().trail_renderer.is_none());
        assert!(scene.undo());
        assert!(scene.undo());
        assert!(scene.undo());
        assert_eq!(scene.object(&id).unwrap().trail_renderer, Some(trail));
    }

    #[test]
    fn volumetric_fog_is_created_reset_removed_and_undone() {
        let mut scene = scene();
        let id = scene
            .create_object(&NewObject::VolumetricFog, None)
            .unwrap();
        let default = engine_scene::VolumetricFogComponent::default();
        let object = scene.object(&id).unwrap();
        assert_eq!(object.name.as_deref(), Some("Volumetric Fog"));
        assert_eq!(object.volumetric_fog, Some(default));
        assert_eq!(object.transform.position, [0.0, 2.0, 0.0]);

        let edited = engine_scene::VolumetricFogComponent {
            density: 0.8,
            quality: engine_scene::FogQualityMode::High,
            ..default
        };
        scene
            .set_component(&id, Component::VolumetricFog(edited))
            .unwrap();
        let invalid = engine_scene::VolumetricFogComponent {
            opacity: 2.0,
            ..edited
        };
        assert!(
            scene
                .set_component(&id, Component::VolumetricFog(invalid))
                .is_err()
        );
        assert_eq!(scene.object(&id).unwrap().volumetric_fog, Some(edited));

        let reset =
            Component::reset(scene.object(&id).unwrap(), ComponentKind::VolumetricFog).unwrap();
        scene.set_component(&id, reset).unwrap();
        assert_eq!(scene.object(&id).unwrap().volumetric_fog, Some(default));
        scene.remove_volumetric_fog(&id).unwrap();
        assert!(scene.object(&id).unwrap().volumetric_fog.is_none());
        assert!(scene.undo());
        assert_eq!(scene.object(&id).unwrap().volumetric_fog, Some(default));
    }

    #[test]
    fn pasting_an_invalid_component_is_rolled_back() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let light = Component::DirectionalLight(default_light());
        assert!(scene.set_component(&id, light).is_err());
        assert!(scene.object(&id).unwrap().directional_light.is_none());
        let transform = Component::Transform(moved(5.0));
        scene.set_component(&id, transform).unwrap();
        assert_eq!(position(&scene, &id)[0], 5.0);
    }

    #[test]
    fn ending_a_continuous_edit_by_key_leaves_other_keys_running() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene
            .set_transforms(&[(id.clone(), moved(1.0))], Some("drag"))
            .unwrap();
        scene.end_continuous_edit_for("picker");
        scene
            .set_transforms(&[(id.clone(), moved(2.0))], Some("drag"))
            .unwrap();
        scene.end_continuous_edit_for("drag");
        scene
            .set_transforms(&[(id.clone(), moved(3.0))], Some("drag"))
            .unwrap();
        assert!(scene.undo());
        assert_eq!(position(&scene, &id)[0], 2.0);
        assert!(scene.undo());
        assert_eq!(position(&scene, &id)[0], 0.0);
    }

    #[test]
    fn undo_and_redo_restore_documents_and_new_edit_clears_redo() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        assert!(scene.undo());
        assert!(scene.object(&id).is_none());
        assert_eq!(scene.selection(), None);
        assert!(scene.redo());
        assert!(scene.object(&id).is_some());
        assert!(scene.undo());
        scene.create_object(&NewObject::Empty, None).unwrap();
        assert!(!scene.can_redo());
        assert!(!scene.redo());
    }

    #[test]
    fn terrain_chunk_history_round_trips_and_external_reload_clears_it() {
        use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};

        let root = std::env::temp_dir().join(format!(
            "rve-editor-terrain-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Default", "default.png")]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let original = Terrain::new(desc).unwrap();
        let mut scene = scene();
        let slot = scene
            .terrains_mut()
            .add_loaded("terrain.rveterrain".to_owned(), original.clone())
            .unwrap();
        let added = ChunkCoord::new(1, 0);
        scene
            .apply_terrain_edit(TerrainEdit::AddChunk { slot, coord: added })
            .unwrap();
        assert!(scene.is_dirty());
        let expanded = scene.terrains().by_slot(slot).unwrap().terrain().clone();
        assert!(scene.undo());
        assert_eq!(scene.terrains().by_slot(slot).unwrap().terrain(), &original);
        assert!(scene.redo());
        assert_eq!(scene.terrains().by_slot(slot).unwrap().terrain(), &expanded);

        let removed_chunk = scene
            .terrains()
            .by_slot(slot)
            .unwrap()
            .terrain()
            .chunk(added)
            .unwrap()
            .clone();
        scene
            .apply_terrain_edit(TerrainEdit::RemoveChunk {
                slot,
                chunk: removed_chunk,
            })
            .unwrap();
        let without_chunk = scene.terrains().by_slot(slot).unwrap().terrain().clone();
        assert!(scene.undo());
        assert_eq!(scene.terrains().by_slot(slot).unwrap().terrain(), &expanded);
        assert!(scene.redo());
        assert_eq!(
            scene.terrains().by_slot(slot).unwrap().terrain(),
            &without_chunk
        );

        scene.terrains_mut().save_dirty(&root).unwrap();
        assert!(scene.can_undo());
        scene.reload_terrain_from_disk(slot, &root).unwrap();
        assert!(!scene.can_undo());
        assert!(!scene.can_redo());
        assert!(!scene.undo());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[derive(Default)]
    struct FakeTerrainPublisher {
        published: Option<engine_terrain::Terrain>,
        revision: Option<u64>,
        attempts: usize,
        fail_next: bool,
    }

    impl FakeTerrainPublisher {
        fn frame(&mut self, scene: &mut EditorScene) {
            let entry = scene.terrains_mut().iter_mut().next().unwrap();
            let result = entry.sync_render(self.revision, |entry| {
                self.attempts += 1;
                if std::mem::take(&mut self.fail_next) {
                    return Err("recreation failed");
                }
                Ok(crate::terrain_edit::TerrainPublication::Published {
                    resource: entry.terrain().clone(),
                    complete: true,
                })
            });
            if let Ok(Some(resource)) = result {
                self.published = Some(resource);
                self.revision = Some(entry.revision());
            }
        }
    }

    fn stroke_brush(tool: crate::terrain_brush::Tool) -> crate::terrain_brush::Brush {
        crate::terrain_brush::Brush {
            tool,
            radius: 4.0,
            strength: 1.0,
            hardness: 1.0,
            spacing: 0.25,
            noise_scale: 3.0,
            density: 200,
        }
    }

    fn stroke_fixture() -> (EditorScene, u64) {
        use engine_terrain::TerrainFoliageType;
        let mut scene = scene();
        let mut desc = TerrainDesc::new(
            (0..4)
                .map(|id| TerrainLayer::new(id, format!("Layer {id}"), "a.png"))
                .collect(),
        );
        desc.chunks = vec![
            ChunkCoord::new(0, 0),
            ChunkCoord::new(1, 0),
            ChunkCoord::new(0, 1),
            ChunkCoord::new(1, 1),
        ];
        desc.foliage_types.push(TerrainFoliageType::new(0, "Grass"));
        let mut terrain = Terrain::new(desc).unwrap();
        for (i, c) in terrain.desc().chunks.clone().into_iter().enumerate() {
            for j in 1..4 {
                terrain
                    .set_layer_weight(
                        i64::from(c.x) * 256 + 10 + j,
                        i64::from(c.z) * 256 + 10,
                        ((i + j as usize) % 3 + 1) as u8,
                        100,
                    )
                    .unwrap();
            }
        }
        let slot = scene
            .terrains
            .add_loaded("Terrain.rveterrain".into(), terrain)
            .unwrap();
        (scene, slot)
    }
    fn generate_for_test(
        scene: &mut EditorScene,
        slot: u64,
        terrain: Terrain,
        limit: usize,
    ) -> Option<String> {
        use crate::terrain_edit::TerrainSnapshot;
        let (revision, old, cached) = scene.prepare_terrain_generation(slot).unwrap();
        let before =
            cached.unwrap_or_else(|| TerrainSnapshot::capture_data(&old, &|| false).unwrap());
        let after = TerrainSnapshot::capture(&terrain).unwrap();
        let path = scene.terrains.by_slot(slot).unwrap().path().to_owned();
        scene
            .apply_generated_terrain_with_limit(
                slot,
                &path,
                revision,
                old.desc().clone(),
                terrain.into(),
                before,
                after,
                limit,
            )
            .unwrap()
    }

    #[test]
    fn paged_stroke_history_survives_a_full_generation_or_creation_redo() {
        use crate::terrain_brush::Tool;
        use crate::terrain_edit::streaming_tests::{Files, PATH, SCENE, grid};
        use std::fs;

        for create in [false, true] {
            let files = Files::new(grid(1, 1));
            let mut scene = files.open();
            let mut desc = scene.terrains.by_slot(0).unwrap().desc().clone();
            desc.chunks = grid(8, 1);
            let mut generated = Terrain::new(desc).unwrap();
            generated.set_height_q(0, 0, 12).unwrap();
            let path = if create { "new.rveterrain" } else { PATH };
            let id = if create {
                scene
                    .create_terrain_from_asset(
                        VirtualPath::parse(path).unwrap(),
                        generated,
                        [0.; 3],
                        "Ground",
                    )
                    .unwrap()
            } else {
                generate_for_test(&mut scene, 0, generated, usize::MAX);
                "earth".to_string()
            };
            let slot = scene.terrain_for_object(&id).unwrap().slot();
            let heights = |s: &EditorScene| {
                let entry = s.terrains.by_path(path).unwrap();
                [(-1, -1), (-1, 0), (0, -1), (0, 0)].map(|(x, z)| {
                    entry
                        .data()
                        .read(ChunkCoord::new(x, z))
                        .unwrap()
                        .height_q(if x < 0 { 256 } else { 0 }, if z < 0 { 256 } else { 0 })
                        .unwrap()
                })
            };
            assert_eq!(heights(&scene), [12; 4]);
            scene.add_terrain_chunk(&id, ChunkCoord::new(4, 0)).unwrap();
            assert_eq!(
                scene.terrains.by_slot(slot).unwrap().desc().chunks.len(),
                65
            );
            assert!(scene.undo());
            assert!(scene.terrains.by_slot(slot).unwrap().pages().is_some());

            let dir = files
                .assets
                .parent()
                .unwrap()
                .join(".rve/editor/terrain-versions");
            let versions = || {
                fs::read_dir(&dir)
                    .unwrap()
                    .map(|f| f.unwrap().path())
                    .collect::<std::collections::BTreeSet<_>>()
            };
            let old = versions();
            scene
                .apply_terrain_brush_path(slot, stroke_brush(Tool::Raise), [[0., 0.]])
                .unwrap();
            let delta = versions().difference(&old).next().unwrap().clone();
            let raised = heights(&scene);
            assert!(raised[0] > 12 && raised == [raised[0]; 4]);
            scene.terrains_mut().save_dirty(&files.assets).unwrap();
            let reopened = || files.open_as(&SCENE.replace(PATH, path));
            assert_eq!(heights(&reopened()), raised);
            assert!(scene.undo());
            assert_eq!(heights(&scene), [12; 4]);
            assert!(scene.undo());
            assert_eq!(scene.terrains.by_path(path).is_none(), create);
            assert!(scene.redo());
            assert!(scene.terrains.by_slot(slot).unwrap().small().is_some());
            assert_eq!(heights(&scene), [12; 4]);

            // A failed read of the final record leaves the other three intact
            // and permits a retry of the very same history entry.
            let bytes = fs::read(&delta).unwrap();
            fs::write(&delta, &bytes[..bytes.len() - 1]).unwrap();
            assert!(!scene.redo() && scene.can_redo());
            assert_eq!(heights(&scene), [12; 4]);
            fs::write(delta, bytes).unwrap();
            assert!(scene.redo() && !scene.can_redo());
            assert_eq!(heights(&scene), raised);
            assert!(scene.undo());
            scene.terrains_mut().save_dirty(&files.assets).unwrap();
            assert_eq!(heights(&reopened()), [12; 4]);
            assert!(scene.redo());
            scene.terrains_mut().save_dirty(&files.assets).unwrap();
            assert_eq!(heights(&reopened()), raised);
        }
    }

    #[test]
    fn terrain_cancel_preserves_only_current_generation_for_the_next_undo() {
        use crate::terrain_brush::Tool;
        use std::sync::Arc;
        for committed in [false, true] {
            let (mut scene, slot) = stroke_fixture();
            let generated = scene.terrains.by_slot(slot).unwrap().terrain().clone();
            generate_for_test(&mut scene, slot, generated.clone(), usize::MAX);
            let snapshot = scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .generation_snapshot()
                .unwrap();
            let initial = stroke_bytes(&scene, slot);
            if committed {
                paint_stroke(&mut scene, slot, Tool::Raise);
                scene.commit_terrain_stroke();
            }
            let expected = stroke_bytes(&scene, slot);
            assert_eq!(expected != initial, committed);
            paint_stroke(&mut scene, slot, Tool::Raise);
            if committed {
                assert!(
                    scene
                        .update_terrain_stroke(stroke_brush(Tool::Raise), [f64::NAN, 0.])
                        .is_err()
                );
            } else {
                scene.cancel_terrain_stroke().unwrap();
                assert!(Arc::ptr_eq(
                    &snapshot,
                    &scene
                        .terrains
                        .by_slot(slot)
                        .unwrap()
                        .generation_snapshot()
                        .unwrap()
                ));
            }
            assert!(stroke_bytes(&scene, slot) == expected);
            generate_for_test(&mut scene, slot, generated, usize::MAX);
            assert!(scene.undo());
            assert!(
                stroke_bytes(&scene, slot) == expected,
                "lost the last completed stroke"
            );
            assert!(scene.redo());
            assert!(stroke_bytes(&scene, slot) == initial);
        }
    }

    #[test]
    fn generation_history_roundtrip_reuse_brush_and_limits() {
        use std::sync::Arc;
        let (mut scene, slot) = stroke_fixture();
        let original = stroke_bytes(&scene, slot);
        let object = scene.create_object(&NewObject::Empty, None).unwrap();
        let mut generated = scene.terrains.by_slot(slot).unwrap().terrain().clone();
        generated.remove_chunk(ChunkCoord::new(1, 1)).unwrap();
        generated.add_chunk(ChunkCoord::new(2, 0)).unwrap();
        generate_for_test(&mut scene, slot, generated.clone(), usize::MAX);
        let first = scene
            .terrains
            .by_slot(slot)
            .unwrap()
            .generation_snapshot()
            .unwrap();
        generate_for_test(&mut scene, slot, generated.clone(), usize::MAX);
        if let Some(TerrainEdit::Generate { before, .. }) = &scene.undo.last().unwrap().terrain_edit
        {
            assert!(Arc::ptr_eq(before, &first));
        } else {
            panic!("missing Generate");
        }
        let pointer = Arc::as_ptr(&scene.terrains.by_slot(slot).unwrap().terrain_arc());
        paint_stroke(&mut scene, slot, crate::terrain_brush::Tool::Raise);
        scene.commit_terrain_stroke();
        assert_eq!(
            pointer,
            Arc::as_ptr(&scene.terrains.by_slot(slot).unwrap().terrain_arc())
        );
        assert!(
            scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .generation_snapshot()
                .is_none()
        );
        generate_for_test(&mut scene, slot, generated.clone(), usize::MAX);
        if let Some(TerrainEdit::Generate { before, .. }) = &scene.undo.last().unwrap().terrain_edit
        {
            assert!(!Arc::ptr_eq(before, &first));
        } else {
            panic!("missing Generate");
        }
        let final_bytes = stroke_bytes(&scene, slot);
        for _ in 0..5 {
            assert!(scene.undo());
        }
        assert!(scene.object(&object).is_none());
        assert_eq!(original, stroke_bytes(&scene, slot));
        for _ in 0..5 {
            assert!(scene.redo());
        }
        assert!(scene.object(&object).is_some());
        assert_eq!(final_bytes, stroke_bytes(&scene, slot));
        assert!(generate_for_test(&mut scene, slot, generated, 0).is_some());
        assert_eq!(scene.undo.len(), 1);
        assert!(scene.undo());
    }

    #[test]
    fn generation_counts_unique_snapshots_and_remaps_both_stacks() {
        let (mut scene, slot) = stroke_fixture();
        let terrain = scene.terrains.by_slot(slot).unwrap().terrain().clone();
        generate_for_test(&mut scene, slot, terrain.clone(), usize::MAX);
        let first_bytes = scene.generation_history_bytes();
        let snapshot = scene
            .terrains
            .by_slot(slot)
            .unwrap()
            .generation_snapshot()
            .unwrap();
        generate_for_test(&mut scene, slot, terrain, usize::MAX);
        assert_eq!(
            scene.generation_history_bytes(),
            first_bytes + snapshot.byte_len()
        );
        assert!(scene.undo());
        assert_eq!(
            scene.generation_history_bytes(),
            first_bytes + snapshot.byte_len()
        );
        assert!(std::sync::Arc::ptr_eq(
            &snapshot,
            &scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .generation_snapshot()
                .unwrap()
        ));
        let remap = crate::asset_refs::PathRemap::new("a.png", "new.png");
        scene.remap_asset_paths(&remap, false).unwrap();
        for entry in scene.undo.iter().chain(&scene.redo) {
            if let Some(TerrainEdit::Generate {
                before_manifest,
                after_manifest,
                ..
            }) = &entry.terrain_edit
            {
                assert_eq!(before_manifest.layers[0].albedo, "new.png");
                assert_eq!(after_manifest.layers[0].albedo, "new.png");
            }
        }
        assert!(scene.undo());
        assert_eq!(
            scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .desc()
                .layers[0]
                .albedo,
            "new.png"
        );
        assert!(scene.redo());
        assert!(scene.redo());
    }

    #[test]
    fn generation_rejects_stale_inputs_and_save_tracks_topology() {
        use crate::terrain_edit::TerrainSnapshot;
        use std::sync::Arc;
        let (mut scene, slot) = stroke_fixture();
        let (revision, original, _) = scene.prepare_terrain_generation(slot).unwrap();
        let snapshot = TerrainSnapshot::capture_data(&original, &|| false).unwrap();
        let mut desc = original.desc().clone();
        desc.layers[0].name = "changed".into();
        for (rev, manifest) in [(revision + 1, original.desc().clone()), (revision, desc)] {
            assert!(
                scene
                    .apply_generated_terrain(
                        slot,
                        "Terrain.rveterrain",
                        rev,
                        manifest,
                        original.clone(),
                        snapshot.clone(),
                        snapshot.clone()
                    )
                    .unwrap_err()
                    .contains("stale")
            );
            assert!(!scene.can_undo());
            assert!(Arc::ptr_eq(
                original.full().unwrap(),
                &scene.terrains.by_slot(slot).unwrap().terrain_arc()
            ));
        }
        let mut generated = (**original.full().unwrap()).clone();
        generated.remove_chunk(ChunkCoord::new(1, 1)).unwrap();
        generated.add_chunk(ChunkCoord::new(2, 0)).unwrap();
        let root = std::env::temp_dir().join("rve-generation");
        // A unique directory keeps parallel test runs independent.
        let root = root.with_extension(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        generate_for_test(&mut scene, slot, generated.clone(), usize::MAX);
        scene.terrains.save_dirty(&root).unwrap();
        assert!(scene.undo());
        scene.terrains.save_dirty(&root).unwrap();
        assert!(scene.redo());
        scene.terrains.save_dirty(&root).unwrap();
        let files = std::fs::read_dir(root.join("Terrain.chunks"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>();
        // Every chunk plus the derived far data file.
        assert_eq!(files.len(), generated.desc().chunks.len() + 1);
        for coord in &generated.desc().chunks {
            let path = TerrainDesc::chunk_path(
                &engine_files::VirtualPath::parse("Terrain.rveterrain").unwrap(),
                *coord,
            )
            .unwrap();
            assert_eq!(
                std::fs::read(root.join(path.as_str().trim_start_matches('/'))).unwrap(),
                generated.chunk(*coord).unwrap().encode().unwrap()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "manual release timing: 1024 chunks"]
    fn generation_release_measurement() {
        use crate::terrain_edit::TerrainSnapshot;
        use engine_terrain::{FoliageCell, TerrainChunk};
        use std::sync::Arc;
        use std::time::Instant;
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "a.png")]);
        desc.chunks = (0..32)
            .flat_map(|z| (0..32).map(move |x| ChunkCoord::new(x, z)))
            .collect();
        let chunks = desc
            .chunks
            .iter()
            .map(|&coord| {
                let heights = (0..257)
                    .flat_map(|z| {
                        (0..257).map(move |x| {
                            let gx = f64::from(coord.x * 256 + x);
                            let gz = f64::from(coord.z * 256 + z);
                            ((gx * 0.002).sin() * 900.0
                                + (gz * 0.003).cos() * 650.0
                                + ((gx + gz) * 0.017).sin() * 100.0)
                                as i64
                        })
                    })
                    .collect();
                TerrainChunk::from_parts(
                    coord,
                    heights,
                    [0, 255, 255, 255, 255, 255, 255, 255],
                    vec![[255, 0, 0, 0, 0, 0, 0, 0]; 257 * 257],
                    vec![FoliageCell::EMPTY; 256 * 256],
                )
                .unwrap()
            })
            .collect();
        let terrain = Terrain::from_parts(desc, chunks).unwrap();
        let mut scene = scene();
        let slot = scene
            .terrains
            .add_loaded("Terrain.rveterrain".into(), terrain)
            .unwrap();
        let (revision, terrain, _) = scene.prepare_terrain_generation(slot).unwrap();
        let start = Instant::now();
        let snapshot = TerrainSnapshot::capture_data(&terrain, &|| false).unwrap();
        eprintln!(
            "BENCH snapshot={:?} compressed_bytes={}",
            start.elapsed(),
            snapshot.byte_len()
        );
        let next = terrain.clone();
        let manifest = terrain.desc().clone();
        drop(terrain);
        let start = Instant::now();
        scene
            .apply_generated_terrain(
                slot,
                "Terrain.rveterrain",
                revision,
                manifest,
                next,
                snapshot.clone(),
                snapshot,
            )
            .unwrap();
        eprintln!("BENCH apply={:?}", start.elapsed());
        let start = Instant::now();
        assert!(scene.undo());
        eprintln!("BENCH undo={:?}", start.elapsed());
        let start = Instant::now();
        assert!(scene.redo());
        eprintln!("BENCH redo={:?}", start.elapsed());
        let root =
            std::env::temp_dir().join(format!("rve-generation-bench-{}", std::process::id()));
        let start = Instant::now();
        scene.terrains.save_dirty(&root).unwrap();
        eprintln!(
            "BENCH save={:?} terrain_refs={}",
            start.elapsed(),
            Arc::strong_count(&scene.terrains.by_slot(slot).unwrap().terrain_arc())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    fn stroke_bytes(scene: &EditorScene, slot: u64) -> Vec<Vec<u8>> {
        scene
            .terrains
            .by_slot(slot)
            .unwrap()
            .terrain()
            .chunks()
            .map(|(_, c)| c.encode().unwrap())
            .collect()
    }
    fn paint_stroke(scene: &mut EditorScene, slot: u64, tool: crate::terrain_brush::Tool) {
        scene.begin_terrain_stroke(slot).unwrap();
        scene
            .update_terrain_stroke(stroke_brush(tool), [256.0, 256.0])
            .unwrap();
    }

    #[test]
    fn palette_only_compaction_is_recorded_and_undo_is_byte_exact() {
        use engine_terrain::{CHUNK_HEADER_LEN, CHUNK_UNCOMPRESSED_LEN, TerrainChunk};
        let coord = ChunkCoord::new(0, 0);
        let mut terrain = crate::terrain_brush::tests::fixture(&[coord]);
        // A valid loaded chunk may contain an unused palette id. Store it in a
        // raw Zstandard frame so this fixture needs no compression dependency.
        let mut payload = vec![0; CHUNK_UNCOMPRESSED_LEN];
        payload[..8].fill(255);
        payload[0] = 0;
        payload[1] = 1;
        let vertices = 257 * 257;
        for i in 0..vertices {
            payload[8 + vertices * 2 + i * 4] = 255;
        }
        for i in 0..256 * 256 {
            payload[8 + vertices * 10 + i * 2] = 255;
        }
        let mut encoded =
            terrain.chunk(coord).unwrap().encode().unwrap()[..CHUNK_HEADER_LEN].to_vec();
        encoded.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0xa0]);
        encoded.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        let blocks = payload.chunks(128 * 1024);
        let count = blocks.len();
        for (i, block) in blocks.enumerate() {
            let header = ((block.len() as u32) << 3) | u32::from(i + 1 == count);
            encoded.extend_from_slice(&header.to_le_bytes()[..3]);
            encoded.extend_from_slice(block);
        }
        terrain
            .replace_chunks(vec![TerrainChunk::decode(&encoded, coord).unwrap()])
            .unwrap();
        let mut scene = scene();
        let slot = scene
            .terrains
            .add_loaded("Terrain.rveterrain".into(), terrain)
            .unwrap();
        let before = stroke_bytes(&scene, slot);
        scene.begin_terrain_stroke(slot).unwrap();
        let mut brush = stroke_brush(crate::terrain_brush::Tool::PaintLayer(0));
        brush.strength = 0.0;
        scene.update_terrain_stroke(brush, [10.0, 10.0]).unwrap();
        scene.commit_terrain_stroke();
        assert_ne!(stroke_bytes(&scene, slot), before);
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
    }

    #[test]
    fn empty_stroke_preserves_redo() {
        let (mut scene, slot) = stroke_fixture();
        paint_stroke(&mut scene, slot, crate::terrain_brush::Tool::Raise);
        scene.commit_terrain_stroke();
        let after = stroke_bytes(&scene, slot);
        assert!(scene.undo());
        scene.begin_terrain_stroke(slot).unwrap();
        scene.commit_terrain_stroke();
        assert!(scene.redo());
        assert_eq!(stroke_bytes(&scene, slot), after);
    }

    #[test]
    fn failed_mcp_path_rolls_back_earlier_dabs_without_history() {
        let (mut scene, slot) = stroke_fixture();
        let before = stroke_bytes(&scene, slot);
        let undo = scene.undo.len();
        let result = scene.apply_terrain_brush_path(
            slot,
            stroke_brush(crate::terrain_brush::Tool::Raise),
            [[10.0, 10.0], [f64::INFINITY, 10.0]],
        );
        assert!(result.is_err());
        assert!(!scene.terrain_stroke_active());
        assert_eq!(scene.undo.len(), undo);
        assert_eq!(stroke_bytes(&scene, slot), before);
    }

    #[test]
    fn terrain_stroke_restores_encoded_seam_palettes_and_foliage() {
        use crate::terrain_brush::Tool;
        let (mut scene, slot) = stroke_fixture();
        for tool in [
            Tool::Raise,
            Tool::PaintLayer(3),
            Tool::PaintFoliage(0),
            Tool::EraseFoliage,
        ] {
            let before = stroke_bytes(&scene, slot);
            paint_stroke(&mut scene, slot, tool);
            let after = stroke_bytes(&scene, slot);
            assert_ne!(before, after);
            assert!(scene.undo()); // Undo commits the active stroke first.
            assert_eq!(stroke_bytes(&scene, slot), before);
            assert!(scene.redo());
            assert_eq!(stroke_bytes(&scene, slot), after);
        }
        let size: usize = scene
            .undo
            .iter()
            .filter_map(|h| h.terrain_edit.as_ref())
            .map(|e| match e {
                TerrainEdit::Stroke { before, after, .. } => {
                    before.iter().chain(after).map(|(_, b)| b.len()).sum()
                }
                _ => 0,
            })
            .sum();
        // Extrapolate this fixture to the maximum history and chunk count.
        assert!(size / 4 * 16 * MAX_UNDO_DEPTH < 256 * 1024 * 1024);
    }

    #[test]
    fn terrain_stroke_palette_slot_reuse_and_frame_do_not_split_history() {
        use crate::terrain_brush::Tool;
        let mut scene = scene();
        let mut desc = TerrainDesc::new(
            (0..4)
                .map(|id| TerrainLayer::new(id, format!("Layer {id}"), "a.png"))
                .collect(),
        );
        desc.chunks = vec![ChunkCoord::new(0, 0)];
        let mut terrain = Terrain::new(desc).unwrap();
        terrain.set_layer_weight(10, 10, 1, 100).unwrap();
        let slot = scene
            .terrains
            .add_loaded("Terrain.rveterrain".into(), terrain)
            .unwrap();
        let before = stroke_bytes(&scene, slot);
        scene.begin_terrain_stroke(slot).unwrap();
        scene
            .update_terrain_stroke(stroke_brush(Tool::PaintLayer(2)), [10.0, 10.0])
            .unwrap();
        assert!(
            !scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .chunk(ChunkCoord::new(0, 0))
                .unwrap()
                .palette()
                .contains(&1)
        );
        let mut publisher = FakeTerrainPublisher::default();
        publisher.frame(&mut scene);
        assert!(scene.stroke.is_some());
        scene
            .update_terrain_stroke(stroke_brush(Tool::PaintLayer(3)), [10.0, 10.0])
            .unwrap();
        let after = stroke_bytes(&scene, slot);
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        assert!(scene.redo());
        assert_eq!(stroke_bytes(&scene, slot), after);
    }

    #[test]
    fn terrain_stroke_save_mid_stroke_then_undo_is_dirty() {
        let (mut scene, slot) = stroke_fixture();
        let before = stroke_bytes(&scene, slot);
        paint_stroke(&mut scene, slot, crate::terrain_brush::Tool::Raise);
        let root = std::env::temp_dir().join(format!("rve-stroke-save-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        scene
            .save(&root.join("main.rvescene"), path("main.rvescene"))
            .unwrap();
        scene.terrains_mut().save_dirty(&root).unwrap();
        assert!(scene.stroke.is_none());
        assert!(!scene.is_dirty());
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        assert!(scene.is_dirty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn terrain_stroke_mixed_history_and_depth_limit() {
        use crate::terrain_brush::Tool;
        let (mut scene, slot) = stroke_fixture();
        let before = stroke_bytes(&scene, slot);
        paint_stroke(&mut scene, slot, Tool::Raise);
        scene
            .edit(None, |doc| {
                doc.objects[0].id = "changed".into();
                Ok(())
            })
            .unwrap();
        let middle = stroke_bytes(&scene, slot);
        paint_stroke(&mut scene, slot, Tool::Raise);
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), middle);
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), middle);
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        for _ in 0..MAX_UNDO_DEPTH + 2 {
            paint_stroke(&mut scene, slot, Tool::Raise);
            scene.commit_terrain_stroke();
        }
        assert_eq!(scene.undo.len(), MAX_UNDO_DEPTH);
    }

    #[test]
    fn terrain_stroke_reload_barrier_and_rename() {
        let (mut scene, slot) = stroke_fixture();
        let root = std::env::temp_dir().join(format!("rve-stroke-reload-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let desc = scene
            .terrains
            .by_slot(slot)
            .unwrap()
            .terrain()
            .desc()
            .clone();
        scene
            .terrains
            .apply_edit(
                &TerrainEdit::SetManifest {
                    slot,
                    before: desc.clone(),
                    after: desc,
                },
                true,
            )
            .unwrap();
        scene.terrains_mut().save_dirty(&root).unwrap();
        let before = stroke_bytes(&scene, slot);
        paint_stroke(&mut scene, slot, crate::terrain_brush::Tool::Raise);
        let remap = crate::asset_refs::PathRemap::new("Terrain.rveterrain", "World.rveterrain");
        scene.follow_rename(&remap, true).unwrap();
        scene.remap_asset_paths(&remap, false).unwrap();
        assert!(scene.stroke.is_none());
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        assert_eq!(
            scene.terrains.by_slot(slot).unwrap().path(),
            "World.rveterrain"
        );
        assert!(scene.redo());
        // Rename back to the fixture file before the external reload.
        let remap = crate::asset_refs::PathRemap::new("World.rveterrain", "Terrain.rveterrain");
        scene.follow_rename(&remap, true).unwrap();
        scene.remap_asset_paths(&remap, false).unwrap();
        paint_stroke(&mut scene, slot, crate::terrain_brush::Tool::Raise);
        scene.reload_terrain_from_disk(slot, &root).unwrap();
        assert!(scene.stroke.is_none());
        assert!(!scene.can_undo());
        assert!(!scene.can_redo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remove_foliage_type_history_recreates_renderer_resource() {
        let (mut scene, slot) = stroke_fixture();
        paint_stroke(
            &mut scene,
            slot,
            crate::terrain_brush::Tool::PaintFoliage(0),
        );
        scene.commit_terrain_stroke();
        let before = stroke_bytes(&scene, slot);
        let entry = scene.terrains.iter_mut().next().unwrap();
        entry
            .sync_render(None, |_| {
                Ok::<_, String>(crate::terrain_edit::TerrainPublication::Published {
                    resource: (),
                    complete: true,
                })
            })
            .unwrap();
        let revision = entry.revision();
        scene
            .remove_terrain_foliage_type_by_path("Terrain.rveterrain", 0)
            .unwrap();
        assert!(
            scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .desc()
                .foliage_types
                .is_empty()
        );
        let entry = scene.terrains.iter_mut().next().unwrap();
        assert!(entry.manifest_render_dirty());
        assert!(
            entry
                .sync_render(Some(revision), |entry| {
                    assert!(entry.manifest_render_dirty());
                    Ok::<_, String>(crate::terrain_edit::TerrainPublication::Published {
                        resource: (),
                        complete: true,
                    })
                })
                .unwrap()
                .is_some()
        );
        assert!(scene.undo());
        assert_eq!(stroke_bytes(&scene, slot), before);
        assert!(scene.redo());
        assert!(
            scene
                .terrains
                .by_slot(slot)
                .unwrap()
                .terrain()
                .desc()
                .foliage_types
                .is_empty()
        );
    }

    fn terrain_scene() -> (EditorScene, String, FakeTerrainPublisher) {
        let mut scene = scene();
        let id = scene
            .create_terrain(
                path("Terrain.rveterrain"),
                path("default.png"),
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        let mut publisher = FakeTerrainPublisher::default();
        publisher.frame(&mut scene);
        (scene, id, publisher)
    }

    #[test]
    fn terrain_physics_settings_undo_and_register_material() {
        let (mut scene, id, _) = terrain_scene();
        scene.set_terrain_physics(&id, false, None).unwrap();
        scene
            .set_terrain_physics(&id, false, Some(path("ground.rvephysmat")))
            .unwrap();
        assert!(
            scene
                .view()
                .assets
                .iter()
                .any(|asset| asset.path == path("ground.rvephysmat"))
        );
        let terrain = scene.object(&id).unwrap().terrain.as_ref().unwrap();
        assert!(!terrain.collides);
        assert_eq!(terrain.physics_material, Some(path("ground.rvephysmat")));
        assert!(scene.undo());
        let terrain = scene.object(&id).unwrap().terrain.as_ref().unwrap();
        assert!(!terrain.collides);
        assert!(terrain.physics_material.is_none());
        assert!(scene.undo());
        assert!(
            scene
                .object(&id)
                .unwrap()
                .terrain
                .as_ref()
                .unwrap()
                .collides
        );
        assert!(scene.redo());
        assert!(scene.redo());
        assert!(
            scene
                .set_terrain_physics(&id, true, Some(path("wrong.png")))
                .is_err()
        );
        assert!(
            !scene
                .object(&id)
                .unwrap()
                .terrain
                .as_ref()
                .unwrap()
                .collides
        );
    }

    #[test]
    fn failed_publish_keeps_edit_and_binding_until_manual_retry() {
        let (mut scene, id, mut publisher) = terrain_scene();
        let previous = publisher.published.clone().unwrap();
        let added = engine_terrain::ChunkCoord::new(1, 0);
        scene.add_terrain_chunk(&id, added).unwrap();
        publisher.fail_next = true;
        for _ in 0..4 {
            publisher.frame(&mut scene);
        }
        assert_eq!(publisher.attempts, 2);
        assert_eq!(publisher.published.as_ref(), Some(&previous));
        let entry = scene.terrain_for_object(&id).unwrap();
        assert_eq!(entry.render_error(), Some("recreation failed"));
        assert!(entry.is_dirty());
        assert!(entry.terrain().chunk(added).is_some());
        assert!(entry.changed_chunks().contains(&added));

        scene
            .terrains_mut()
            .iter_mut()
            .next()
            .unwrap()
            .retry_render();
        publisher.frame(&mut scene);
        assert_eq!(publisher.attempts, 3);
        let entry = scene.terrain_for_object(&id).unwrap();
        assert_eq!(publisher.published.as_ref(), Some(entry.terrain()));
        assert!(entry.render_error().is_none());
        assert!(scene.undo());
        assert_eq!(scene.terrain_for_object(&id).unwrap().terrain(), &previous);
    }

    #[test]
    fn next_terrain_change_retries_failed_publication() {
        let (mut scene, id, mut publisher) = terrain_scene();
        publisher.fail_next = true;
        for x in [1, 2] {
            scene
                .add_terrain_chunk(&id, engine_terrain::ChunkCoord::new(x, 0))
                .unwrap();
            publisher.frame(&mut scene);
        }
        let entry = scene.terrain_for_object(&id).unwrap();
        assert_eq!(publisher.attempts, 3);
        assert_eq!(entry.desc().chunks.len(), 3);
        assert_eq!(publisher.published.as_ref(), Some(entry.terrain()));
        assert!(entry.render_error().is_none());
    }

    #[test]
    fn failed_publish_after_undo_and_save_keeps_disk_state_clean() {
        let (mut scene, id, mut publisher) = terrain_scene();
        let directory = TempDir::new();
        let root = directory.0.join("Assets");
        std::fs::create_dir_all(&root).unwrap();
        let file = directory.0.join("main.rvescene");
        scene
            .add_terrain_chunk(&id, engine_terrain::ChunkCoord::new(1, 0))
            .unwrap();
        publisher.frame(&mut scene);
        assert!(scene.undo());
        scene.terrains_mut().save_dirty(&root).unwrap();
        scene.save(&file, path("main.rvescene")).unwrap();
        publisher.fail_next = true;
        publisher.frame(&mut scene);
        assert!(!scene.is_dirty());
        assert!(scene.can_redo());
        let entry = scene.terrain_for_object(&id).unwrap();
        assert!(entry.render_error().is_some());
        let saved = entry.terrain().clone();
        assert_eq!(saved.desc().chunks.len(), 1);
        scene.load_terrains(&root).unwrap();
        assert_eq!(scene.terrain_for_object(&id).unwrap().terrain(), &saved);
    }

    #[test]
    fn failed_publish_after_redo_preserves_rename_in_same_frame() {
        let (mut scene, id, mut publisher) = terrain_scene();
        let added = engine_terrain::ChunkCoord::new(1, 0);
        scene.add_terrain_chunk(&id, added).unwrap();
        assert!(scene.undo());
        publisher.frame(&mut scene);
        assert!(scene.redo());
        scene.change_id(&id, "renamed").unwrap();
        publisher.fail_next = true;
        publisher.frame(&mut scene);
        assert!(scene.object(&id).is_none());
        let entry = scene.terrain_for_object("renamed").unwrap();
        assert!(entry.render_error().is_some());
        assert!(entry.terrain().chunk(added).is_some());
        assert!(scene.undo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_some()
        );
        assert!(scene.undo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_none()
        );
    }
    #[test]
    fn scene_reload_keeps_existing_terrain_slots_by_path() {
        let directory = TempDir::new();
        let assets_root = directory.0.join("Assets");
        std::fs::create_dir_all(&assets_root).unwrap();
        let scene_file = directory.0.join("main.rvescene");
        let mut scene = scene();

        let terrain_b = path("Z-Terrain.rveterrain");
        let layer_b = path("Z-Terrain.layers/default.png");
        scene
            .create_terrain(
                terrain_b,
                layer_b,
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        let slot_b = scene
            .terrains()
            .slot_for_path("Z-Terrain.rveterrain")
            .unwrap();
        let terrain_a = path("A-Terrain.rveterrain");
        let layer_a = path("A-Terrain.layers/default.png");
        scene
            .create_terrain(
                terrain_a,
                layer_a,
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        let slot_a = scene
            .terrains()
            .slot_for_path("A-Terrain.rveterrain")
            .unwrap();

        scene.terrains_mut().save_dirty(&assets_root).unwrap();
        scene.save(&scene_file, path("main.rvescene")).unwrap();
        let mut text = std::fs::read_to_string(&scene_file).unwrap();
        text.insert_str(0, "# external comment\n");
        scene.reload_from_disk(&text, &assets_root).unwrap();

        assert_eq!(
            scene.terrains().slot_for_path("Z-Terrain.rveterrain"),
            Some(slot_b)
        );
        assert_eq!(
            scene.terrains().slot_for_path("A-Terrain.rveterrain"),
            Some(slot_a)
        );
        assert!(!scene.can_undo());
        assert!(!scene.can_redo());
    }

    #[test]
    fn scene_reload_discards_terrain_history_and_publishes_disk_state() {
        let directory = TempDir::new();
        let assets_root = directory.0.join("Assets");
        std::fs::create_dir_all(&assets_root).unwrap();
        let scene_file = directory.0.join("main.rvescene");
        let mut scene = scene();
        let id = scene
            .create_terrain(
                path("Terrain.rveterrain"),
                path("Terrain.layers/default.png"),
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        scene.terrains_mut().save_dirty(&assets_root).unwrap();
        scene.save(&scene_file, path("main.rvescene")).unwrap();

        let mut publisher = FakeTerrainPublisher::default();
        let saved = scene.terrain_for_object(&id).unwrap().terrain().clone();
        scene
            .add_terrain_chunk(&id, engine_terrain::ChunkCoord::new(1, 0))
            .unwrap();
        scene
            .add_terrain_chunk(&id, engine_terrain::ChunkCoord::new(2, 0))
            .unwrap();
        assert!(scene.undo());
        assert!(scene.can_undo() && scene.can_redo());
        publisher.frame(&mut scene);
        assert_ne!(publisher.published.as_ref(), Some(&saved));
        let revision = scene.terrain_for_object(&id).unwrap().revision();

        let text = scene.document.to_toml().unwrap();
        scene.reload_from_disk(&text, &assets_root).unwrap();
        let loaded = scene.terrain_for_object(&id).unwrap();
        assert_ne!(loaded.revision(), revision);
        assert!(loaded.manifest_render_dirty());
        publisher.frame(&mut scene);
        assert_eq!(publisher.published.as_ref(), Some(&saved));
        assert!(!scene.undo());
        scene.terrains_mut().save_dirty(&assets_root).unwrap();
        assert!(!scene.redo());
        scene.terrains_mut().save_dirty(&assets_root).unwrap();
        scene.load_terrains(&assets_root).unwrap();
        assert_eq!(scene.terrain_for_object(&id).unwrap().terrain(), &saved);
    }

    #[test]
    fn failed_publish_after_layer_rename_keeps_new_path_dirty_until_save() {
        let directory = TempDir::new();
        let root = directory.0.join("Assets");
        std::fs::create_dir_all(&root).unwrap();
        let mut scene = scene();
        let id = scene
            .create_terrain(
                path("Terrain.rveterrain"),
                path("default.png"),
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        scene.terrains_mut().save_dirty(&root).unwrap();
        let mut publisher = FakeTerrainPublisher::default();
        publisher.frame(&mut scene);

        std::fs::rename(root.join("default.png"), root.join("new.png")).unwrap();
        let remap = crate::asset_refs::PathRemap::new("default.png", "new.png");
        scene.follow_rename(&remap, true).unwrap();
        scene.remap_asset_paths(&remap, false).unwrap();
        publisher.fail_next = true;
        publisher.frame(&mut scene);
        let restored = scene.terrain_for_object(&id).unwrap();
        assert_eq!(restored.terrain().desc().layers[0].albedo, "/new.png");
        assert!(restored.is_dirty());
        scene.terrains_mut().save_dirty(&root).unwrap();
        scene.load_terrains(&root).unwrap();
        let reopened = scene.terrain_for_object(&id).unwrap();
        assert_eq!(reopened.terrain().desc().layers[0].albedo, "/new.png");
        assert!(!reopened.is_dirty());
    }

    #[test]
    fn terrain_manifest_edits_coalesce_and_layer_removal_undoes_with_chunk_weights() {
        use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};

        let mut desc = TerrainDesc::new(vec![
            TerrainLayer::new(0, "Grass", "grass.png"),
            TerrainLayer::new(1, "Rock", "rock.png"),
        ]);
        desc.chunks.push(ChunkCoord::new(0, 0));
        let initial = Terrain::new(desc.clone()).unwrap();
        let initial_chunk = initial.chunk(ChunkCoord::new(0, 0)).unwrap().clone();
        let mut scene = scene();
        scene
            .terrains_mut()
            .add_loaded("terrain.rveterrain".to_owned(), initial.clone())
            .unwrap();

        let mut first = desc.clone();
        first.layers[0].name = "Ground".to_owned();
        scene
            .set_terrain_manifest_by_path("terrain.rveterrain", first, Some("terrain/manifest"))
            .unwrap();
        let mut latest = desc.clone();
        latest.layers[0].name = "Ground".to_owned();
        latest.layers[0].tiling = 2.0;
        scene
            .set_terrain_manifest_by_path(
                "terrain.rveterrain",
                latest.clone(),
                Some("terrain/manifest"),
            )
            .unwrap();
        assert!(scene.undo());
        assert_eq!(
            scene
                .terrains()
                .by_path("terrain.rveterrain")
                .unwrap()
                .terrain(),
            &initial
        );
        assert!(scene.redo());
        assert_eq!(
            scene
                .terrains()
                .by_path("terrain.rveterrain")
                .unwrap()
                .terrain()
                .desc(),
            &latest
        );

        scene
            .remove_terrain_layer_by_path("terrain.rveterrain", 0)
            .unwrap();
        let after_remove = scene
            .terrains()
            .by_path("terrain.rveterrain")
            .unwrap()
            .terrain()
            .clone();
        assert_eq!(after_remove.desc().layers.len(), 1);
        assert!(scene.undo());
        let restored = scene
            .terrains()
            .by_path("terrain.rveterrain")
            .unwrap()
            .terrain();
        assert_eq!(restored.desc(), &latest);
        assert_eq!(
            restored.chunk(ChunkCoord::new(0, 0)).unwrap(),
            &initial_chunk
        );
    }

    #[test]
    fn terrain_creation_and_chunk_controls_share_undo_history() {
        let mut scene = scene();
        let path = VirtualPath::parse("Terrains/Created.rveterrain").unwrap();
        let albedo = VirtualPath::parse("Terrains/Created.png").unwrap();
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        let id = scene
            .create_terrain(path.clone(), albedo.clone(), png.clone(), [2.0, 0.0, 3.0])
            .unwrap();
        let terrain = scene.terrain_for_object(&id).unwrap();
        assert_eq!(terrain.path(), path.as_str());
        assert_eq!(terrain.desc().chunks, [ChunkCoord::new(0, 0)]);
        assert_eq!(terrain.created_file(albedo.as_str()), Some(png.as_slice()));
        assert!(scene.object(&id).unwrap().terrain.is_some());
        assert!(scene.undo());
        assert!(scene.object(&id).is_none());
        assert!(scene.terrains().by_path(path.as_str()).is_none());
        assert!(scene.redo());

        let added = ChunkCoord::new(-1, 2);
        scene.add_terrain_chunk(&id, added).unwrap();
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_some()
        );
        assert!(scene.undo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_none()
        );
        assert!(scene.redo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_some()
        );

        scene
            .remove_terrain_chunk(&id, ChunkCoord::new(0, 0))
            .unwrap();
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(ChunkCoord::new(0, 0))
                .is_none()
        );
        assert!(scene.undo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(ChunkCoord::new(0, 0))
                .is_some()
        );
        assert!(scene.redo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(ChunkCoord::new(0, 0))
                .is_none()
        );
    }

    #[test]
    fn rename_remaps_terrain_history_before_undo_redo_and_save() {
        use engine_terrain::ChunkCoord;

        let root = std::env::temp_dir().join(format!(
            "rve-editor-terrain-rename-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let assets_root = root.join("Assets");
        std::fs::create_dir_all(&assets_root).unwrap();
        let old_terrain = VirtualPath::parse("Terrains/Island.rveterrain").unwrap();
        let old_png = VirtualPath::parse("Terrains/Island.layers/default.png").unwrap();
        let mut scene = scene();
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        let id = scene
            .create_terrain(old_terrain, old_png, png.clone(), [0.0; 3])
            .unwrap();

        let terrain_rename = crate::asset_refs::PathRemap::new(
            "Terrains/Island.rveterrain",
            "Terrains/World.rveterrain",
        );
        scene.follow_rename(&terrain_rename, true).unwrap();
        assert!(scene.remap_asset_paths(&terrain_rename, false).unwrap());
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().path(),
            "Terrains/World.rveterrain"
        );

        let added = ChunkCoord::new(1, 0);
        scene.add_terrain_chunk(&id, added).unwrap();
        let png_rename = crate::asset_refs::PathRemap::new(
            "Terrains/Island.layers/default.png",
            "Terrains/World.layers/base-color.png",
        );
        scene.follow_rename(&png_rename, true).unwrap();
        assert!(scene.remap_asset_paths(&png_rename, false).unwrap());
        assert_eq!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .desc()
                .layers[0]
                .albedo,
            "/Terrains/World.layers/base-color.png"
        );
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .created_file("Terrains/World.layers/base-color.png")
                .is_some()
        );

        assert!(scene.undo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_none()
        );
        assert_eq!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .desc()
                .layers[0]
                .albedo,
            "/Terrains/World.layers/base-color.png"
        );
        assert!(scene.redo());
        assert!(
            scene
                .terrain_for_object(&id)
                .unwrap()
                .terrain()
                .chunk(added)
                .is_some()
        );

        assert!(scene.undo());
        assert!(scene.undo());
        assert!(
            scene
                .terrains()
                .by_path("Terrains/World.rveterrain")
                .is_none()
        );
        assert!(scene.redo());
        let recreated = scene.terrain_for_object(&id).unwrap();
        assert_eq!(recreated.path(), "Terrains/World.rveterrain");
        assert_eq!(
            recreated.terrain().desc().layers[0].albedo,
            "/Terrains/World.layers/base-color.png"
        );
        assert!(
            recreated
                .created_file("Terrains/World.layers/base-color.png")
                .is_some()
        );

        scene.terrains_mut().save_dirty(&assets_root).unwrap();
        let scene_path = VirtualPath::parse("main.rvescene").unwrap();
        scene
            .save(&assets_root.join("main.rvescene"), scene_path)
            .unwrap();
        let manifest =
            std::fs::read_to_string(assets_root.join("Terrains/World.rveterrain")).unwrap();
        assert!(manifest.contains("/Terrains/World.layers/base-color.png"));
        let saved_scene = std::fs::read_to_string(assets_root.join("main.rvescene")).unwrap();
        assert!(saved_scene.contains("/Terrains/World.rveterrain"));
        assert!(
            assets_root
                .join("Terrains/World.layers/base-color.png")
                .is_file()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn continuous_edit_occupies_one_history_entry_until_finished() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        for x in [1.0, 2.0, 3.0] {
            scene
                .set_transforms(&[(id.clone(), moved(x))], Some("drag"))
                .unwrap();
        }
        assert_eq!(position(&scene, &id)[0], 3.0);
        scene.end_continuous_edit();
        scene
            .set_transforms(&[(id.clone(), moved(4.0))], Some("drag"))
            .unwrap();
        assert!(scene.undo());
        assert_eq!(position(&scene, &id)[0], 3.0);
        assert!(scene.undo());
        assert_eq!(position(&scene, &id)[0], 0.0);
    }

    #[test]
    fn history_depth_is_bounded() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        for step in 0..(MAX_UNDO_DEPTH + 10) {
            scene
                .set_transforms(&[(id.clone(), moved(step as f32))], None)
                .unwrap();
        }
        let mut undone = 0;
        while scene.undo() {
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO_DEPTH);
    }

    #[test]
    fn long_ids_stay_within_the_schema_limit() {
        let mut document = scene().document;
        let long = "x".repeat(100);
        let first = unique_id(&document, &long, &HashSet::new());
        assert_eq!(first.len(), MAX_ID_LENGTH);
        document.objects[0].id = first.clone();
        let second = unique_id(&document, &long, &HashSet::new());
        assert_eq!(second.len(), MAX_ID_LENGTH);
        assert_ne!(first, second);
        assert_eq!(unique_id(&document, "", &HashSet::new()), "object");
    }

    #[test]
    fn selection_toggles_adds_and_keeps_the_last_object_active() {
        let mut scene = scene();
        scene.select(Some("camera"));
        scene.add_to_selection("sun");
        assert_eq!(scene.selected_ids(), ["camera", "sun"]);
        assert_eq!(scene.selection(), Some("sun"));
        // Повторное добавление делает объект активным, а не дублирует его.
        scene.add_to_selection("camera");
        assert_eq!(scene.selected_ids(), ["sun", "camera"]);
        scene.toggle_selection("camera");
        assert_eq!(scene.selected_ids(), ["sun"]);
        scene.toggle_selection("missing");
        assert_eq!(scene.selected_ids(), ["sun"]);
        scene.select(None);
        assert!(scene.selected_ids().is_empty());
    }

    #[test]
    fn group_delete_skips_descendants_of_selected_parents_and_is_one_undo_step() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        let other = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.select(Some(&child));
        scene.add_to_selection(&parent);
        scene.add_to_selection(&other);
        assert_eq!(scene.selection_roots(), [parent.clone(), other.clone()]);
        scene.delete_selection().unwrap();
        assert_eq!(scene.document().objects.len(), 2);
        assert!(scene.selected_ids().is_empty());
        assert!(scene.undo());
        for id in [&parent, &child, &other] {
            assert!(scene.object(id).is_some());
        }
    }

    #[test]
    fn failed_group_delete_changes_nothing() {
        let mut scene = scene();
        let empty = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.add_to_selection("camera");
        assert!(scene.delete_selection().is_err());
        assert!(scene.object(&empty).is_some());
        assert_eq!(scene.selected_ids(), [empty, "camera".to_owned()]);
    }

    #[test]
    fn group_duplicate_copies_each_subtree_once_and_selects_the_copies() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        scene.select(Some(&parent));
        scene.add_to_selection(&child);
        scene.add_to_selection("camera");
        let copies = scene.duplicate_selection().unwrap();
        assert_eq!(copies.len(), 2);
        assert_eq!(scene.selected_ids(), copies.as_slice());
        // Родитель, его ребёнок и камера — по одной копии.
        assert_eq!(scene.document().objects.len(), 4 + 3);
        // Копии корней идут в порядке документа: камера раньше нового родителя.
        let parent_copy = copies
            .iter()
            .find(|id| scene.object(id).unwrap().camera.is_none())
            .unwrap();
        let copied_child = scene
            .document()
            .objects
            .iter()
            .filter(|object| object.parent.as_ref() == Some(parent_copy))
            .count();
        assert_eq!(copied_child, 1);
        assert!(scene.undo());
        assert_eq!(scene.document().objects.len(), 4);
    }

    #[test]
    fn selection_follows_id_changes_and_undo() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.add_to_selection("camera");
        scene.change_id(&id, "renamed").unwrap();
        assert_eq!(scene.selected_ids(), ["renamed", "camera"]);
        // Отмена переименования убирает из выделения id, которого больше нет.
        assert!(scene.undo());
        assert_eq!(scene.selected_ids(), ["camera"]);
    }

    #[test]
    fn group_transform_edit_is_atomic() {
        let mut scene = scene();
        let a = scene.create_object(&NewObject::Empty, None).unwrap();
        let invalid = SceneTransform {
            position: [f32::NAN, 0.0, 0.0].into(),
            ..SceneTransform::default()
        };
        let result = scene.set_transforms(
            &[(a.clone(), moved(1.0)), ("camera".to_owned(), invalid)],
            None,
        );
        assert!(result.is_err());
        assert_eq!(position(&scene, &a)[0], 0.0);
        scene
            .set_transforms(
                &[(a.clone(), moved(2.0)), ("sun".to_owned(), moved(3.0))],
                None,
            )
            .unwrap();
        assert_eq!(position(&scene, &a)[0], 2.0);
        assert_eq!(position(&scene, "sun")[0], 3.0);
        assert!(scene.undo());
        assert_eq!(position(&scene, &a)[0], 0.0);
    }

    #[test]
    fn clipboard_objects_paste_into_another_scene_with_new_ids_and_assets() {
        let mut source = scene();
        let parent = source
            .create_object(
                &NewObject::Mesh(path("/models/a.fbx"), [1.0, 0.0, 0.0].into()),
                None,
            )
            .unwrap();
        source
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        source
            .add_lite_script(&parent, path("/scripts/spin.lua"))
            .unwrap();
        let text =
            objects_to_clipboard(&source.subtrees(std::slice::from_ref(&parent)).unwrap()).unwrap();

        let mut target = scene();
        let objects = objects_from_clipboard(&text).unwrap().unwrap();
        let pasted = target.insert_copies(objects.clone()).unwrap();
        assert_eq!(pasted, std::slice::from_ref(&parent));
        let assets = target
            .document()
            .assets
            .iter()
            .map(|asset| asset.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(assets, ["models/a.fbx", "scripts/spin.lua"]);
        // Повторная вставка в ту же сцену получает свободные id и своего ребёнка.
        let again = target.insert_copies(objects).unwrap();
        assert_ne!(again, pasted);
        assert_eq!(target.selected_ids(), again.as_slice());
        let children = target
            .document()
            .objects
            .iter()
            .filter(|object| object.parent.as_ref() == Some(&again[0]))
            .count();
        assert_eq!(children, 1);
        assert_eq!(target.document().objects.len(), 2 + 4);
    }

    #[test]
    fn pasted_roots_keep_an_existing_parent_and_invalid_pastes_are_rejected() {
        let mut scene = scene();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let child = scene
            .create_object(&NewObject::Empty, Some(&parent))
            .unwrap();
        let copies = scene
            .insert_copies(scene.subtrees(&[child]).unwrap())
            .unwrap();
        assert_eq!(
            scene.object(&copies[0]).unwrap().parent.as_ref(),
            Some(&parent)
        );

        let light = scene.subtrees(&["sun".to_owned()]).unwrap();
        let before = scene.document().objects.len();
        let error = scene.insert_copies(light).unwrap_err();
        assert!(error.contains("directional_light"), "{error}");
        assert_eq!(scene.document().objects.len(), before);

        assert!(objects_from_clipboard("plain text").is_none());
        assert!(objects_from_clipboard("{\"other\": 1}").is_none());
        assert!(
            objects_from_clipboard("{\"rve_editor_objects\": 5}")
                .unwrap()
                .is_err()
        );
    }

    fn prefab_loader(prefab: &'static str) -> PrefabLoader {
        Rc::new(move |path| SceneDocument::parse_prefab(format!("/{}", path.as_str()), prefab))
    }

    #[test]
    fn scene_prefab_assets_add_and_remove_as_undoable_steps() {
        let mut scene = scene();
        let bullet = path("/prefabs/bullet.rveprefab");
        scene.add_scene_prefab(bullet.clone()).unwrap();
        assert_eq!(scene.document().assets.len(), 1);
        assert!(scene.add_scene_prefab(bullet.clone()).is_err());
        assert!(scene.add_scene_prefab(path("/models/a.fbx")).is_err());
        assert_eq!(scene.document().assets.len(), 1);

        scene.remove_scene_prefab(&bullet).unwrap();
        assert!(scene.document().assets.is_empty());
        assert!(scene.remove_scene_prefab(&bullet).is_err());
        assert!(scene.remove_scene_prefab(&path("/models/a.fbx")).is_err());

        assert!(scene.undo());
        assert_eq!(scene.document().assets[0].path, bullet);
        assert!(scene.redo());
        assert!(scene.document().assets.is_empty());
    }

    #[test]
    fn scene_prefab_used_by_an_instance_cannot_be_removed() {
        let mut scene = scene();
        scene
            .set_prefab_loader(prefab_loader("[[objects]]\nid = \"frame\"\n"))
            .unwrap();
        let door = path("/prefabs/door.rveprefab");
        scene
            .create_object(&NewObject::Prefab(door.clone(), [0.0; 3].into()), None)
            .unwrap();
        let revision = scene.revision();

        assert!(scene.remove_scene_prefab(&door).is_err());
        assert_eq!(scene.revision(), revision);
        assert!(
            scene
                .document()
                .assets
                .iter()
                .any(|asset| asset.path == door)
        );
    }

    #[test]
    fn scene_prefab_archive_and_max_instances_are_validated_and_undoable() {
        let mut scene = scene();
        let bullet = path("/prefabs/bullet.rveprefab");
        scene.add_scene_prefab(bullet.clone()).unwrap();
        let asset = |scene: &EditorScene| scene.document().assets[0].clone();

        scene
            .set_scene_prefab_archive(&bullet, Some("weapons".to_owned()))
            .unwrap();
        scene
            .set_scene_prefab_max_instances(&bullet, Some(100))
            .unwrap();
        assert_eq!(asset(&scene).archive.as_deref(), Some("weapons"));
        assert_eq!(asset(&scene).max_instances, Some(100));

        for archive in ["shared", "base", "bad name"] {
            let archive = Some(archive.to_owned());
            assert!(scene.set_scene_prefab_archive(&bullet, archive).is_err());
        }
        assert!(
            scene
                .set_scene_prefab_max_instances(&bullet, Some(0))
                .is_err()
        );
        assert!(
            scene
                .set_scene_prefab_max_instances(&path("/models/a.fbx"), Some(1))
                .is_err()
        );
        assert_eq!(asset(&scene).archive.as_deref(), Some("weapons"));
        assert_eq!(asset(&scene).max_instances, Some(100));

        assert!(scene.undo());
        assert_eq!(asset(&scene).max_instances, None);
        assert_eq!(asset(&scene).archive.as_deref(), Some("weapons"));
        assert!(scene.undo());
        assert_eq!(asset(&scene).archive, None);
        assert!(scene.redo());
        assert!(scene.redo());
        assert_eq!(asset(&scene).max_instances, Some(100));
    }

    #[test]
    fn scene_prefab_assets_serialize_without_extra_fields() {
        let mut scene = scene();
        let bullet = path("/prefabs/bullet.rveprefab");
        scene.add_scene_prefab(bullet.clone()).unwrap();
        let text = scene.document().to_toml().unwrap();
        assert!(!text.contains("archive"), "{text}");
        assert!(!text.contains("max_instances"), "{text}");

        scene
            .set_scene_prefab_max_instances(&bullet, Some(7))
            .unwrap();
        let text = scene.document().to_toml().unwrap();
        assert!(text.contains("max_instances = 7"), "{text}");
        assert!(!text.contains("archive"), "{text}");
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rve-editor-scene-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn save_writes_a_parseable_file_and_leaves_no_temporary() {
        let directory = TempDir::new();
        let file = directory.0.join("a.rvescene");
        let mut scene = scene();
        scene.create_object(&NewObject::Empty, None).unwrap();
        scene.save(&file, path("/a.rvescene")).unwrap();
        assert!(!scene.is_dirty());
        assert_eq!(scene.path().unwrap().as_str(), "a.rvescene");
        assert_eq!(scene.document().source_label(), "a.rvescene");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
        let reopened = EditorScene::parse(
            path("/a.rvescene"),
            &fs::read_to_string(&file).unwrap(),
            no_prefabs(),
        )
        .unwrap();
        assert_eq!(reopened.document().objects.len(), 3);
    }

    #[test]
    fn save_keeps_comments_of_the_opened_file() {
        let original = include_str!("../../examples/demo-game/Assets/scenes/physics.rvescene");
        let comments = original
            .lines()
            .filter(|line| line.contains('#'))
            .collect::<Vec<_>>();
        assert!(comments.len() > 5);
        let directory = TempDir::new();
        let file = directory.0.join("physics.rvescene");
        let mut scene =
            EditorScene::parse(path("/physics.rvescene"), original, no_prefabs()).unwrap();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene.save(&file, path("/physics.rvescene")).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        for comment in &comments {
            assert!(saved.contains(comment), "{comment:?} потерян:\n{saved}");
        }
        assert!(saved.contains(&format!("id = \"{id}\"")));

        // Повторное сохранение без правок не меняет файл.
        scene.save(&file, path("/physics.rvescene")).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    }

    #[test]
    fn failed_save_keeps_the_scene_dirty_and_the_previous_path() {
        let directory = TempDir::new();
        let missing = directory.0.join("missing/a.rvescene");
        let mut scene = scene();
        scene.create_object(&NewObject::Empty, None).unwrap();
        assert!(scene.save(&missing, path("/a.rvescene")).is_err());
        assert!(scene.is_dirty());
        assert!(scene.path().is_none());
    }

    #[test]
    fn demo_scene_survives_a_save_round_trip() {
        let source = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game/Assets/scenes/main.rvescene"
        );
        let directory = TempDir::new();
        let file = directory.0.join("main.rvescene");
        let label = path("/scenes/main.rvescene");
        let project = crate::project::OpenProject::open(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game"
        )))
        .unwrap();
        let original = EditorScene::parse(
            label.clone(),
            &fs::read_to_string(source).unwrap(),
            project.prefab_loader(),
        )
        .unwrap();
        let expected = original.document().to_toml().unwrap();
        let mut scene = original;
        scene.save(&file, label.clone()).unwrap();
        let saved = fs::read_to_string(&file).unwrap();
        let source_text = fs::read_to_string(source).unwrap();
        assert_eq!(saved, source_text, "сохранение без правок не меняет файл");
        let reopened = EditorScene::parse(label, &saved, project.prefab_loader()).unwrap();
        assert_eq!(reopened.document().to_toml().unwrap(), expected);
        assert_eq!(
            reopened.object("orbit.moon").unwrap().name.as_deref(),
            Some("Moon")
        );
        let cube = reopened.object("shared-cube").unwrap();
        assert_eq!(cube.lite_scripts.len(), 1);
        assert_eq!(cube.heavy_scripts[0].name, "Bobber");
        assert_eq!(cube.heavy_scripts[0].params.len(), 2);
    }

    #[test]
    fn network_transform_needs_identity_and_removing_identity_takes_both() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        let transform = engine_scene::NetworkTransformComponent {
            send_rate_hz: 10,
            ..Default::default()
        };
        assert!(
            scene
                .set_component(&id, Component::NetworkTransform(transform))
                .is_err(),
            "network_transform без network_identity невалиден"
        );
        assert!(scene.object(&id).unwrap().network_transform.is_none());

        let identity = engine_scene::NetworkIdentityComponent {
            authority: engine_scene::NetAuthority::Owner,
            always_relevant: false,
        };
        scene
            .set_component(&id, Component::NetworkIdentity(identity))
            .unwrap();
        scene
            .set_component(&id, Component::NetworkTransform(transform))
            .unwrap();
        assert_eq!(scene.object(&id).unwrap().network_identity, Some(identity));
        assert_eq!(
            scene.object(&id).unwrap().network_transform,
            Some(transform)
        );

        scene.remove_network_identity(&id).unwrap();
        let object = scene.object(&id).unwrap();
        assert!(object.network_identity.is_none());
        assert!(object.network_transform.is_none());
        assert!(scene.undo());
        let object = scene.object(&id).unwrap();
        assert_eq!(object.network_identity, Some(identity));
        assert_eq!(
            object.network_transform,
            Some(transform),
            "откат возвращает пару целиком"
        );

        scene.remove_network_transform(&id).unwrap();
        let object = scene.object(&id).unwrap();
        assert!(object.network_transform.is_none());
        assert_eq!(
            object.network_identity,
            Some(identity),
            "удаление трансформации оставляет идентификатор"
        );
    }

    #[test]
    fn network_transform_out_of_range_values_are_rolled_back() {
        let mut scene = scene();
        let id = scene.create_object(&NewObject::Empty, None).unwrap();
        scene
            .set_component(
                &id,
                Component::NetworkIdentity(engine_scene::NetworkIdentityComponent::default()),
            )
            .unwrap();
        let limit = engine_scene::MAX_SEND_RATE_HZ;
        for invalid in [
            engine_scene::NetworkTransformComponent {
                send_rate_hz: 0,
                ..Default::default()
            },
            engine_scene::NetworkTransformComponent {
                send_rate_hz: limit + 1,
                ..Default::default()
            },
            engine_scene::NetworkTransformComponent {
                snap_distance: f32::NAN,
                ..Default::default()
            },
        ] {
            assert!(
                scene
                    .set_component(&id, Component::NetworkTransform(invalid))
                    .is_err(),
                "{invalid:?}"
            );
            assert!(scene.object(&id).unwrap().network_transform.is_none());
        }
    }

    #[test]
    fn renamed_heightmap_keeps_saved_generator_clean_and_history_paths_current() {
        use crate::terrain_edit::{GeneratorState, generator_path};
        let directory = TempDir::new();
        let root = &directory.0;
        let mut scene = scene();
        let id = scene
            .create_terrain(
                path("Terrain.rveterrain"),
                path("default.png"),
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        let text = "[base]\nkind='heightmap'\npath='old.png'\nmin_height=0.0\nmax_height=10.0\ndetail=0.0\n";
        let settings = engine_terrain_gen::GeneratorSettings::from_toml(text).unwrap();
        scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                GeneratorState::Loaded(settings),
                None,
            )
            .unwrap();
        scene.terrains_mut().save_dirty(root).unwrap();
        let remap = crate::asset_refs::PathRemap::new("old.png", "new.png");
        let rewritten = text.replace("old.png", "new.png");
        std::fs::write(root.join("Terrain.rveterraingen"), &rewritten).unwrap();
        scene.follow_rename(&remap, true).unwrap();
        scene.remap_asset_paths(&remap, false).unwrap();
        scene.terrains_mut().remap_saved_generators(
            &remap,
            &[crate::asset_refs::ReferenceSource::Asset(
                "Terrain.rveterraingen".into(),
            )],
            root,
        );
        assert!(!scene.terrain_for_object(&id).unwrap().is_dirty());
        let changes = crate::asset_watch::AssetChanges {
            paths: [path("Terrain.rveterraingen")].into(),
            ..Default::default()
        };
        let history = scene.undo.len();
        assert!(scene.reload_terrain_generators(&changes, root).is_empty());
        assert_eq!(scene.undo.len(), history);
        for rename_manifest in [false, true] {
            let terrain_path = if rename_manifest {
                let remap =
                    crate::asset_refs::PathRemap::new("Terrain.rveterrain", "World.rveterrain");
                crate::assets_fs::AssetsDir::new(root)
                    .relocate_with_terrain_chunks("Terrain.rveterrain", "World.rveterrain")
                    .unwrap();
                scene.follow_rename(&remap, true).unwrap();
                scene.remap_asset_paths(&remap, false).unwrap();
                "World.rveterrain"
            } else {
                "Terrain.rveterrain"
            };
            assert!(scene.undo());
            assert!(scene.redo());
            scene.terrains_mut().save_dirty(root).unwrap();
            let saved = engine_terrain_gen::GeneratorSettings::from_toml(
                &std::fs::read_to_string(root.join(generator_path(terrain_path))).unwrap(),
            )
            .unwrap();
            let engine_terrain_gen::BaseSettings::Heightmap(base) = saved.base else {
                panic!("heightmap")
            };
            assert_eq!(base.path.as_str(), "new.png");
        }
    }

    #[test]
    fn generator_history_coalesces_reloads_and_remaps_heightmaps() {
        use crate::terrain_edit::GeneratorState;
        use engine_terrain_gen::GeneratorSettings;
        let directory = TempDir::new();
        let root = &directory.0;
        let mut scene = scene();
        let id = scene
            .create_terrain(
                path("Terrain.rveterrain"),
                path("default.png"),
                crate::terrain_edit::grey_albedo_png().unwrap(),
                [0.0; 3],
            )
            .unwrap();
        scene.terrains_mut().save_dirty(root).unwrap();
        scene.undo.clear();
        let make = |seed| {
            GeneratorState::Loaded(GeneratorSettings {
                seed,
                ..Default::default()
            })
        };
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(1), Some("generator"))
            .unwrap();
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(2), Some("generator"))
            .unwrap();
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(2), Some("generator"))
            .unwrap();
        assert_eq!(scene.undo.len(), 1);
        assert!(scene.undo());
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().generator(),
            &GeneratorState::Missing
        );
        assert!(scene.redo());
        scene
            .add_terrain_chunk(&id, engine_terrain::ChunkCoord::new(2, 0))
            .unwrap();
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(3), Some("generator"))
            .unwrap();
        assert_eq!(scene.undo.len(), 3);
        assert!(scene.undo());
        assert_eq!(scene.terrain_for_object(&id).unwrap().generator(), &make(2));
        scene.terrains_mut().save_dirty(root).unwrap();
        let changes = crate::asset_watch::AssetChanges {
            paths: [path("Terrain.rveterraingen")].into(),
            ..Default::default()
        };
        std::fs::write(
            root.join("Terrain.rveterraingen"),
            GeneratorSettings {
                seed: 7,
                ..Default::default()
            }
            .to_toml()
            .unwrap(),
        )
        .unwrap();
        let revision = scene.terrain_for_object(&id).unwrap().revision();
        assert!(scene.reload_terrain_generators(&changes, root).is_empty());
        assert!(scene.undo.is_empty());
        assert!(scene.redo.is_empty());
        assert_eq!(scene.terrain_for_object(&id).unwrap().revision(), revision);
        assert_eq!(scene.terrain_for_object(&id).unwrap().generator(), &make(7));
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(8), None)
            .unwrap();
        std::fs::write(
            root.join("Terrain.rveterraingen"),
            GeneratorSettings {
                seed: 9,
                ..Default::default()
            }
            .to_toml()
            .unwrap(),
        )
        .unwrap();
        assert_eq!(scene.reload_terrain_generators(&changes, root).len(), 1);
        assert_eq!(scene.terrain_for_object(&id).unwrap().generator(), &make(8));
        let heightmap = |name: &str| {
            GeneratorState::Loaded(GeneratorSettings {
                base: engine_terrain_gen::BaseSettings::Heightmap(
                    engine_terrain_gen::HeightmapSettings {
                        path: path(name),
                        min_height: 0.0,
                        max_height: 10.0,
                        detail: 0.0,
                        raw_size: None,
                        raw_endian: Default::default(),
                    },
                ),
                ..Default::default()
            })
        };
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", heightmap("old.png"), None)
            .unwrap();
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(10), None)
            .unwrap();
        assert!(scene.undo());
        scene
            .remap_asset_paths(
                &crate::asset_refs::PathRemap::new("old.png", "new.png"),
                false,
            )
            .unwrap();
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().generator(),
            &heightmap("new.png")
        );
        let geo = |name: &str| {
            GeneratorState::Loaded(GeneratorSettings {
                geo: Some(Box::new(engine_terrain_gen::GeoSettings::new(path(name)))),
                ..Default::default()
            })
        };
        for settings in [geo("maps/a.rvegeo"), make(11)] {
            scene
                .set_terrain_generator_by_path("Terrain.rveterrain", settings, None)
                .unwrap();
        }
        for (old, new, expected) in [
            ("maps/a.rvegeo", "maps/b.rvegeo", "maps/b.rvegeo"),
            ("maps", "real", "real/b.rvegeo"),
        ] {
            let remap = crate::asset_refs::PathRemap::new(old, new);
            // In the history first, then in the open settings.
            scene.remap_asset_paths(&remap, false).unwrap();
            assert!(scene.undo());
            assert_eq!(
                scene.terrain_for_object(&id).unwrap().generator(),
                &geo(expected)
            );
            assert!(scene.redo());
        }
        assert!(scene.undo());
        let remap = crate::asset_refs::PathRemap::new("real", "area");
        scene.remap_asset_paths(&remap, false).unwrap();
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().generator(),
            &geo("area/b.rvegeo")
        );
        assert!(scene.undo());
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().generator(),
            &heightmap("new.png")
        );
        scene
            .set_terrain_generator_by_path("Terrain.rveterrain", make(10), None)
            .unwrap();
        assert!(scene.undo());
        assert!(scene.redo());
        assert!(scene.undo());
        assert_eq!(
            scene.terrain_for_object(&id).unwrap().generator(),
            &heightmap("new.png")
        );
        scene
            .set_terrain_generator_by_path(
                "Terrain.rveterrain",
                GeneratorState::Loaded(GeneratorSettings {
                    layers: vec![engine_terrain_gen::LayerRule {
                        layer: 254,
                        ..Default::default()
                    }],
                    foliage: vec![engine_terrain_gen::FoliageRule {
                        r#type: 254,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                None,
            )
            .unwrap();
        let invalid = GeneratorSettings {
            version: 0,
            ..Default::default()
        };
        assert!(
            scene
                .set_terrain_generator_by_path(
                    "Terrain.rveterrain",
                    GeneratorState::Loaded(invalid),
                    None
                )
                .is_err()
        );
    }
}
