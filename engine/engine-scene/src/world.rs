//! Runtime-данные сцены и подготовка кадра без зависимости от renderer.

use crate::CameraSettings;
use crate::acoustics::{AcousticProbesComponent, AcousticShapeComponent};
use crate::animation::AnimatorComponent;
use crate::audio::AudioSourceComponent;
use crate::audio_zone::AudioZoneComponent;
use crate::camera::Camera;
use crate::character::{
    HearingComponent, NpcControllerComponent, PlayerControllerComponent, VisionComponent,
};
use crate::document::ColliderShape;
use crate::document::{
    CameraComponent, CameraCursor, CharacterControllerComponent, ColliderComponent,
    DirectionalLightComponent, EnvironmentComponent, HeavyScript, LiteScript, LodGroup,
    MAX_SCREEN_SHADER_PARAMS, ParamValue, PointLightComponent, RigidBodyComponent, RigidBodyKind,
    SceneDocument, SceneError, SceneObject, ScreenShaderRef, SpotLightComponent,
    light_direction_from_matrix, valid_ascii_name, world_camera_from_matrix,
};
use crate::fog::VolumetricFogComponent;
use crate::joint::{
    CHARACTER_JOINT_PROBLEM, JointBody, JointComponent, joint_bodies_problem, joint_problem,
};
use crate::light::ShadowSettings;
use crate::network::{NetworkIdentityComponent, NetworkTransformComponent};
use crate::particles::{ParticleEmitterComponent, ParticleRenderMode};
use crate::physics_material::{resolve_collider_material, resolve_material};
use crate::position::{ExactCache, ScenePosition};
use crate::post_process::PostProcessSettings;
use crate::prefab::{MAX_EXPANDED_ID_BYTES, PrefabTemplate, remap_object_refs};
use crate::projector::{ProjectorComponent, ProjectorState, projector_right};
use crate::ribbon::{
    SplineMeshComponent, TrailRendererComponent, TrailSource, spline_mesh_problem, trail_problem,
};
use crate::spline::{SplineComponent, spline_problem};
use crate::terrain::{TerrainComponent, TerrainInstance};
use crate::trail::{TrailCommand, TrailState, blade_edges};
use crate::ui_canvas::UiCanvasComponent;
use crate::view::{WorldCamera, matrix_in_view};
use crate::{ReflectionProbeComponent, ReflectionProbeInstance};
use engine_core::position::{ViewOrigin, WorldPoint, WorldPosition};
use engine_files::VirtualPath;
use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

mod components;
mod hierarchy;
mod lod;

pub use components::{
    MAX_PARTICLE_BURST, MeshMaterialParams, ParticleCommand, directional_light_problem,
    environment_intensity_problem, lod_distances_problem, mesh_material_problem,
    point_light_problem, procedural_sky_problem, spot_light_problem,
};
pub use hierarchy::{ObjectEdit, quat_from_yxz_degrees, yxz_degrees_from_quat};
pub use lod::{LOD_REFERENCE_FOV, LodSelector, LodSphere};

/// Наибольшее поколение слота. Слот, поколение которого исчерпано, больше не переиспользуется.
pub const MAX_GENERATION: u32 = i32::MAX as u32;
/// Наибольшее число живых объектов в одном мире.
pub const MAX_LIVE_OBJECTS: usize = 65_535;

/// Хендл, которого нет ни у одного объекта: держит место активной камеры во время замены сцены.
const NO_OBJECT: ObjectHandle = ObjectHandle {
    index: u32::MAX,
    generation: u32::MAX,
};

/// Итог [`World::replace_nonpersistent`]: удалённые несохраняемые объекты и вставленные объекты
/// новой сцены. Удалённые перечислены с потомками, потомки раньше родителей.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneReplacement {
    pub removed: Vec<ObjectHandle>,
    pub added: Vec<ObjectHandle>,
}

/// Хендл объекта мира: индекс слота и поколение. Освобождение слота увеличивает поколение,
/// поэтому старый хендл перестаёт быть живым даже после переиспользования слота.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ObjectHandle {
    index: u32,
    generation: u32,
}

impl ObjectHandle {
    pub fn index(self) -> usize {
        self.index as usize
    }

    pub fn generation(self) -> u32 {
        self.generation
    }

    /// ABI-значение `(generation << 32) | (index + 1)`. Ноль в ABI означает «нет объекта».
    /// `None`, если `index + 1` не помещается в 32 бита.
    pub fn to_abi(self) -> Option<u64> {
        let slot = self.index.checked_add(1)?;
        Some((u64::from(self.generation) << 32) | u64::from(slot))
    }

    /// Декодирует ABI-значение. Ноль и поколение больше [`MAX_GENERATION`] не дают хендла.
    /// Живость объекта проверяет [`World::is_alive`].
    pub fn from_abi(value: u64) -> Option<Self> {
        let slot = (value & u64::from(u32::MAX)) as u32;
        let generation = (value >> 32) as u32;
        if slot == 0 || generation > MAX_GENERATION {
            return None;
        }
        Some(Self {
            index: slot - 1,
            generation,
        })
    }
}

/// Хендл объекта документа: поколение 0, индекс — позиция в документе.
fn document_handle(index: usize) -> ObjectHandle {
    ObjectHandle {
        index: u32::try_from(index).expect("индекс объекта помещается в u32"),
        generation: 0,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlotState {
    /// Слот свободен или выведен из обращения (исчерпано поколение).
    Vacant,
    /// Слот зарезервирован под объект, которого ещё нет в мире.
    Reserved,
    /// Слот занят живым объектом с этим плотным индексом.
    Live(usize),
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    generation: u32,
    state: SlotState,
}

/// Таблица слотов: свободные слоты переиспользуются, исчерпанные выводятся из обращения.
#[derive(Clone, Debug, Default)]
struct SlotTable {
    slots: Vec<Slot>,
    free: Vec<u32>,
}

impl SlotTable {
    fn for_document(object_count: usize) -> Self {
        Self {
            slots: (0..object_count)
                .map(|index| Slot {
                    generation: 0,
                    state: SlotState::Live(index),
                })
                .collect(),
            free: Vec::new(),
        }
    }

    fn reserve(&mut self) -> ObjectHandle {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.slots.push(Slot {
                    generation: 0,
                    state: SlotState::Vacant,
                });
                u32::try_from(self.slots.len() - 1).expect("слоты объектов помещаются в u32")
            }
        };
        let slot = &mut self.slots[index as usize];
        slot.state = SlotState::Reserved;
        ObjectHandle {
            index,
            generation: slot.generation,
        }
    }

    /// Слот, если хендл относится к его текущему поколению.
    fn slot(&self, handle: ObjectHandle) -> Option<&Slot> {
        self.slots
            .get(handle.index as usize)
            .filter(|slot| slot.generation == handle.generation)
    }

    fn live_index(&self, handle: ObjectHandle) -> Option<usize> {
        match self.slot(handle)?.state {
            SlotState::Live(index) => Some(index),
            SlotState::Vacant | SlotState::Reserved => None,
        }
    }

    fn is_reserved(&self, handle: ObjectHandle) -> bool {
        self.slot(handle)
            .is_some_and(|slot| slot.state == SlotState::Reserved)
    }

    /// Переводит зарезервированный слот в живое состояние с плотным индексом `index`.
    fn set_live(&mut self, handle: ObjectHandle, index: usize) {
        self.slots[handle.index as usize].state = SlotState::Live(index);
    }

    /// Освобождает слот. Поколение растёт; если оно исчерпано, слот больше не используется.
    fn vacate(&mut self, index: u32) {
        let slot = &mut self.slots[index as usize];
        slot.state = SlotState::Vacant;
        if slot.generation < MAX_GENERATION {
            slot.generation += 1;
            self.free.push(index);
        }
    }
}

/// Редактируемая локальная трансформация; при runtime-изменениях углы остаются в градусах.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalTransform {
    pub position: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl Default for LocalTransform {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation_deg: Vec3::ZERO,
            scale: Vec3::ONE,
        }
    }
}

impl LocalTransform {
    /// Возвращает локальную матрицу `T · R · S` с порядком Эйлера Unity YXZ.
    pub fn matrix(self) -> Mat4 {
        let rotation = self.rotation_deg * (std::f32::consts::PI / 180.0);
        Mat4::from_translation(self.position)
            * Mat4::from_quat(Quat::from_euler(
                EulerRot::YXZ,
                rotation.y,
                rotation.x,
                rotation.z,
            ))
            * Mat4::from_scale(self.scale)
    }
}

impl From<crate::document::SceneTransform> for LocalTransform {
    fn from(transform: crate::document::SceneTransform) -> Self {
        Self {
            position: Vec3::from_array(transform.position.to_array()),
            rotation_deg: Vec3::from_array(transform.rotation),
            scale: Vec3::from_array(transform.scale),
        }
    }
}

/// Снимок локальной позы: трансформация `f32` и точная позиция, проекцией которой служит
/// `transform().position`. [`World::set_local_pose`] возвращает снимок без потерь.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalPose {
    transform: LocalTransform,
    position: ScenePosition,
}

impl LocalPose {
    pub fn transform(&self) -> LocalTransform {
        self.transform
    }

    pub fn position(&self) -> ScenePosition {
        self.position
    }

    /// Полная запись прежнего API: оси позиции, побитово равные прежним `f32`, сохраняют точное
    /// значение; см. [`ScenePosition::merged`].
    #[must_use]
    pub fn with_transform(self, transform: LocalTransform) -> Self {
        Self {
            transform,
            position: self.position.merged(transform.position.to_array()),
        }
    }

    /// Явно заменяет позицию вместе с её проекцией `f32`.
    pub fn with_position(mut self, position: ScenePosition) -> Self {
        self.transform.position = Vec3::from_array(position.to_array());
        self.position = position;
        self
    }
}

/// Данные объекта, сохранённые в runtime-мире.
#[derive(Clone, Debug)]
pub struct WorldObject {
    pub handle: ObjectHandle,
    pub id: String,
    pub name: String,
    pub parent: Option<ObjectHandle>,
    /// Собственный флаг активности; действующая активность учитывает родителей.
    pub active: bool,
    /// Whether this object is marked as a persistent root for scene loads.
    pub keep_on_load: bool,
    /// Тег объекта; пустая строка означает отсутствие тега.
    pub tag: String,
    /// Слой объекта `0..32`.
    pub layer: u8,
    /// Трансформация и родитель неизменны; см. [`crate::document::SceneObject::is_static`].
    pub is_static: bool,
    pub transform: LocalTransform,
    /// Точная локальная позиция; `transform.position` — её представление `f32`.
    pub exact_position: ScenePosition,
    pub mesh_renderer: Option<crate::document::MeshRenderer>,
    pub terrain: Option<TerrainComponent>,
    pub lod_group: Option<LodGroup>,
    pub camera: Option<CameraComponent>,
    pub camera_settings: Option<CameraSettings>,
    /// Разрешённая постобработка камеры; есть только у объектов с Camera component.
    pub post_process: Option<PostProcessSettings>,
    pub directional_light: Option<DirectionalLightComponent>,
    pub point_light: Option<PointLightComponent>,
    pub spot_light: Option<SpotLightComponent>,
    pub projector: Option<ProjectorComponent>,
    pub environment: Option<EnvironmentComponent>,
    pub collider: Option<ColliderComponent>,
    pub rigid_body: Option<RigidBodyComponent>,
    pub joint: Option<JointComponent>,
    pub character_controller: Option<CharacterControllerComponent>,
    pub player_controller: Option<Box<PlayerControllerComponent>>,
    pub npc_controller: Option<Box<NpcControllerComponent>>,
    pub vision: Option<VisionComponent>,
    pub hearing: Option<HearingComponent>,
    pub audio_source: Option<AudioSourceComponent>,
    pub audio_zone: Option<AudioZoneComponent>,
    pub acoustic_shape: Option<AcousticShapeComponent>,
    pub acoustic_probes: Option<AcousticProbesComponent>,
    pub animator: Option<AnimatorComponent>,
    pub particle_emitter: Option<ParticleEmitterComponent>,
    pub volumetric_fog: Option<VolumetricFogComponent>,
    pub reflection_probe: Option<ReflectionProbeComponent>,
    pub decal: Option<crate::DecalComponent>,
    pub network_identity: Option<NetworkIdentityComponent>,
    pub network_transform: Option<NetworkTransformComponent>,
    pub ui_canvas: Option<UiCanvasComponent>,
    pub spline: Option<SplineComponent>,
    pub spline_mesh: Option<SplineMeshComponent>,
    pub trail_renderer: Option<TrailRendererComponent>,
    pub lite_scripts: Vec<LiteScript>,
    pub heavy_scripts: Vec<HeavyScript>,
    /// Runtime-состояние, которое меняют скрипты: не сохраняется в сцену и при загрузке равно
    /// умолчанию (видимо, светит, эмиттер играет).
    pub mesh_visible: bool,
    pub light_enabled: bool,
    pub particles_playing: bool,
    /// Путь `.rvemat`, которым скрипт заменил материал всех частей меш-рендерера; `None` — материал
    /// сцены.
    pub mesh_material_path: Option<VirtualPath>,
    /// Ревизия материала меш-рендерера: растёт при каждом изменении, которое надо загрузить в GPU.
    pub mesh_material_revision: u64,
    /// Точки `trail_renderer`; настройки следа их не хранят.
    pub trail: TrailState,
}

impl WorldObject {
    /// Рисуют ли модель объекта частицы его эмиттера вместо самого объекта.
    pub fn renders_mesh_particles(&self) -> bool {
        self.mesh_renderer.is_some()
            && self
                .particle_emitter
                .as_ref()
                .is_some_and(|emitter| emitter.render_mode == ParticleRenderMode::Mesh)
    }

    /// Есть ли у объекта dynamic тело: только его двигает физика.
    pub fn is_dynamic_body(&self) -> bool {
        self.collider.is_some()
            && self
                .rigid_body
                .is_some_and(|body| body.kind == RigidBodyKind::Dynamic)
    }
}

/// Параметры света для потребителя кадра.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightState {
    pub direction: [f32; 3],
    pub color: [f32; 3],
    pub ambient: [f32; 3],
    pub shadow: Option<ShadowSettings>,
}

impl Default for LightState {
    fn default() -> Self {
        Self {
            direction: [0.0, -1.0, 0.0],
            color: [0.0; 3],
            ambient: [1.0; 3],
            shadow: None,
        }
    }
}

/// Пересчитанный локальный источник света в мировом пространстве.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LocalLightState {
    Point {
        position: [f32; 3],
        color: [f32; 3],
        intensity: f32,
        range: f32,
        shadows: bool,
    },
    Spot {
        position: [f32; 3],
        direction: [f32; 3],
        color: [f32; 3],
        intensity: f32,
        range: f32,
        inner_angle_deg: f32,
        outer_angle_deg: f32,
        shadows: bool,
        projector: Option<ProjectorState>,
    },
}

#[derive(Clone, Copy, Debug, Default)]
struct LastValidLocalLights {
    point: Option<(LocalLightState, WorldPoint)>,
    spot: Option<(LocalLightState, WorldPoint)>,
}

/// Экземпляр меша с handle объекта и мировой матрицей.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInstance {
    pub object: ObjectHandle,
    pub layer: u8,
    /// Live Lit wetness override. None inherits each part's material asset.
    pub wetness: Option<f32>,
    /// Live Lit ripple override. None inherits each part's material asset.
    pub ripple_strength: Option<f32>,
    pub model: Mat4,
    /// Точное мировое размещение.
    pub position: WorldPoint,
}

/// Объёмный туман объекта с мировой матрицей на текущий кадр.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogVolumeInstance {
    pub object: ObjectHandle,
    pub model: Mat4,
    /// Точное мировое размещение.
    pub position: WorldPoint,
    pub fog: VolumetricFogComponent,
}

/// Эмиттер частиц объекта с мировой матрицей на текущий кадр.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleEmitterInstance {
    pub wind_influence: f32,
    pub object: ObjectHandle,
    pub model: Mat4,
    /// Точное мировое размещение.
    pub position: WorldPoint,
    /// Рождаются ли новые частицы; `false` после `particles:stop()` (симуляция продолжается).
    pub emitting: bool,
    /// Отрисовка модели объекта частицами; `None` у billboard-эмиттера.
    pub mesh: Option<ParticleMeshInstance>,
}

/// Состояние `mesh_renderer` объекта, модель которого рисуют частицы.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleMeshInstance {
    /// `false` после `set_visible(false)`: частицы не рисуются, но симуляция продолжается.
    pub visible: bool,
    pub wetness: Option<f32>,
    pub ripple_strength: Option<f32>,
}

/// Данные мирового пространства для отрисовки одного кадра сцены.
///
/// [`World::build_frame`] возвращает мировые координаты `f32`. Копию для вида камеры с точными
/// координатами даёт [`SceneFrame::into_view`].
#[derive(Clone, Debug, PartialEq)]
pub struct SceneFrame {
    /// Точка отсчёта матриц и позиций `f32` этого кадра.
    pub origin: ViewOrigin,
    pub camera: Camera,
    /// Активная камера с точной позицией.
    pub world_camera: WorldCamera,
    pub view: CameraSettings,
    /// Постобработка активной камеры.
    pub post_process: PostProcessSettings,
    /// Экранные шейдеры активной камеры по порядку записи; пусто без камеры или без шейдеров.
    pub screen_shaders: Vec<ScreenShaderRef>,
    pub light: LightState,
    pub local_lights: Vec<LocalLightState>,
    /// Точные размещения `local_lights` в том же порядке.
    pub local_light_positions: Vec<WorldPoint>,
    pub environment: Option<EnvironmentState>,
    pub meshes: Vec<MeshInstance>,
    /// Эмиттеры частиц в порядке объектов сцены.
    pub particle_emitters: Vec<ParticleEmitterInstance>,
    /// Объёмы тумана активных объектов в порядке сцены.
    pub fog_volumes: Vec<FogVolumeInstance>,
    pub reflection_probes: Vec<ReflectionProbeInstance>,
    /// Активные декали по возрастанию order, затем полного id объекта.
    pub decals: Vec<crate::DecalInstance>,
    /// Active terrain objects in scene order.
    pub terrains: Vec<TerrainInstance>,
}

/// Текущий источник окружения, мировая ориентация владельца и направление солнечного света.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentState {
    pub component: EnvironmentComponent,
    pub rotation: [[f32; 3]; 3],
    pub sun_direction: Option<[f32; 3]>,
}

/// Нефатальное предупреждение о базисе, возвращаемое один раз для объекта.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SceneWarning {
    pub source: String,
    pub object_id: String,
    pub message: String,
}

impl std::fmt::Display for SceneWarning {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: ", self.source)?;
        // У корня префаба пустой id.
        if !self.object_id.is_empty() {
            write!(formatter, "объект {}: ", self.object_id)?;
        }
        formatter.write_str(&self.message)
    }
}

/// Параметры spawn: переопределяют transform и имя корня, задают родителя и id.
/// Неуказанные поля берутся из префаба.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpawnOptions {
    pub position: Option<ScenePosition>,
    pub rotation_deg: Option<Vec3>,
    pub scale: Option<Vec3>,
    pub parent: Option<ObjectHandle>,
    pub name: Option<String>,
    /// Авторский id корня `[A-Za-z0-9_-]{1,64}`; без него генерируется `<stem>@<serial>`,
    /// дети получают `<корень>.<id>`.
    pub id: Option<String>,
}

/// Runtime-граф сцены без зависимостей от renderer и script runtime.
///
/// Хендлы объектов проверяются по поколению. Объекты документа имеют поколение 0.
/// `objects()` содержит только живые объекты: при удалении порядок сохраняется,
/// новые объекты дописываются в конец.
#[derive(Clone, Debug)]
pub struct World {
    wind: crate::SceneWind,
    navigation: Option<crate::SceneNavigation>,
    source_label: String,
    probe_scene: u64,
    asset_paths: Vec<VirtualPath>,
    /// Material assets declared by each spawned prefab instance, shared by its objects.
    spawned_material_paths: HashMap<ObjectHandle, Arc<[VirtualPath]>>,
    /// Object → root of its nearest enclosing prefab instance (document `[[instances]]`, a
    /// nested instance inside a prefab, or a spawn).
    prefab_instances: HashMap<ObjectHandle, ObjectHandle>,
    /// Слоты и поколения. Резервирование меняет их через `&self`.
    slots: RefCell<SlotTable>,
    objects: Vec<WorldObject>,
    indices_by_id: HashMap<String, ObjectHandle>,
    /// Плотные индексы в порядке «родитель раньше потомка».
    topological_order: Vec<usize>,
    world_matrices: Vec<Mat4>,
    world_rotations: Vec<Quat>,
    /// Точные положения и базисы `f64` по плотным индексам; обновляются вместе с
    /// `world_matrices`, но от матриц `f32` не зависят.
    exact_caches: Vec<ExactCache>,
    /// Метка «локальная трансформация или родитель изменились, кеш не пересчитан» по плотным
    /// индексам, параллельно `world_matrices`. Объект пересчитывается, если он помечен или его
    /// родитель пересчитан в этом проходе.
    dirty: Vec<bool>,
    /// Есть хотя бы одна метка; при `false` пересчёт выходит сразу.
    any_dirty: bool,
    active_camera: ObjectHandle,
    last_valid_camera: Option<(WorldCamera, CameraSettings)>,
    last_valid_light: LightState,
    last_valid_local_lights: Vec<LastValidLocalLights>,
    last_valid_environment: Option<EnvironmentState>,
    invalid_basis_reported: HashSet<ObjectHandle>,
    invalid_probe_reported: HashSet<ObjectHandle>,
    /// Объекты, о выходе которых за диапазон точных координат уже сообщено, отдельно для камеры.
    out_of_range_reported: HashSet<(ObjectHandle, bool)>,
    /// Номер для генерации id `<stem>@<serial>`.
    spawn_serial: u64,
    /// Объекты, у которых действующая активность изменилась; см. [`World::take_activity_changes`].
    activity_changes: Vec<ObjectHandle>,
    /// Объекты, у которых сменились материалы меш-рендерера; см. [`World::take_mesh_material_changes`].
    mesh_material_changes: HashSet<ObjectHandle>,
    /// Часы следов: сумма шагов [`World::advance_trails`].
    trail_time: f64,
}

impl World {
    /// Параметры навигационной сетки сцены; `None`, если сцена её не использует.
    pub fn navigation(&self) -> Option<crate::SceneNavigation> {
        self.navigation
    }

    /// Current scene wind; runtime edits do not modify the source document.
    pub fn wind(&self) -> crate::SceneWind {
        self.wind
    }

    /// Replaces wind atomically after validation and direction normalization.
    pub fn set_wind(&mut self, wind: crate::SceneWind) -> Result<(), SceneError> {
        self.wind = wind.validated(&self.source_label)?;
        Ok(())
    }

    /// Создаёт runtime-мир из разобранного и проверенного документа сцены.
    pub fn from_document(document: &SceneDocument) -> Result<Self, SceneError> {
        if !document.instances.is_empty() {
            return Err(SceneError::new(
                document.source_label(),
                None,
                "документ содержит экземпляры префабов; раскройте его через prefab::expand",
            ));
        }
        document.validate()?;
        if document
            .objects
            .iter()
            .all(|object| object.camera.is_none())
        {
            return Err(SceneError::new(
                document.source_label(),
                None,
                "для World нужна хотя бы одна камера",
            ));
        }
        let indices_by_id = document
            .objects
            .iter()
            .enumerate()
            .map(|(index, object)| (object.id.clone(), document_handle(index)))
            .collect::<HashMap<_, _>>();
        let mut objects = Vec::with_capacity(document.objects.len());
        for (index, object) in document.objects.iter().enumerate() {
            objects.push(world_object(
                document_handle(index),
                object,
                object.parent.as_ref().map(|parent| indices_by_id[parent]),
            ));
        }
        let transforms = objects
            .iter()
            .map(|object| object.transform)
            .collect::<Vec<_>>();
        let parents = objects
            .iter()
            .map(|object| object.parent.map(|parent| parent.index()))
            .collect::<Vec<_>>();
        let object_ids = objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<Vec<_>>();
        let (world_matrices, order) =
            calculate_world_matrices(&transforms, &parents, &object_ids, document.source_label())?;
        let world_rotations = calculate_world_rotations(&transforms, &parents, &order);
        let object_count = objects.len();
        let exact_caches = calculate_exact_caches(
            objects
                .iter()
                .map(|object| (object.transform, object.exact_position)),
            &parents,
            &order,
        );
        // Предпочитаем камеру, помеченную активной и действующую в иерархии: объект и все его
        // предки активны.
        let hierarchy_active = |index: usize| {
            let mut current = Some(index);
            while let Some(index) = current {
                if !document.objects[index].active {
                    return false;
                }
                current = parents[index];
            }
            true
        };
        let active_index = (0..object_count)
            .find(|&index| {
                hierarchy_active(index)
                    && document.objects[index]
                        .camera
                        .as_ref()
                        .is_some_and(|camera| camera.active)
            })
            .or_else(|| {
                (0..object_count).find(|&index| {
                    hierarchy_active(index) && document.objects[index].camera.is_some()
                })
            })
            .or_else(|| (0..object_count).find(|&index| document.objects[index].camera.is_some()))
            .expect("SceneDocument validation requires a camera");
        let mut world = Self {
            navigation: document.navigation,
            wind: document
                .wind
                .unwrap_or_default()
                .validated(document.source_label())?,
            source_label: document.source_label().to_owned(),
            probe_scene: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            asset_paths: document
                .assets
                .iter()
                .map(|asset| asset.path.clone())
                .collect(),
            spawned_material_paths: HashMap::new(),
            prefab_instances: document
                .instance_roots
                .iter()
                .filter_map(|(object, root)| {
                    Some((*indices_by_id.get(object)?, *indices_by_id.get(root)?))
                })
                .collect(),
            world_matrices,
            world_rotations,
            exact_caches,
            dirty: vec![false; object_count],
            any_dirty: false,
            active_camera: objects[active_index].handle,
            objects,
            indices_by_id,
            slots: RefCell::new(SlotTable::for_document(object_count)),
            topological_order: order,
            last_valid_camera: None,
            last_valid_light: LightState::default(),
            last_valid_local_lights: vec![LastValidLocalLights::default(); object_count],
            invalid_basis_reported: HashSet::new(),
            invalid_probe_reported: HashSet::new(),
            out_of_range_reported: HashSet::new(),
            last_valid_environment: None,
            spawn_serial: 0,
            activity_changes: Vec::new(),
            mesh_material_changes: HashSet::new(),
            trail_time: 0.0,
        };
        let _ = world.build_frame();
        // Предупреждения этого кадра никто не получил: их повторит первый настоящий кадр.
        world.out_of_range_reported.clear();
        Ok(world)
    }

    pub fn objects(&self) -> &[WorldObject] {
        &self.objects
    }

    /// Source label passed to the document loader, used to find scene-adjacent sidecars.
    pub fn source_label(&self) -> &str {
        &self.source_label
    }

    /// Root of the nearest prefab instance that encloses `object`: a document `[[instances]]`
    /// entry, an instance nested inside a prefab, or a runtime spawn. The root of a nested
    /// instance belongs to that instance; own scene objects return `None`.
    pub fn nearest_prefab_instance(&self, object: ObjectHandle) -> Option<ObjectHandle> {
        self.prefab_instances.get(&object).copied()
    }

    pub fn handle(&self, id: &str) -> Option<ObjectHandle> {
        self.indices_by_id.get(id).copied()
    }

    /// Плотный индекс живого объекта; `None` для устаревшего, зарезервированного или чужого хендла.
    fn dense(&self, handle: ObjectHandle) -> Option<usize> {
        self.slots.borrow().live_index(handle)
    }

    /// Живой объект с этим хендлом (проверяется поколение).
    pub fn is_alive(&self, handle: ObjectHandle) -> bool {
        self.dense(handle).is_some()
    }

    /// Хендл зарезервирован и ждёт [`World::spawn`] или [`World::release_reservation`].
    pub fn is_reserved(&self, handle: ObjectHandle) -> bool {
        self.slots.borrow().is_reserved(handle)
    }

    /// Резервирует слот под будущий объект. Хендл не живёт, пока его не примет `spawn`.
    pub fn reserve_object(&self) -> ObjectHandle {
        self.slots.borrow_mut().reserve()
    }

    /// Освобождает резерв и увеличивает поколение. `false`, если хендл не зарезервирован.
    pub fn release_reservation(&self, handle: ObjectHandle) -> bool {
        let mut slots = self.slots.borrow_mut();
        if !slots.is_reserved(handle) {
            return false;
        }
        slots.vacate(handle.index);
        true
    }

    pub fn object(&self, handle: ObjectHandle) -> Option<&WorldObject> {
        self.dense(handle).map(|index| &self.objects[index])
    }

    pub fn object_by_id(&self, id: &str) -> Option<&WorldObject> {
        self.handle(id).and_then(|handle| self.object(handle))
    }

    /// Returns whether an object is marked as a persistent root for scene loads.
    pub fn keep_on_load(&self, handle: ObjectHandle) -> Option<bool> {
        self.object(handle).map(|object| object.keep_on_load)
    }

    /// Sets whether an object is marked as a persistent root for scene loads; terrain objects
    /// cannot be made persistent.
    pub fn set_keep_on_load(&mut self, handle: ObjectHandle, keep: bool) -> bool {
        let Some(index) = self.dense(handle) else {
            return false;
        };
        if keep && (self.objects[index].parent.is_some() || self.objects[index].terrain.is_some()) {
            return false;
        }
        self.objects[index].keep_on_load = keep;
        true
    }

    /// Appends persistent roots from a previous scene while retaining their object handles.
    ///
    /// The operation validates id, reference, and slot collisions before mutating `self`. A
    /// persistent script may only refer to objects inside its retained subtree; this avoids
    /// silently rebinding an old object reference to an unrelated object in the new scene.
    pub fn append_persistent_from(
        &mut self,
        previous: &World,
    ) -> Result<Vec<ObjectHandle>, SceneError> {
        let roots = previous
            .objects
            .iter()
            .filter(|object| object.keep_on_load && object.parent.is_none())
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let handles = previous.subtree(&roots);
        if self.objects.len().saturating_add(handles.len()) > MAX_LIVE_OBJECTS {
            return Err(SceneError::new(
                &self.source_label,
                None,
                "persistent objects exceed the world object limit",
            ));
        }

        let kept = handles
            .iter()
            .filter_map(|handle| previous.object(*handle))
            .collect::<Vec<_>>();
        let kept_ids = kept
            .iter()
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        for object in &kept {
            if self.indices_by_id.contains_key(&object.id) {
                return Err(SceneError::new(
                    &self.source_label,
                    Some(&object.id),
                    "persistent object id collides with the new scene",
                ));
            }
            if object.keep_on_load && object.parent.is_some() {
                return Err(SceneError::new(
                    &self.source_label,
                    Some(&object.id),
                    "keep_on_load is only valid on a persistent root",
                ));
            }
            if let Some(connected) = external_joint_target(object, &kept_ids) {
                return Err(SceneError::new(
                    &self.source_label,
                    Some(&object.id),
                    format!("persistent joint is connected to nonpersistent object {connected:?}"),
                ));
            }
            for script in object
                .lite_scripts
                .iter()
                .map(|script| &script.params)
                .chain(object.heavy_scripts.iter().map(|script| &script.params))
            {
                for (name, value) in script {
                    if let Some(reference) = external_object_reference(value, &kept_ids) {
                        return Err(SceneError::new(
                            &self.source_label,
                            Some(&object.id),
                            format!(
                                "persistent script parameter {name:?} references nonpersistent object {reference:?}"
                            ),
                        ));
                    }
                }
            }
        }

        {
            let slots = self.slots.borrow();
            for object in &kept {
                if let Some(slot) = slots.slots.get(object.handle.index())
                    && (slot.state != SlotState::Vacant
                        || slot.generation != object.handle.generation)
                {
                    return Err(SceneError::new(
                        &self.source_label,
                        Some(&object.id),
                        "persistent object handle collides with the new scene",
                    ));
                }
            }
        }

        let mut appended = Vec::with_capacity(kept.len());
        for object in kept {
            let source_index = previous
                .dense(object.handle)
                .expect("persistent source handle was alive during validation");
            let dense_index = self.objects.len();
            let slot_index = object.handle.index();
            {
                let slots = self.slots.get_mut();
                while slots.slots.len() <= slot_index {
                    let index = slots.slots.len() as u32;
                    slots.slots.push(Slot {
                        generation: 0,
                        state: SlotState::Vacant,
                    });
                    slots.free.push(index);
                }
                slots.free.retain(|&index| index != object.handle.index);
                let slot = &mut slots.slots[slot_index];
                slot.generation = object.handle.generation;
                slot.state = SlotState::Live(dense_index);
            }
            self.indices_by_id.insert(object.id.clone(), object.handle);
            self.invalid_basis_reported.remove(&object.handle);
            self.invalid_probe_reported.remove(&object.handle);
            for camera in [false, true] {
                self.out_of_range_reported.remove(&(object.handle, camera));
            }
            self.last_valid_local_lights
                .push(previous.last_valid_local_lights[source_index]);
            self.world_matrices.push(Mat4::IDENTITY);
            self.world_rotations.push(Quat::IDENTITY);
            self.exact_caches.push(ExactCache::UNKNOWN);
            self.dirty.push(true);
            self.any_dirty = true;
            if let Some(paths) = previous.spawned_material_paths.get(&object.handle) {
                self.spawned_material_paths
                    .insert(object.handle, Arc::clone(paths));
            }
            if let Some(&root) = previous.prefab_instances.get(&object.handle) {
                self.prefab_instances.insert(object.handle, root);
            }
            let mut object = object.clone();
            // Точки следа лежат в мировых координатах прежней сцены.
            object.trail = TrailState::default();
            appended.push(object.handle);
            self.objects.push(object);
        }
        let base = self.objects.len() - appended.len();
        self.topological_order.extend(base..self.objects.len());
        let added_paths = previous
            .asset_paths
            .iter()
            .filter(|path| !self.asset_paths.contains(path))
            .cloned()
            .collect::<Vec<_>>();
        self.asset_paths.extend(added_paths);
        self.recalculate_world_matrices();
        let _ = self.build_frame();
        self.out_of_range_reported.clear();
        Ok(appended)
    }

    /// Хендлы сохраняемой части: корни с `keep_on_load` и все их потомки.
    pub fn persistent_handles(&self) -> Vec<ObjectHandle> {
        let roots = self
            .objects
            .iter()
            .filter(|object| object.keep_on_load && object.parent.is_none())
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        self.subtree(&roots)
    }

    /// Проверяет, может ли `scene` заменить несохраняемую часть мира. Мир не меняется.
    ///
    /// Отказ, если id объекта сцены совпадает с сохраняемым объектом, параметр сохраняемого
    /// скрипта или соединение ссылается на объект вне сохраняемой части (он будет удалён), или
    /// сумма объектов превышает лимит мира.
    pub fn check_scene_replacement(&self, scene: &World) -> Result<(), SceneError> {
        let persistent = self.persistent_handles();
        if persistent.len().saturating_add(scene.objects.len()) > MAX_LIVE_OBJECTS {
            return Err(SceneError::new(
                &scene.source_label,
                None,
                "объекты сохраняемой части и сцены превышают лимит мира",
            ));
        }
        let persistent_ids = persistent
            .iter()
            .filter_map(|handle| self.object(*handle))
            .map(|object| object.id.as_str())
            .collect::<HashSet<_>>();
        for object in &scene.objects {
            if persistent_ids.contains(object.id.as_str()) {
                return Err(SceneError::new(
                    &scene.source_label,
                    Some(&object.id),
                    "id объекта сцены совпадает с сохраняемым объектом",
                ));
            }
        }
        for handle in &persistent {
            let Some(object) = self.object(*handle) else {
                continue;
            };
            if let Some(connected) = external_joint_target(object, &persistent_ids) {
                return Err(SceneError::new(
                    &self.source_label,
                    Some(&object.id),
                    format!(
                        "соединение сохраняемого объекта ссылается на несохраняемый объект {connected:?}"
                    ),
                ));
            }
            for params in object
                .lite_scripts
                .iter()
                .map(|script| &script.params)
                .chain(object.heavy_scripts.iter().map(|script| &script.params))
            {
                for (name, value) in params {
                    if let Some(reference) = external_object_reference(value, &persistent_ids) {
                        return Err(SceneError::new(
                            &self.source_label,
                            Some(&object.id),
                            format!(
                                "сохраняемый параметр скрипта {name:?} ссылается на несохраняемый объект {reference:?}"
                            ),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Заменяет несохраняемые объекты объектами `scene`. Хендлы сохраняемых объектов не меняются;
    /// новые объекты получают свободные слоты с новым поколением, поэтому старые хендлы не
    /// совпадают с ними. Активная камера сохраняется, если она сохраняемая; иначе назначается
    /// камера сцены. Ошибки проверяются до изменения мира; при их отсутствии замена завершается.
    pub fn replace_nonpersistent(&mut self, scene: World) -> Result<SceneReplacement, SceneError> {
        self.check_scene_replacement(&scene)?;
        let scene_camera = scene.dense(scene.active_camera).ok_or_else(|| {
            SceneError::new(&scene.source_label, None, "у сцены нет активной камеры")
        })?;
        let roots = self
            .objects
            .iter()
            .filter(|object| !object.keep_on_load && object.parent.is_none())
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let doomed = self.subtree(&roots);
        let camera_removed = doomed.contains(&self.active_camera);
        let previous_camera = self.active_camera;
        if camera_removed {
            // Временно вне мира: удаление не проверяет камеру, а новая назначается после вставки.
            self.active_camera = NO_OBJECT;
        }
        let removed = match self.remove_subtrees(&roots, false) {
            Ok(removed) => removed,
            Err(error) => {
                self.active_camera = previous_camera;
                return Err(error);
            }
        };
        // Точки следа сохраняемых объектов лежат в мировых координатах прежней сцены.
        for object in &mut self.objects {
            object.trail = TrailState::default();
        }
        let added = self.adopt_objects(&scene);
        if camera_removed {
            self.active_camera = added[scene_camera];
        }
        self.source_label = scene.source_label.clone();
        self.probe_scene = scene.probe_scene;
        self.wind = scene.wind;
        self.navigation = scene.navigation;
        Ok(SceneReplacement { removed, added })
    }

    /// Вставляет объекты `scene` в мир на свободные слоты и возвращает их хендлы в порядке
    /// объектов сцены. Топологический порядок и мировые матрицы берутся из уже вычисленной сцены.
    fn adopt_objects(&mut self, scene: &World) -> Vec<ObjectHandle> {
        let base = self.objects.len();
        let handles = scene
            .objects
            .iter()
            .map(|_| self.reserve_object())
            .collect::<Vec<_>>();
        {
            let mut slots = self.slots.borrow_mut();
            for (index, handle) in handles.iter().enumerate() {
                slots.set_live(*handle, base + index);
            }
        }
        for (index, object) in scene.objects.iter().enumerate() {
            let mut adopted = object.clone();
            adopted.handle = handles[index];
            adopted.parent = object
                .parent
                .and_then(|parent| scene.dense(parent))
                .map(|parent| handles[parent]);
            self.indices_by_id
                .insert(adopted.id.clone(), adopted.handle);
            if let Some(root) = scene
                .prefab_instances
                .get(&object.handle)
                .and_then(|root| scene.dense(*root))
            {
                self.prefab_instances.insert(adopted.handle, handles[root]);
            }
            self.objects.push(adopted);
            self.world_matrices.push(scene.world_matrices[index]);
            self.world_rotations.push(scene.world_rotations[index]);
            self.exact_caches.push(scene.exact_caches[index]);
            // Кеш сцены мог содержать отложенные правки, поэтому вставленные объекты помечаются.
            self.dirty.push(true);
            self.any_dirty = true;
            self.last_valid_local_lights
                .push(LastValidLocalLights::default());
        }
        self.topological_order
            .extend(scene.topological_order.iter().map(|&index| base + index));
        for path in &scene.asset_paths {
            if !self.asset_paths.contains(path) {
                self.asset_paths.push(path.clone());
            }
        }
        handles
    }

    pub fn local_transform(&self, handle: ObjectHandle) -> Option<&LocalTransform> {
        self.object(handle).map(|object| &object.transform)
    }

    /// Returns the cached world rotation independent of scale, including zero scale.
    pub fn world_rotation(&self, handle: ObjectHandle) -> Option<Quat> {
        self.world_rotations.get(self.dense(handle)?).copied()
    }

    /// Заменяет локальную трансформацию объекта, сохраняя углы Эйлера в градусах. Ось позиции,
    /// которая не отличается от [`World::local_transform`], сохраняет точное значение.
    pub fn set_local_transform(
        &mut self,
        handle: ObjectHandle,
        transform: LocalTransform,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.reject_static(index)?;
        let pose = self.pose_at(index).with_transform(transform);
        self.write_pose(index, pose);
        Ok(())
    }

    /// Точная локальная поза для последующего возврата через [`World::set_local_pose`].
    pub fn local_pose(&self, handle: ObjectHandle) -> Option<LocalPose> {
        self.dense(handle).map(|index| self.pose_at(index))
    }

    /// Записывает позу целиком, включая точную позицию, без сравнения с текущей.
    pub fn set_local_pose(
        &mut self,
        handle: ObjectHandle,
        pose: LocalPose,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        self.reject_static(index)?;
        self.write_pose(index, pose);
        Ok(())
    }

    fn pose_at(&self, index: usize) -> LocalPose {
        let object = &self.objects[index];
        LocalPose {
            transform: object.transform,
            position: object.exact_position,
        }
    }

    /// Единственная запись локальной позы: проекция `f32` и точная позиция меняются вместе.
    fn write_pose(&mut self, index: usize, pose: LocalPose) {
        let object = &mut self.objects[index];
        object.transform = pose.transform;
        object.exact_position = pose.position;
        self.mark_dirty(index);
    }

    /// Статический ли объект; `None` для неизвестного handle.
    pub fn is_static(&self, handle: ObjectHandle) -> Option<bool> {
        self.object(handle).map(|object| object.is_static)
    }

    /// Ошибка для записи позы или родителя статического объекта.
    pub(crate) fn reject_static(&self, index: usize) -> Result<(), SceneError> {
        let object = &self.objects[index];
        if object.is_static {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "трансформация и родитель статического объекта не меняются",
            ));
        }
        Ok(())
    }

    fn live_index_or_error(&self, handle: ObjectHandle) -> Result<usize, SceneError> {
        self.dense(handle).ok_or_else(|| {
            SceneError::new(
                &self.source_label,
                None,
                format!("неизвестный handle объекта {}", handle.index()),
            )
        })
    }

    /// Sets world pose on a root object while preserving its local scale. A position axis equal
    /// to the current `f32` value keeps its precise coordinate.
    pub fn set_root_pose(
        &mut self,
        handle: ObjectHandle,
        position: Vec3,
        rotation: Quat,
    ) -> Result<(), SceneError> {
        self.write_root_pose(handle, position, None, rotation)?;
        self.recalculate_world_matrices();
        Ok(())
    }

    /// Как [`World::set_root_pose`], но с точной позицией: сравнения с текущим `f32` нет.
    pub fn set_exact_root_pose(
        &mut self,
        handle: ObjectHandle,
        position: WorldPosition,
        rotation: Quat,
    ) -> Result<(), SceneError> {
        self.set_exact_root_poses([(handle, position, rotation)])
            .map_err(|(_, error)| error)
    }

    /// Sets root poses in input order, preserving scales. Updates world transforms once for
    /// the entire successful prefix; an empty prefix leaves unrelated pending dirtiness alone.
    /// On error, returns the zero-based index and error of the first rejected pose.
    pub fn set_root_poses(
        &mut self,
        poses: impl IntoIterator<Item = (ObjectHandle, Vec3, Quat)>,
    ) -> Result<(), (usize, SceneError)> {
        self.write_root_poses(poses.into_iter().map(|(h, p, q)| (h, p, None, q)))
    }

    /// Пакетная запись точных поз с теми же правилами, что у [`World::set_root_poses`].
    pub fn set_exact_root_poses(
        &mut self,
        poses: impl IntoIterator<Item = (ObjectHandle, WorldPosition, Quat)>,
    ) -> Result<(), (usize, SceneError)> {
        self.write_root_poses(poses.into_iter().map(|(h, p, q)| {
            let shown = ScenePosition::from(p).to_array().into();
            (h, shown, Some(p), q)
        }))
    }

    fn write_root_poses(
        &mut self,
        poses: impl Iterator<Item = (ObjectHandle, Vec3, Option<WorldPosition>, Quat)>,
    ) -> Result<(), (usize, SceneError)> {
        let mut changed = false;
        let result = poses
            .enumerate()
            .try_for_each(|(i, (handle, p, exact, q))| {
                self.write_root_pose(handle, p, exact, q)
                    .map_err(|e| (i, e))?;
                changed = true;
                Ok(())
            });
        if changed {
            self.recalculate_world_matrices();
        }
        result
    }

    fn write_root_pose(
        &mut self,
        handle: ObjectHandle,
        position: Vec3,
        exact: Option<WorldPosition>,
        rotation: Quat,
    ) -> Result<(), SceneError> {
        let length_squared = rotation.length_squared();
        if !position.is_finite()
            || !rotation.is_finite()
            || !length_squared.is_finite()
            || length_squared <= 1e-12
        {
            return Err(SceneError::new(
                &self.source_label,
                None,
                "root pose должен содержать конечные position и ненулевой rotation",
            ));
        }

        let index = self.live_index_or_error(handle)?;
        self.reject_static(index)?;
        let object = &self.objects[index];
        if object.parent.is_some() {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "set_root_pose допускается только для корневого объекта",
            ));
        }

        let (yaw, pitch, roll) = rotation.normalize().to_euler(EulerRot::YXZ);
        let transform = LocalTransform {
            position,
            rotation_deg: Vec3::new(pitch, yaw, roll) * (180.0 / std::f32::consts::PI),
            scale: object.transform.scale,
        };
        let mut pose = self.pose_at(index).with_transform(transform);
        if let Some(exact) = exact {
            pose = pose.with_position(exact.into());
        }
        self.write_pose(index, pose);
        Ok(())
    }

    pub fn world_matrix(&self, handle: ObjectHandle) -> Option<Mat4> {
        self.world_matrices.get(self.dense(handle)?).copied()
    }

    /// Камера объекта по текущим мировым матрицам; `None`, если камеры нет или базис невалиден.
    pub fn camera_of(&self, handle: ObjectHandle) -> Option<Camera> {
        let object = self.object(handle)?;
        object.camera.as_ref()?;
        let settings = object.camera_settings.unwrap_or_default();
        crate::document::camera_from_matrix(self.world_matrix(handle)?, settings)
    }

    /// То же, что [`Self::camera_of`], вместе с точной мировой позицией.
    pub fn world_camera_of(&self, handle: ObjectHandle) -> Option<WorldCamera> {
        let index = self.dense(handle)?;
        let object = &self.objects[index];
        object.camera.as_ref()?;
        world_camera_from_matrix(
            self.world_matrices[index],
            self.world_point_at(index),
            object.camera_settings.unwrap_or_default(),
        )
    }

    /// Мировое размещение объекта после последнего пересчёта: точное, если оно представимо.
    pub fn world_point(&self, handle: ObjectHandle) -> Option<WorldPoint> {
        self.dense(handle).map(|index| self.world_point_at(index))
    }

    fn world_point_at(&self, index: usize) -> WorldPoint {
        self.exact_caches[index].position().map_or_else(
            || WorldPoint::Meters(self.world_matrices[index].w_axis.truncate().to_array()),
            WorldPoint::Exact,
        )
    }

    /// Матрица объекта в координатах вида `origin`; `None`, если объекта нет или его позиция
    /// не представима в точном виде.
    pub fn view_matrix(&self, handle: ObjectHandle, origin: ViewOrigin) -> Option<Mat4> {
        let index = self.dense(handle)?;
        matrix_in_view(
            self.world_matrices[index],
            self.world_point_at(index),
            origin,
        )
    }

    /// Звуковой источник объекта, если у него есть `audio_source`.
    pub fn audio_source(&self, handle: ObjectHandle) -> Option<&AudioSourceComponent> {
        self.object(handle)?.audio_source.as_ref()
    }

    /// Звуковая зона объекта, если у него есть `audio_zone`.
    pub fn audio_zone(&self, handle: ObjectHandle) -> Option<&AudioZoneComponent> {
        self.object(handle)?.audio_zone.as_ref()
    }

    /// Acoustic shape of an object, if it has `acoustic_shape`.
    pub fn acoustic_shape(&self, handle: ObjectHandle) -> Option<&AcousticShapeComponent> {
        self.object(handle)?.acoustic_shape.as_ref()
    }

    /// Probe volume of an object, if it has `acoustic_probes`.
    pub fn acoustic_probes(&self, handle: ObjectHandle) -> Option<&AcousticProbesComponent> {
        self.object(handle)?.acoustic_probes.as_ref()
    }

    /// Аниматор объекта, если у него есть `animator`.
    pub fn animator(&self, handle: ObjectHandle) -> Option<&AnimatorComponent> {
        self.object(handle)?.animator.as_ref()
    }
    /// Эмиттер частиц объекта, если у него есть `particle_emitter`.
    pub fn particle_emitter(&self, handle: ObjectHandle) -> Option<&ParticleEmitterComponent> {
        self.object(handle)?.particle_emitter.as_ref()
    }

    /// Объёмный туман объекта, если у него есть `volumetric_fog`.
    pub fn volumetric_fog(&self, handle: ObjectHandle) -> Option<&VolumetricFogComponent> {
        self.object(handle)?.volumetric_fog.as_ref()
    }

    /// Сохраняет поколение при перестроении одного открытого документа редактора.
    pub fn retain_probe_scene(&mut self, previous: &World) {
        self.probe_scene = previous.probe_scene;
    }

    pub fn decal(&self, handle: ObjectHandle) -> Option<&crate::DecalComponent> {
        self.object(handle)?.decal.as_ref()
    }

    pub fn reflection_probe(&self, handle: ObjectHandle) -> Option<&ReflectionProbeComponent> {
        self.object(handle)?.reflection_probe.as_ref()
    }

    /// Сетевой идентификатор объекта, если у него есть `network_identity`.
    pub fn network_identity(&self, handle: ObjectHandle) -> Option<&NetworkIdentityComponent> {
        self.object(handle)?.network_identity.as_ref()
    }

    /// Сетевая трансформация объекта, если у него есть `network_transform`.
    pub fn network_transform(&self, handle: ObjectHandle) -> Option<&NetworkTransformComponent> {
        self.object(handle)?.network_transform.as_ref()
    }

    /// Игровой UI объекта, если у него есть `ui_canvas`.
    pub fn ui_canvas(&self, handle: ObjectHandle) -> Option<&UiCanvasComponent> {
        self.object(handle)?.ui_canvas.as_ref()
    }

    /// Пути `[[assets]]` сцены в порядке документа.
    pub fn asset_paths(&self) -> &[VirtualPath] {
        &self.asset_paths
    }

    /// Настройки камеры; `None`, если объект не содержит Camera component.
    pub fn camera_settings(&self, handle: ObjectHandle) -> Option<&CameraSettings> {
        self.object(handle)?.camera.as_ref()?;
        self.object(handle)?.camera_settings.as_ref()
    }

    /// Apply the scene override on asset load, leaving subsequent script edits independent.
    pub fn set_camera_asset_settings(
        &mut self,
        handle: ObjectHandle,
        mut settings: CameraSettings,
    ) -> Result<(), SceneError> {
        if let Some(far) = self
            .object(handle)
            .and_then(|o| o.camera.as_ref())
            .and_then(|c| c.far)
        {
            settings.projection.far = far;
        }
        self.set_camera_settings(handle, settings)
    }

    /// Проверяет и заменяет настройки существующей камеры.
    pub fn set_camera_settings(
        &mut self,
        handle: ObjectHandle,
        settings: CameraSettings,
    ) -> Result<(), SceneError> {
        settings.validate().map_err(|error| {
            let object_id = self.object(handle).map(|object| object.id.as_str());
            SceneError::new(&self.source_label, object_id, error.message)
        })?;
        let index = self.live_index_or_error(handle)?;
        let object = &mut self.objects[index];
        if object.camera.is_none() {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "у объекта нет Camera component",
            ));
        }
        object.camera_settings = Some(settings);
        Ok(())
    }

    /// Проверяет коллайдер существующего объекта без записи. Только примитивы: mesh-формы
    /// строятся из модели при загрузке сцены и не задаются из скрипта.
    pub fn check_collider(
        &self,
        handle: ObjectHandle,
        collider: &ColliderComponent,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if self.objects[index].collider.is_none() {
            return Err(self.component_error(index, "у объекта нет Collider component"));
        }
        let finite = collider
            .half_extents
            .into_iter()
            .chain(collider.offset)
            .chain([
                collider.radius,
                collider.height,
                collider.friction,
                collider.restitution,
            ])
            .all(f32::is_finite);
        let valid = match collider.shape {
            ColliderShape::Box => collider.half_extents.into_iter().all(|value| value > 0.0),
            ColliderShape::Sphere => collider.radius > 0.0,
            ColliderShape::Capsule => collider.radius > 0.0 && collider.height > 0.0,
            ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => false,
        };
        if !finite
            || !valid
            || collider.friction < 0.0
            || !(0.0..=1.0).contains(&collider.restitution)
        {
            return Err(self.component_error(
                index,
                "collider требует конечные размеры > 0 у box/sphere/capsule, трение >= 0 и restitution в [0, 1]",
            ));
        }
        Ok(())
    }

    /// Проверяет и заменяет коллайдер существующего объекта.
    pub fn set_collider(
        &mut self,
        handle: ObjectHandle,
        collider: ColliderComponent,
    ) -> Result<(), SceneError> {
        self.check_collider(handle, &collider)?;
        let index = self.live_index_or_error(handle)?;
        self.objects[index].collider = Some(collider);
        Ok(())
    }

    /// Проверяет rigid body существующего объекта с коллайдером без записи. Dynamic проверяется
    /// по текущему родителю, поэтому заявка `SetParent` в том же вызове должна идти через копию мира.
    pub fn check_rigid_body(
        &self,
        handle: ObjectHandle,
        body: &RigidBodyComponent,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if self.objects[index].rigid_body.is_none() {
            return Err(self.component_error(index, "у объекта нет RigidBody component"));
        }
        let finite = [
            body.mass,
            body.linear_damping,
            body.angular_damping,
            body.gravity_scale,
        ]
        .into_iter()
        .all(f32::is_finite);
        if !finite
            || body.linear_damping < 0.0
            || body.angular_damping < 0.0
            || (body.kind == RigidBodyKind::Dynamic && body.mass <= 0.0)
        {
            return Err(self.component_error(
                index,
                "rigid_body требует конечные значения, демпфирование >= 0 и массу > 0 для dynamic",
            ));
        }
        if body.kind != RigidBodyKind::Static && self.objects[index].is_static {
            return Err(self.component_error(
                index,
                "статический объект не может иметь dynamic или kinematic rigid_body",
            ));
        }
        if body.kind == RigidBodyKind::Dynamic && self.objects[index].parent.is_some() {
            return Err(
                self.component_error(index, "dynamic rigid body должен быть корневым объектом")
            );
        }
        Ok(())
    }

    /// Проверяет и заменяет rigid body существующего объекта с коллайдером.
    pub fn set_rigid_body(
        &mut self,
        handle: ObjectHandle,
        body: RigidBodyComponent,
    ) -> Result<(), SceneError> {
        self.check_rigid_body(handle, &body)?;
        let index = self.live_index_or_error(handle)?;
        if self.objects[index].is_dynamic_body() && body.kind != RigidBodyKind::Dynamic {
            self.check_joints(&HashMap::new(), &HashMap::from([(handle, body.kind)]))?;
        }
        self.objects[index].rigid_body = Some(body);
        Ok(())
    }

    /// Проверяет соединения после набора ещё не применённых правок: `joints` заменяет соединения
    /// владельцев (`None` удаляет), `bodies` — виды тел. Соединения, которых правки не касаются,
    /// уже верны и не проверяются.
    pub fn check_joints(
        &self,
        joints: &HashMap<ObjectHandle, Option<JointComponent>>,
        bodies: &HashMap<ObjectHandle, RigidBodyKind>,
    ) -> Result<(), SceneError> {
        for &owner in joints.keys() {
            self.live_index_or_error(owner)?;
        }
        let body = |object: &WorldObject| {
            let kind = bodies.get(&object.handle).copied();
            JointBody::new(
                object.collider.is_some(),
                object.character_controller.is_some(),
                kind.or(object.rigid_body.map(|body| body.kind)),
            )
        };
        for (index, object) in self.objects.iter().enumerate() {
            let pending = joints.get(&object.handle);
            let Some(joint) = pending.map_or(object.joint.as_ref(), Option::as_ref) else {
                continue;
            };
            let target = joint
                .connected
                .as_deref()
                .map(|id| {
                    self.object_by_id(id).ok_or_else(|| {
                        self.component_error(
                            index,
                            &format!("объект joint.connected {id:?} не существует"),
                        )
                    })
                })
                .transpose()?;
            let affected = pending.is_some()
                || bodies.contains_key(&object.handle)
                || target.is_some_and(|target| bodies.contains_key(&target.handle));
            if !affected {
                continue;
            }
            let problem = if target.is_some_and(|target| target.handle == object.handle) {
                Some("joint.connected не может ссылаться на сам объект")
            } else {
                joint_problem(joint)
                    .or_else(|| joint_bodies_problem(body(object), target.map(body)))
            };
            if let Some(problem) = problem {
                return Err(self.component_error(index, problem));
            }
        }
        Ok(())
    }

    /// Соединение объекта; `None`, если его нет или хендл не жив.
    pub fn joint(&self, handle: ObjectHandle) -> Option<&JointComponent> {
        self.object(handle)?.joint.as_ref()
    }

    /// Проверяет и заменяет соединение объекта; `None` удаляет его.
    pub fn set_joint(
        &mut self,
        handle: ObjectHandle,
        joint: Option<JointComponent>,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let joints = HashMap::from([(handle, joint)]);
        self.check_joints(&joints, &HashMap::new())?;
        self.objects[index].joint = joints.into_values().next().flatten();
        Ok(())
    }

    /// Сплайн объекта; `None`, если его нет или хендл не жив.
    pub fn spline(&self, handle: ObjectHandle) -> Option<&SplineComponent> {
        self.object(handle)?.spline.as_ref()
    }

    /// Проверяет и заменяет сплайн объекта; `None` удаляет его.
    pub fn set_spline(
        &mut self,
        handle: ObjectHandle,
        spline: Option<SplineComponent>,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if let Some(problem) = spline.as_ref().and_then(spline_problem) {
            return Err(self.component_error(index, &problem));
        }
        self.objects[index].spline = spline;
        Ok(())
    }

    /// Лента сплайна объекта; `None`, если её нет или хендл не жив.
    pub fn spline_mesh(&self, handle: ObjectHandle) -> Option<&SplineMeshComponent> {
        self.object(handle)?.spline_mesh.as_ref()
    }

    /// Проверяет и заменяет настройки существующей ленты сплайна.
    pub fn set_spline_mesh(
        &mut self,
        handle: ObjectHandle,
        mesh: SplineMeshComponent,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if let Some(problem) = spline_mesh_problem(&mesh) {
            return Err(self.component_error(index, &problem));
        }
        if self.objects[index].spline_mesh.is_none() {
            return Err(self.component_error(index, "у объекта нет spline_mesh"));
        }
        self.objects[index].spline_mesh = Some(mesh);
        Ok(())
    }

    /// Настройки следа объекта; `None`, если их нет или хендл не жив.
    pub fn trail_renderer(&self, handle: ObjectHandle) -> Option<&TrailRendererComponent> {
        self.object(handle)?.trail_renderer.as_ref()
    }

    /// Проверяет и заменяет настройки существующего следа. Точки сохраняются.
    pub fn set_trail_renderer(
        &mut self,
        handle: ObjectHandle,
        trail: TrailRendererComponent,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if let Some(problem) = trail_problem(&trail) {
            return Err(self.component_error(index, &problem));
        }
        if self.objects[index].trail_renderer.is_none() {
            return Err(self.component_error(index, "у объекта нет trail_renderer"));
        }
        self.objects[index].trail_renderer = Some(trail);
        Ok(())
    }

    /// Выполняет команду следа. Добавленная точка получает текущее время часов следов.
    pub fn apply_trail_command(
        &mut self,
        handle: ObjectHandle,
        command: TrailCommand,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let now = self.trail_time;
        let object = &mut self.objects[index];
        let Some(settings) = &object.trail_renderer else {
            return Err(self.component_error(index, "у объекта нет trail_renderer"));
        };
        match command {
            TrailCommand::AddPoint { position, normal } => {
                if settings.source != TrailSource::Points {
                    return Err(
                        self.component_error(index, "trail_renderer.source должен быть points")
                    );
                }
                object.trail.push(settings, [position; 2], normal, now);
            }
            TrailCommand::Break => object.trail.break_section(),
            TrailCommand::Clear => object.trail = TrailState::default(),
        }
        Ok(())
    }

    /// Часы следов в секундах; возраст точки — их разность с [`crate::TrailPoint::born`].
    pub fn trail_time(&self) -> f64 {
        self.trail_time
    }

    /// Продвигает следы на масштабированный шаг игры: добавляет точки клинков по мировым матрицам
    /// последнего пересчёта и удаляет истёкшие. Нулевой шаг не меняет ничего.
    pub fn advance_trails(&mut self, dt: f32) {
        if !(dt.is_finite() && dt > 0.0)
            || self
                .objects
                .iter()
                .all(|object| object.trail_renderer.is_none())
        {
            return;
        }
        self.trail_time += f64::from(dt);
        let now = self.trail_time;
        let active = self.active_flags();
        let points = (0..self.objects.len())
            .map(|index| self.world_point_at(index))
            .collect::<Vec<_>>();
        for (index, object) in self.objects.iter_mut().enumerate() {
            let Some(settings) = &object.trail_renderer else {
                continue;
            };
            if !active[index] || !settings.emitting {
                object.trail.break_section();
            } else if settings.source == TrailSource::Blade {
                match blade_edges(settings, self.world_matrices[index], points[index]) {
                    Some(edges) => object.trail.push(settings, edges, Vec3::ZERO, now),
                    None => object.trail.break_section(),
                }
            }
            object.trail.expire(settings.lifetime, now);
        }
    }

    /// Переключает вид камеры только в текущем мире.
    pub fn set_player_camera_mode(
        &mut self,
        handle: ObjectHandle,
        mode: crate::PlayerCameraMode,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let Some(player) = &mut self.objects[index].player_controller else {
            return Err(self.component_error(index, "у объекта нет player_controller"));
        };
        player.mode = mode;
        Ok(())
    }

    /// Проверяет character controller существующего объекта без записи.
    pub fn check_character_controller(
        &self,
        handle: ObjectHandle,
        controller: &CharacterControllerComponent,
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        if self.objects[index].character_controller.is_none() {
            return Err(self.component_error(index, "у объекта нет CharacterController component"));
        }
        let finite = [
            controller.radius,
            controller.height,
            controller.step_height,
            controller.max_slope_deg,
            controller.snap_distance,
            controller.skin,
            controller.push_strength,
            controller.gravity_scale,
            controller.jump_height,
        ]
        .into_iter()
        .all(f32::is_finite);
        if !finite
            || controller.radius <= 0.0
            || controller.height <= 0.0
            || controller.step_height < 0.0
            || !(0.0 < controller.max_slope_deg && controller.max_slope_deg < 90.0)
            || controller.snap_distance < 0.0
            || controller.skin < 0.0
            || controller.push_strength < 0.0
            || controller.gravity_scale < 0.0
            || controller.jump_height < 0.0
        {
            return Err(self.component_error(
                index,
                "character_controller требует положительные radius/height, slope в (0, 90) и остальные значения >= 0",
            ));
        }
        let id = &self.objects[index].id;
        let jointed = self.objects[index].joint.is_some()
            || self.objects.iter().any(|object| {
                object
                    .joint
                    .as_ref()
                    .is_some_and(|joint| joint.connected.as_ref() == Some(id))
            });
        if jointed {
            return Err(self.component_error(index, CHARACTER_JOINT_PROBLEM));
        }
        Ok(())
    }

    /// Проверяет и заменяет character controller существующего объекта.
    pub fn set_character_controller(
        &mut self,
        handle: ObjectHandle,
        controller: CharacterControllerComponent,
    ) -> Result<(), SceneError> {
        self.check_character_controller(handle, &controller)?;
        let index = self.live_index_or_error(handle)?;
        self.objects[index].character_controller = Some(controller);
        Ok(())
    }

    fn component_error(&self, index: usize, message: &str) -> SceneError {
        SceneError::new(&self.source_label, Some(&self.objects[index].id), message)
    }

    /// Постобработка камеры; `None`, если объект не содержит Camera component.
    pub fn post_process(&self, handle: ObjectHandle) -> Option<&PostProcessSettings> {
        self.object(handle)?.camera.as_ref()?;
        self.object(handle)?.post_process.as_ref()
    }

    /// Проверяет и заменяет постобработку существующей камеры. Общий файл `.postprocess`
    /// не меняется: правится только копия этой камеры.
    pub fn set_post_process(
        &mut self,
        handle: ObjectHandle,
        settings: PostProcessSettings,
    ) -> Result<(), SceneError> {
        settings.validate().map_err(|error| {
            let object_id = self.object(handle).map(|object| object.id.as_str());
            SceneError::new(&self.source_label, object_id, error.message)
        })?;
        let index = self.live_index_or_error(handle)?;
        let object = &mut self.objects[index];
        if object.camera.is_none() {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "у объекта нет Camera component",
            ));
        }
        object.post_process = Some(settings);
        Ok(())
    }

    /// Экранные шейдеры камеры по порядку записи; `None`, если объект не содержит Camera component.
    pub fn screen_shaders(&self, handle: ObjectHandle) -> Option<&[ScreenShaderRef]> {
        self.object(handle)?
            .camera
            .as_ref()
            .map(|camera| camera.screen_shaders.as_slice())
    }

    /// Меняет включение и параметры существующего слота экранного шейдера камеры. Путь и стадия
    /// не меняются: смена шейдера требует компиляции и не входит в текущую версию. Параметры
    /// дополняются нулями до шестнадцати.
    pub fn set_screen_shader(
        &mut self,
        handle: ObjectHandle,
        slot: usize,
        enabled: bool,
        params: &[f32],
    ) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let object = &mut self.objects[index];
        let Some(camera) = object.camera.as_mut() else {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "у объекта нет Camera component",
            ));
        };
        if params.len() > MAX_SCREEN_SHADER_PARAMS || !params.iter().all(|value| value.is_finite())
        {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "параметры экранного шейдера должны быть конечными и не длиннее 16",
            ));
        }
        let Some(shader) = camera.screen_shaders.get_mut(slot) else {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                format!("у камеры нет экранного шейдера с индексом {slot}"),
            ));
        };
        shader.enabled = enabled;
        shader.params = params.to_vec();
        Ok(())
    }

    /// Читает `.rvephysmat` коллайдеров и тирейна через общий кеш и заполняет разрешённые материалы.
    pub fn resolve_physics_materials(
        &mut self,
        read: &mut dyn FnMut(&VirtualPath) -> Result<String, String>,
    ) -> Result<(), SceneError> {
        let mut cache = BTreeMap::new();
        for object in &mut self.objects {
            if let Some(terrain) = object.terrain.as_mut() {
                terrain.resolved_material = resolve_material(
                    terrain.physics_material.as_ref(),
                    &self.source_label,
                    &object.id,
                    read,
                    &mut cache,
                )?;
            }
            if let Some(collider) = object.collider.as_mut() {
                resolve_collider_material(
                    collider,
                    &self.source_label,
                    &object.id,
                    read,
                    &mut cache,
                )?;
            }
        }
        Ok(())
    }

    /// Возвращает handle камеры, активной при построении кадра.
    pub fn active_camera(&self) -> ObjectHandle {
        self.active_camera
    }

    /// Возвращает флаги курсора активной камеры; без camera component — значения по умолчанию.
    pub fn active_camera_cursor(&self) -> CameraCursor {
        self.object(self.active_camera)
            .and_then(|object| object.camera.as_ref())
            .map(|camera| camera.cursor)
            .unwrap_or_default()
    }

    /// Назначает активной существующую камеру.
    pub fn set_active_camera(&mut self, handle: ObjectHandle) -> Result<(), SceneError> {
        let index = self.live_index_or_error(handle)?;
        let object = &self.objects[index];
        if object.camera.is_none() {
            return Err(SceneError::new(
                &self.source_label,
                Some(&object.id),
                "у объекта нет Camera component",
            ));
        }
        self.active_camera = handle;
        Ok(())
    }

    /// Пересчитывает мировые матрицы и вращения помеченных объектов и их потомков. После вызова
    /// кеш [`World::world_matrix`] и [`World::world_rotation`] совпадает с полным пересчётом.
    /// При чистом мире ничего не делает.
    pub fn recalculate_world_matrices(&mut self) {
        if !self.any_dirty {
            return;
        }
        #[cfg(test)]
        DIRTY_PASSES.with(|count| count.set(count.get() + 1));
        for position in 0..self.topological_order.len() {
            let index = self.topological_order[position];
            let parent = self.parent_index(index);
            // Родитель стоит раньше в порядке топологии: его метка уже означает «пересчитан в
            // этом проходе», потому что метка ставится только при пересчёте.
            let parent_recomputed = parent.is_some_and(|parent| self.dirty[parent]);
            if self.dirty[index] || parent_recomputed {
                self.update_world_transform(index, parent);
                self.dirty[index] = true;
            }
        }
        self.dirty.fill(false);
        self.any_dirty = false;
    }

    /// Помечает объект, у которого изменились локальная трансформация или родитель.
    fn mark_dirty(&mut self, index: usize) {
        self.dirty[index] = true;
        self.any_dirty = true;
    }

    /// Полный безусловный пересчёт: эталон для проверки инкрементального пересчёта.
    #[cfg(test)]
    fn recalculate_all_for_test(&mut self) {
        self.exact_caches.fill(ExactCache::UNKNOWN);
        for position in 0..self.topological_order.len() {
            let index = self.topological_order[position];
            let parent = self.parent_index(index);
            self.update_world_transform(index, parent);
        }
    }

    /// Плотный индекс родителя объекта с плотным индексом `index`.
    fn parent_index(&self, index: usize) -> Option<usize> {
        self.objects[index]
            .parent
            .and_then(|parent| self.dense(parent))
    }

    /// Пересчитывает мировую матрицу и вращение объекта; родитель уже должен быть пересчитан.
    fn update_world_transform(&mut self, index: usize, parent: Option<usize>) {
        record_transform_update();
        let transform = self.objects[index].transform;
        let local = transform.matrix();
        self.world_matrices[index] = compose_world_matrix(local, parent, &self.world_matrices);
        let local_rotation = rotation_quat(transform);
        self.world_rotations[index] = match parent {
            Some(parent) => (self.world_rotations[parent] * local_rotation).normalize(),
            None => local_rotation,
        };
        let position = self.objects[index].exact_position;
        ExactCache::update(
            &mut self.exact_caches,
            index,
            parent,
            position,
            transform.rotation_deg,
            transform.scale,
        );
    }

    /// Строит кадр и возвращает первые предупреждения о невалидных базисах и позициях вне
    /// диапазона точных координат. Кадр один на все виды: их копии даёт [`SceneFrame::into_view`].
    /// Для камеры или света сохраняется последнее валидное динамическое состояние.
    /// Камера кадра задаётся `active_camera`; при невалидном базисе используется последнее валидное состояние.
    pub fn build_frame(&mut self) -> (SceneFrame, Vec<SceneWarning>) {
        self.recalculate_world_matrices();
        let mut warnings = Vec::new();
        let mut camera_state = self.last_valid_camera;
        // Неактивный или отсутствующий направленный свет сбрасывает кэш: сцена не должна
        // освещаться последним светом, которого больше нет в кадре.
        let active = self.active_flags();
        let directional_active = self.objects.iter().zip(&active).any(|(object, &active)| {
            active && object.light_enabled && object.directional_light.is_some()
        });
        if !directional_active {
            self.last_valid_light = LightState::default();
        }
        let mut light = self.last_valid_light;
        let mut local_lights = Vec::new();
        let mut local_light_positions = Vec::new();
        let points = (0..self.objects.len())
            .map(|index| self.world_point_at(index))
            .collect::<Vec<_>>();
        for (index, point) in points.iter().enumerate() {
            if point.exact().is_none() && self.world_matrices[index].is_finite() {
                self.warn_out_of_range(index, active[index], &mut warnings);
            }
        }

        for (index, &is_active) in active.iter().enumerate() {
            let matrix = self.world_matrices[index];
            let camera_settings = (self.active_camera == self.objects[index].handle)
                .then(|| self.objects[index].camera_settings.unwrap_or_default());
            let lights_on = is_active && self.objects[index].light_enabled;
            let light_settings = self.objects[index].directional_light.filter(|_| lights_on);
            let point_settings = self.objects[index].point_light.filter(|_| lights_on);
            let spot_settings = self.objects[index].spot_light.filter(|_| lights_on);
            if let Some(settings) = camera_settings {
                if let Some(value) = world_camera_from_matrix(matrix, points[index], settings) {
                    let state = (value, settings);
                    camera_state = Some(state);
                    self.last_valid_camera = Some(state);
                } else {
                    self.warn_invalid_basis(index, "камеры", &mut warnings);
                }
            }
            if let Some(settings) = light_settings {
                if let Some(direction) = light_direction_from_matrix(matrix) {
                    let value = light_state(settings, direction);
                    light = value;
                    self.last_valid_light = value;
                } else {
                    self.warn_invalid_basis(index, "направленного света", &mut warnings);
                }
            }
            if let Some(settings) = point_settings {
                if let Some(position) = local_light_position_from_matrix(matrix) {
                    self.last_valid_local_lights[index].point = Some((
                        LocalLightState::Point {
                            position,
                            color: settings.color,
                            intensity: settings.intensity,
                            range: settings.range,
                            shadows: settings.shadows,
                        },
                        points[index],
                    ));
                } else {
                    self.warn_invalid_basis(index, "точечного света", &mut warnings);
                }
            } else {
                self.last_valid_local_lights[index].point = None;
            }
            if let Some(settings) = spot_settings {
                if let (Some(position), Some(direction)) = (
                    local_light_position_from_matrix(matrix),
                    light_direction_from_matrix(matrix),
                ) {
                    let object = &self.objects[index];
                    let projector = object.projector.as_ref().map(|projector| ProjectorState {
                        object: object.handle,
                        shape: projector.shape,
                        has_image: projector.image.is_some(),
                        right: projector_right(matrix, self.world_rotations[index], direction),
                    });
                    self.last_valid_local_lights[index].spot = Some((
                        LocalLightState::Spot {
                            position,
                            direction,
                            color: settings.color,
                            intensity: settings.intensity,
                            range: settings.range,
                            inner_angle_deg: settings.inner_angle_deg,
                            outer_angle_deg: settings.outer_angle_deg,
                            shadows: settings.shadows,
                            projector,
                        },
                        points[index],
                    ));
                } else {
                    self.warn_invalid_basis(index, "spot света", &mut warnings);
                }
            } else {
                self.last_valid_local_lights[index].spot = None;
            }
            let last = self.last_valid_local_lights[index];
            for (state, position) in [last.point, last.spot].into_iter().flatten() {
                local_lights.push(state);
                local_light_positions.push(position);
            }
        }

        // from_document проверяет сцену и сразу фиксирует её первый валидный базис камеры.
        let (world_camera, view) =
            camera_state.expect("World::from_document initializes the validated camera");
        let meshes = self
            .objects
            .iter()
            .enumerate()
            .filter(|(index, object)| {
                active[*index]
                    && object.mesh_renderer.is_some()
                    && object.mesh_visible
                    && !object.renders_mesh_particles()
            })
            .map(|(index, object)| {
                let material = object
                    .mesh_renderer
                    .as_ref()
                    .and_then(|mesh| mesh.material.as_ref());
                MeshInstance {
                    object: object.handle,
                    layer: object.layer,
                    wetness: material.and_then(|m| m.wetness),
                    ripple_strength: material.and_then(|m| m.ripple_strength),
                    model: self.world_matrices[index],
                    position: points[index],
                }
            })
            .collect();
        let particle_emitters = self
            .objects
            .iter()
            .enumerate()
            .filter(|(index, object)| active[*index] && object.particle_emitter.is_some())
            .map(|(index, object)| ParticleEmitterInstance {
                wind_influence: object.particle_emitter.as_ref().unwrap().wind_influence,
                object: object.handle,
                emitting: object.particles_playing,
                model: self.world_matrices[index],
                position: points[index],
                mesh: object.renders_mesh_particles().then(|| {
                    let material = object
                        .mesh_renderer
                        .as_ref()
                        .and_then(|mesh| mesh.material.as_ref());
                    ParticleMeshInstance {
                        visible: object.mesh_visible,
                        wetness: material.and_then(|material| material.wetness),
                        ripple_strength: material.and_then(|material| material.ripple_strength),
                    }
                }),
            })
            .collect();
        let mut decals = Vec::new();
        let mut reflection_probes = Vec::new();
        for (index, object) in self.objects.iter().enumerate() {
            if !active[index] {
                continue;
            }
            if let Some(decal) = &object.decal {
                decals.push(crate::DecalInstance {
                    object: object.handle,
                    model: self.world_matrices[index],
                    position: points[index],
                    decal: decal.clone(),
                    is_static: object.is_static,
                });
            }
            let Some(probe) = object.reflection_probe else {
                continue;
            };
            match probe.instance(object.handle, self.world_matrices[index], points[index]) {
                Ok(mut instance) => {
                    instance.scene = self.probe_scene;
                    reflection_probes.push(instance)
                }
                Err(problem) if self.invalid_probe_reported.insert(object.handle) => {
                    warnings.push(SceneWarning {
                        source: self.source_label.clone(),
                        object_id: object.id.clone(),
                        message: problem.into(),
                    })
                }
                Err(_) => (),
            }
        }
        decals.sort_unstable_by_key(|instance| {
            let object = self.object(instance.object).expect("active decal object");
            (instance.decal.order, object.id.as_str())
        });
        let fog_volumes = self
            .objects
            .iter()
            .enumerate()
            .filter(|(index, _)| active[*index])
            .filter_map(|(index, object)| {
                Some(FogVolumeInstance {
                    object: object.handle,
                    model: self.world_matrices[index],
                    position: points[index],
                    fog: object.volumetric_fog?,
                })
            })
            .collect();
        let terrains = self
            .objects
            .iter()
            .enumerate()
            .filter_map(|(index, object)| {
                let component = object.terrain.as_ref()?;
                active[index].then(|| TerrainInstance {
                    object: object.handle,
                    layer: object.layer,
                    path: component.terrain.clone(),
                    origin: self.world_matrices[index].w_axis.truncate().to_array(),
                    position: points[index],
                    casts_shadow: component.casts_shadow,
                })
            })
            .collect();
        let has_light = directional_active;
        let environment_owner = self
            .objects
            .iter()
            .zip(&active)
            .position(|(object, &active)| active && object.environment.is_some());
        let environment = environment_owner.and_then(|index| {
            let component = self.objects[index].environment.as_ref()?.clone();
            let rotation = self.world_rotations[index];
            let length_squared = rotation.length_squared();
            if !rotation.is_finite() || !length_squared.is_finite() || length_squared <= 1e-12 {
                self.warn_invalid_basis(index, "environment", &mut warnings);
                return self.last_valid_environment.clone();
            }
            let state = EnvironmentState {
                component,
                rotation: Mat3::from_quat(rotation.normalize()).to_cols_array_2d(),
                sun_direction: has_light.then(|| light.direction.map(|value| -value)),
            };
            self.last_valid_environment = Some(state.clone());
            Some(state)
        });

        let post_process = self
            .object(self.active_camera)
            .and_then(|object| object.post_process.clone())
            .unwrap_or_default();
        let screen_shaders = self
            .object(self.active_camera)
            .and_then(|object| object.camera.as_ref())
            .map(|camera| camera.screen_shaders.clone())
            .unwrap_or_default();

        (
            SceneFrame {
                origin: ViewOrigin::Absolute,
                camera: world_camera.absolute,
                world_camera,
                view,
                post_process,
                screen_shaders,
                light,
                local_lights,
                local_light_positions,
                environment,
                meshes,
                particle_emitters,
                fog_volumes,
                reflection_probes,
                decals,
                terrains,
            },
            warnings,
        )
    }

    /// Сообщает один раз на объект, что точный вид пропускает его пространственные компоненты,
    /// и один раз на камеру, что её вид рисуется прежним способом.
    fn warn_out_of_range(&mut self, index: usize, active: bool, warnings: &mut Vec<SceneWarning>) {
        let object = &self.objects[index];
        let spatial = active
            && (object.mesh_renderer.is_some()
                || object.point_light.is_some()
                || object.spot_light.is_some()
                || object.volumetric_fog.is_some()
                || object.decal.is_some()
                || object.reflection_probe.is_some()
                || object.particle_emitter.is_some()
                || object.trail_renderer.is_some()
                || object.spline_mesh.is_some()
                || object.terrain.is_some());
        for (camera, present, message) in [
            (
                false,
                spatial,
                "мировая позиция вне диапазона точных координат: меши, локальный свет, туман, \
                 декали, зонды, частицы, ленты и тирейн объекта не рисуются",
            ),
            (
                true,
                object.camera.is_some(),
                "позиция камеры вне диапазона точных координат: её вид рисуется в прежних \
                 координатах f32",
            ),
        ] {
            if present && self.out_of_range_reported.insert((object.handle, camera)) {
                warnings.push(SceneWarning {
                    source: self.source_label.clone(),
                    object_id: object.id.clone(),
                    message: message.to_owned(),
                });
            }
        }
    }

    fn warn_invalid_basis(
        &mut self,
        index: usize,
        component: &str,
        warnings: &mut Vec<SceneWarning>,
    ) {
        let object = &self.objects[index];
        if self.invalid_basis_reported.insert(object.handle) {
            warnings.push(SceneWarning {
                source: self.source_label.clone(),
                object_id: object.id.clone(),
                message: format!("невалидный базис {component}"),
            });
        }
    }
}

impl World {
    /// Создаёт объекты шаблона на зарезервированных хендлах, по одному на объект шаблона
    /// в его порядке; возвращает эти хендлы. При отказе резервы освобождаются, мир не меняется.
    ///
    /// Явный id проверяется по формату `[A-Za-z0-9_-]{1,64}` и на коллизию с живыми объектами;
    /// раскрытые id не длиннее 255 байт. Сгенерированный id занимает первый свободный номер.
    /// Резервы без id проверяет вызывающая сторона: `World` их не знает.
    pub fn spawn(
        &mut self,
        reserved: Vec<ObjectHandle>,
        template: &PrefabTemplate,
        options: SpawnOptions,
    ) -> Result<Vec<ObjectHandle>, SceneError> {
        let (root_id, serial) = match &options.id {
            Some(id) => (id.clone(), None),
            None => {
                let serial = self.free_generated_serial(template);
                (format!("{}@{serial}", template.stem()), Some(serial))
            }
        };
        let ids = match self.check_spawn(&reserved, template, &options, &root_id) {
            Ok(ids) => ids,
            Err(error) => {
                for handle in reserved {
                    self.release_reservation(handle);
                }
                return Err(error);
            }
        };
        if let Some(serial) = serial {
            self.spawn_serial = serial + 1;
        }
        self.insert_spawned(&reserved, template, options, ids);
        Ok(reserved)
    }

    /// Первый номер `<stem>@<serial>`, при котором ни корень, ни дети не заняты живыми объектами.
    /// Занятые номера пропускаются, поэтому автоидентификатор не блокируется чужим id.
    fn free_generated_serial(&self, template: &PrefabTemplate) -> u64 {
        (self.spawn_serial..)
            .find(|serial| {
                let root_id = format!("{}@{serial}", template.stem());
                spawned_ids(&root_id, template)
                    .iter()
                    .all(|id| !self.indices_by_id.contains_key(id))
            })
            .expect("номера генерируемых id не исчерпаны")
    }

    fn check_spawn(
        &self,
        reserved: &[ObjectHandle],
        template: &PrefabTemplate,
        options: &SpawnOptions,
        root_id: &str,
    ) -> Result<Vec<String>, SceneError> {
        template.check_spawnable()?;
        let source = &self.source_label;
        if options.parent.is_some() && template.objects[template.root].keep_on_load {
            return Err(SceneError::new(
                source,
                Some(root_id),
                "keep_on_load is only valid on a root object",
            ));
        }
        if let Some(id) = &options.id
            && !valid_ascii_name(id, true)
        {
            return Err(SceneError::new(
                source,
                Some(id.as_str()),
                "id spawn-объекта должен соответствовать [A-Za-z0-9_-]{1,64}",
            ));
        }
        if reserved.len() != template.objects.len() {
            return Err(SceneError::new(
                source,
                Some(root_id),
                format!(
                    "для префаба нужно {} резервов, получено {}",
                    template.objects.len(),
                    reserved.len()
                ),
            ));
        }
        let mut distinct = HashSet::with_capacity(reserved.len());
        if !reserved
            .iter()
            .all(|&handle| self.is_reserved(handle) && distinct.insert(handle))
        {
            return Err(SceneError::new(
                source,
                Some(root_id),
                "резерв не активен или повторяется",
            ));
        }
        if self.objects.len() + reserved.len() > MAX_LIVE_OBJECTS {
            return Err(SceneError::new(
                source,
                Some(root_id),
                format!("превышен лимит живых объектов {MAX_LIVE_OBJECTS}"),
            ));
        }
        if options.position.is_some_and(|p| !p.is_finite())
            || [options.rotation_deg, options.scale]
                .into_iter()
                .flatten()
                .any(|value| !value.is_finite())
        {
            return Err(SceneError::new(
                source,
                Some(root_id),
                "transform spawn-объекта должен содержать конечные числа",
            ));
        }
        if let Some(parent) = options.parent {
            if !self.is_alive(parent) {
                return Err(SceneError::new(
                    source,
                    Some(root_id),
                    "родитель spawn-объекта не существует",
                ));
            }
            let root = &template.objects[template.root];
            let dynamic = root
                .rigid_body
                .as_ref()
                .is_some_and(|body| matches!(body.kind, RigidBodyKind::Dynamic));
            if dynamic || root.character_controller.is_some() {
                return Err(SceneError::new(
                    source,
                    Some(root_id),
                    "dynamic rigid_body и character_controller spawn-объекта допускаются только без родителя",
                ));
            }
            if root.is_static && self.is_static(parent) == Some(false) {
                return Err(SceneError::new(
                    source,
                    Some(root_id),
                    "родитель статического spawn-объекта должен быть статическим",
                ));
            }
        }
        crate::animation::validate_pose_parent(
            source,
            root_id,
            template.objects[template.root].animator.as_ref(),
            options.parent.and_then(|handle| self.animator(handle)),
        )?;
        let ids = spawned_ids(root_id, template);
        if let Some(id) = ids.iter().find(|id| id.len() > MAX_EXPANDED_ID_BYTES) {
            return Err(SceneError::new(
                source,
                Some(id.as_str()),
                format!("раскрытый id длиннее {MAX_EXPANDED_ID_BYTES} байт"),
            ));
        }
        {
            let mut seen = HashSet::with_capacity(ids.len());
            for id in &ids {
                if self.indices_by_id.contains_key(id) || !seen.insert(id.as_str()) {
                    return Err(SceneError::new(
                        source,
                        Some(id.as_str()),
                        "id объекта уже используется",
                    ));
                }
            }
        }
        Ok(ids)
    }

    /// Добавляет объекты в конец плотных массивов и пересчитывает их матрицы.
    /// Проверки уже пройдены, поэтому метод не возвращает ошибок.
    fn insert_spawned(
        &mut self,
        reserved: &[ObjectHandle],
        template: &PrefabTemplate,
        options: SpawnOptions,
        ids: Vec<String>,
    ) {
        let base = self.objects.len();
        let material_paths: Arc<[VirtualPath]> = template
            .assets()
            .iter()
            .filter(|asset| {
                asset
                    .path
                    .as_str()
                    .to_ascii_lowercase()
                    .ends_with(".rvemat")
            })
            .map(|asset| asset.path.clone())
            .collect::<Vec<_>>()
            .into();
        let spawned_refs = template
            .objects
            .iter()
            .enumerate()
            .map(|(local, object)| {
                let source = if local == template.root {
                    "__template".to_owned()
                } else {
                    format!("__template.{}", object.id)
                };
                (source, ids[local].clone())
            })
            .collect::<HashMap<_, _>>();
        for (local, object) in template.objects.iter().enumerate() {
            let handle = reserved[local];
            self.spawned_material_paths
                .insert(handle, Arc::clone(&material_paths));
            self.prefab_instances
                .insert(handle, reserved[template.instance_roots[local]]);
            let mut scene_object = object.clone();
            scene_object.id = ids[local].clone();
            remap_object_refs(&mut scene_object, |id| spawned_refs.get(id).cloned());
            let parent = match template.parents[local] {
                Some(parent) => Some(reserved[parent]),
                None => options.parent,
            };
            let is_root = local == template.root;
            if is_root && let Some(name) = &options.name {
                scene_object.name = Some(name.clone());
            }
            let mut spawned = world_object(handle, &scene_object, parent);
            if is_root {
                if let Some(position) = options.position {
                    spawned.transform.position = Vec3::from_array(position.to_array());
                    spawned.exact_position = position;
                }
                let transform = &mut spawned.transform;
                transform.rotation_deg = options.rotation_deg.unwrap_or(transform.rotation_deg);
                transform.scale = options.scale.unwrap_or(transform.scale);
            }
            self.objects.push(spawned);
            self.world_matrices.push(Mat4::IDENTITY);
            self.world_rotations.push(Quat::IDENTITY);
            self.exact_caches.push(ExactCache::UNKNOWN);
            self.dirty.push(false);
            self.last_valid_local_lights
                .push(LastValidLocalLights::default());
            self.indices_by_id.insert(ids[local].clone(), handle);
            self.slots.borrow_mut().set_live(handle, base + local);
        }
        for &local in &template.order {
            self.topological_order.push(base + local);
        }
        for &local in &template.order {
            let index = base + local;
            let parent = self.parent_index(index);
            self.update_world_transform(index, parent);
        }
    }

    /// Живые объекты поддеревьев `roots`, включая сами корни, в порядке «родитель раньше потомка».
    /// Хендлы, которые не живы, пропускаются. Один проход по порядку топологии: потомок попадает
    /// в результат, если его родитель уже отмечен.
    pub fn subtree(&self, roots: &[ObjectHandle]) -> Vec<ObjectHandle> {
        let mut marked = vec![false; self.objects.len()];
        for &handle in roots {
            if let Some(index) = self.dense(handle) {
                marked[index] = true;
            }
        }
        let mut result = Vec::new();
        for &index in &self.topological_order {
            if marked[index]
                || self
                    .parent_index(index)
                    .is_some_and(|parent| marked[parent])
            {
                marked[index] = true;
                result.push(self.objects[index].handle);
            }
        }
        result
    }

    /// Удаляет поддеревья хендлов. Возвращает удалённые хендлы: дети раньше родителей. Соединения
    /// оставшихся объектов с удалёнными снимаются.
    ///
    /// Отказывает, если хендл не жив или в поддереве находится активная камера; при отказе
    /// мир не меняется. Плотные массивы уплотняются за один проход.
    pub fn despawn_many(
        &mut self,
        handles: &[ObjectHandle],
    ) -> Result<Vec<ObjectHandle>, SceneError> {
        self.remove_subtrees(handles, true)
    }

    /// Удаляет поддеревья; `guard_camera` отказывает, если в них активная камера. Замена сцены
    /// снимает проверку, потому что сама назначает новую активную камеру после вставки.
    fn remove_subtrees(
        &mut self,
        handles: &[ObjectHandle],
        guard_camera: bool,
    ) -> Result<Vec<ObjectHandle>, SceneError> {
        let mut removed = vec![false; self.objects.len()];
        for &handle in handles {
            removed[self.live_index_or_error(handle)?] = true;
        }
        for &index in &self.topological_order {
            if let Some(parent) = self.parent_index(index)
                && removed[parent]
            {
                removed[index] = true;
            }
        }
        for (object, &gone) in self.objects.iter().zip(&removed) {
            if guard_camera && gone && object.handle == self.active_camera {
                return Err(SceneError::new(
                    &self.source_label,
                    Some(&object.id),
                    "активную камеру нельзя удалить",
                ));
            }
        }

        let removed_handles = self
            .topological_order
            .iter()
            .rev()
            .filter(|&&index| removed[index])
            .map(|&index| self.objects[index].handle)
            .collect::<Vec<_>>();
        for handle in &removed_handles {
            self.spawned_material_paths.remove(handle);
            self.prefab_instances.remove(handle);
        }
        let mut new_index = vec![usize::MAX; removed.len()];
        let mut kept = 0;
        {
            let mut slots = self.slots.borrow_mut();
            for (index, object) in self.objects.iter().enumerate() {
                if removed[index] {
                    slots.vacate(object.handle.index);
                } else {
                    slots.set_live(object.handle, kept);
                    new_index[index] = kept;
                    kept += 1;
                }
            }
        }
        for (object, &gone) in self.objects.iter().zip(&removed) {
            if !gone {
                continue;
            }
            self.indices_by_id.remove(&object.id);
            self.invalid_basis_reported.remove(&object.handle);
            self.invalid_probe_reported.remove(&object.handle);
            for camera in [false, true] {
                self.out_of_range_reported.remove(&(object.handle, camera));
            }
            if object.directional_light.is_some() {
                self.last_valid_light = LightState::default();
            }
            if object.environment.is_some() {
                self.last_valid_environment = None;
            }
        }
        retain_unmarked(&mut self.objects, &removed);
        for object in &mut self.objects {
            let orphaned = object
                .joint
                .as_ref()
                .and_then(|joint| joint.connected.as_ref())
                .is_some_and(|id| !self.indices_by_id.contains_key(id));
            if orphaned {
                object.joint = None;
            }
        }
        retain_unmarked(&mut self.world_matrices, &removed);
        retain_unmarked(&mut self.world_rotations, &removed);
        retain_unmarked(&mut self.exact_caches, &removed);
        retain_unmarked(&mut self.dirty, &removed);
        self.any_dirty = self.dirty.contains(&true);
        retain_unmarked(&mut self.last_valid_local_lights, &removed);
        let order = self
            .topological_order
            .iter()
            .filter(|&&index| !removed[index])
            .map(|&index| new_index[index])
            .collect();
        self.topological_order = order;
        Ok(removed_handles)
    }
}

fn external_joint_target<'a>(
    object: &'a WorldObject,
    retained_ids: &HashSet<&str>,
) -> Option<&'a str> {
    object
        .joint
        .as_ref()?
        .connected
        .as_deref()
        .filter(|id| !retained_ids.contains(id))
}

fn external_object_reference<'a>(
    value: &'a ParamValue,
    retained_ids: &HashSet<&str>,
) -> Option<&'a str> {
    match value {
        ParamValue::Object(id) if !id.is_empty() && !retained_ids.contains(id.as_str()) => Some(id),
        ParamValue::Array(values) => values
            .iter()
            .find_map(|value| external_object_reference(value, retained_ids)),
        _ => None,
    }
}

/// Id объектов шаблона после spawn в порядке шаблона: корень — `root_id`, дети — `<корень>.<id>`.
fn spawned_ids(root_id: &str, template: &PrefabTemplate) -> Vec<String> {
    template
        .objects
        .iter()
        .map(|object| {
            if object.id.is_empty() {
                root_id.to_owned()
            } else {
                format!("{root_id}.{}", object.id)
            }
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    static DIRTY_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TRANSFORM_UPDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Считает пересчёты мировой матрицы одного объекта; в обычной сборке ничего не делает.
#[cfg(test)]
fn record_transform_update() {
    TRANSFORM_UPDATES.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
fn record_transform_update() {}

/// Возвращает число пересчётов с прошлого вызова и обнуляет счётчик текущего потока.
#[cfg(test)]
fn take_transform_updates() -> usize {
    TRANSFORM_UPDATES.with(|count| count.replace(0))
}

/// Убирает элементы с отмеченными индексами, сохраняя порядок остальных.
fn retain_unmarked<T>(values: &mut Vec<T>, removed: &[bool]) {
    let mut index = 0;
    values.retain(|_| {
        let keep = !removed[index];
        index += 1;
        keep
    });
}

fn world_object(
    handle: ObjectHandle,
    object: &SceneObject,
    parent: Option<ObjectHandle>,
) -> WorldObject {
    WorldObject {
        handle,
        id: object.id.clone(),
        name: object.display_name().to_owned(),
        parent,
        active: object.active,
        keep_on_load: object.keep_on_load,
        tag: object.tag.clone(),
        layer: object.layer,
        is_static: object.is_static,
        transform: object.transform.into(),
        exact_position: object.transform.position,
        mesh_renderer: object.mesh_renderer.clone(),
        terrain: object.terrain.clone(),
        lod_group: object.lod_group.clone(),
        camera: object.camera.clone(),
        camera_settings: object.camera.as_ref().map(|camera| {
            let mut settings = CameraSettings::default();
            if let Some(far) = camera.far.filter(|&far| far > settings.projection.near) {
                settings.projection.far = far;
            }
            settings
        }),
        post_process: object
            .camera
            .as_ref()
            .map(|_| PostProcessSettings::default()),
        directional_light: object.directional_light,
        point_light: object.point_light,
        spot_light: object.spot_light,
        projector: object.projector.clone(),
        environment: object.environment.clone(),
        collider: object.collider.clone(),
        rigid_body: object.rigid_body,
        joint: object.joint.clone(),
        character_controller: object.character_controller,
        player_controller: object.player_controller.clone(),
        npc_controller: object.npc_controller.clone(),
        vision: object.vision,
        hearing: object.hearing,
        audio_source: object.audio_source.clone(),
        audio_zone: object.audio_zone.clone(),
        acoustic_shape: object.acoustic_shape.clone(),
        acoustic_probes: object.acoustic_probes,
        animator: object.animator.clone(),
        particle_emitter: object.particle_emitter.clone(),
        volumetric_fog: object.volumetric_fog,
        reflection_probe: object.reflection_probe,
        decal: object.decal.clone(),
        network_identity: object.network_identity,
        network_transform: object.network_transform,
        ui_canvas: object.ui_canvas.clone(),
        spline: object.spline.clone(),
        spline_mesh: object.spline_mesh.clone(),
        trail_renderer: object.trail_renderer.clone(),
        lite_scripts: object.lite_scripts.clone(),
        heavy_scripts: object.heavy_scripts.clone(),
        mesh_visible: true,
        light_enabled: true,
        particles_playing: true,
        mesh_material_path: None,
        mesh_material_revision: 0,
        trail: TrailState::default(),
    }
}

pub(crate) fn calculate_world_matrices(
    transforms: &[LocalTransform],
    parents: &[Option<usize>],
    object_ids: &[&str],
    source: &str,
) -> Result<(Vec<Mat4>, Vec<usize>), SceneError> {
    let order = topological_order(parents, object_ids, source)?;
    let mut world_matrices = vec![Mat4::IDENTITY; transforms.len()];
    for &index in &order {
        world_matrices[index] =
            compose_world_matrix(transforms[index].matrix(), parents[index], &world_matrices);
    }
    Ok((world_matrices, order))
}

fn calculate_world_rotations(
    transforms: &[LocalTransform],
    parents: &[Option<usize>],
    order: &[usize],
) -> Vec<Quat> {
    let mut world_rotations = vec![Quat::IDENTITY; transforms.len()];
    for &index in order {
        let local = rotation_quat(transforms[index]);
        world_rotations[index] = match parents[index] {
            Some(parent) => (world_rotations[parent] * local).normalize(),
            None => local,
        };
    }
    world_rotations
}

/// Точные положения объектов в том же порядке, что и [`calculate_world_matrices`].
pub(crate) fn calculate_exact_caches(
    poses: impl IntoIterator<Item = (LocalTransform, ScenePosition)>,
    parents: &[Option<usize>],
    order: &[usize],
) -> Vec<ExactCache> {
    let poses = poses.into_iter().collect::<Vec<_>>();
    let mut caches = vec![ExactCache::UNKNOWN; poses.len()];
    for &index in order {
        let (transform, position) = poses[index];
        ExactCache::update(
            &mut caches,
            index,
            parents[index],
            position,
            transform.rotation_deg,
            transform.scale,
        );
    }
    caches
}

fn rotation_quat(transform: LocalTransform) -> Quat {
    let rotation = transform.rotation_deg * (std::f32::consts::PI / 180.0);
    Quat::from_euler(EulerRot::YXZ, rotation.y, rotation.x, rotation.z).normalize()
}

pub(crate) fn topological_order(
    parents: &[Option<usize>],
    object_ids: &[&str],
    source: &str,
) -> Result<Vec<usize>, SceneError> {
    let mut children = vec![Vec::new(); parents.len()];
    let mut queue = VecDeque::new();
    for (index, parent) in parents.iter().enumerate() {
        if let Some(parent) = parent {
            children[*parent].push(index);
        } else {
            queue.push_back(index);
        }
    }
    let mut result = Vec::with_capacity(parents.len());
    let mut visited = vec![false; parents.len()];
    while let Some(index) = queue.pop_front() {
        result.push(index);
        visited[index] = true;
        queue.extend(children[index].iter().copied());
    }
    if result.len() != parents.len() {
        let object_id = visited
            .iter()
            .position(|was_visited| !was_visited)
            .and_then(|index| object_ids.get(index).copied());
        return Err(SceneError::new(
            source,
            object_id,
            "обнаружен цикл в иерархии parent",
        ));
    }
    Ok(result)
}

fn compose_world_matrix(local: Mat4, parent: Option<usize>, world_matrices: &[Mat4]) -> Mat4 {
    match parent {
        Some(parent) => world_matrices[parent] * local,
        None => local,
    }
}

fn light_state(settings: DirectionalLightComponent, direction: [f32; 3]) -> LightState {
    LightState {
        direction,
        color: settings.color,
        ambient: settings.ambient,
        shadow: settings.shadows.then_some(ShadowSettings {
            distance: settings.shadow_distance,
            cascades: settings.shadow_cascades,
        }),
    }
}

fn local_light_position_from_matrix(matrix: Mat4) -> Option<[f32; 3]> {
    if !matrix.is_finite() {
        return None;
    }
    let position = matrix.w_axis.truncate();
    position.is_finite().then(|| position.to_array())
}

#[cfg(test)]
mod spawn_tests;

#[cfg(test)]
mod component_tests;
#[cfg(test)]
mod dirty_tests;
#[cfg(test)]
mod exact_tests;
#[cfg(test)]
mod hierarchy_tests;
#[cfg(test)]
mod scene_replace_tests;

#[cfg(test)]
mod tests {
    use super::{LocalTransform, ObjectHandle, World, document_handle};
    use crate::{SceneDocument, light::ShadowSettings};
    use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};

    const CAMERA_SCENE: &str = r#"
[[objects]]
id = "camera"
[objects.camera]

"#;

    fn parse(input: &str) -> SceneDocument {
        SceneDocument::parse("world-test.rvescene", input).unwrap()
    }

    #[test]
    fn local_rotation_uses_unity_yxz_euler_order_and_keeps_degrees() {
        let axis_cases = [
            (
                Vec3::new(90.0, 0.0, 0.0),
                Quat::from_rotation_x(90.0_f32.to_radians()),
            ),
            (
                Vec3::new(0.0, 90.0, 0.0),
                Quat::from_rotation_y(90.0_f32.to_radians()),
            ),
            (
                Vec3::new(0.0, 0.0, 90.0),
                Quat::from_rotation_z(90.0_f32.to_radians()),
            ),
        ];
        for (rotation_deg, expected) in axis_cases {
            let transform = LocalTransform {
                rotation_deg,
                ..LocalTransform::default()
            };
            assert!(
                transform
                    .matrix()
                    .abs_diff_eq(Mat4::from_quat(expected), 1e-6)
            );
        }
        let angles = Vec3::new(31.0, -47.0, 19.0);
        let actual = LocalTransform {
            rotation_deg: angles,
            ..LocalTransform::default()
        }
        .matrix();
        let radians = angles * (std::f32::consts::PI / 180.0);
        let expected = Mat4::from_quat(
            Quat::from_rotation_y(radians.y)
                * Quat::from_rotation_x(radians.x)
                * Quat::from_rotation_z(radians.z),
        );
        assert!(actual.abs_diff_eq(expected, 1e-6));
    }

    #[test]
    fn world_composes_a_camera_under_a_translated_rotated_parent() {
        let input = r#"
[[objects]]
id="camera"
parent="rig"
[objects.transform]
position=[0.0,0.0,2.0]
[objects.camera]

[[objects]]
id="rig"
[objects.transform]
position=[1.0,2.0,3.0]
rotation=[0.0,90.0,0.0]
"#;
        let mut world = World::from_document(&parse(input)).unwrap();
        let (frame, warnings) = world.build_frame();
        assert!(warnings.is_empty());
        assert!(
            frame
                .camera
                .position
                .abs_diff_eq(Vec3::new(3.0, 2.0, 3.0), 1e-5)
        );
        let distance = Vec3::new(3.0, 2.0, 3.0).length();
        assert!(
            frame
                .camera
                .target
                .abs_diff_eq(Vec3::new(3.0 - distance, 2.0, 3.0), 1e-5)
        );
        assert!(frame.camera.up.abs_diff_eq(Vec3::Y, 1e-5));
    }

    #[test]
    fn portrait_projection_keeps_the_fov_on_the_narrow_side() {
        let world = World::from_document(&parse(CAMERA_SCENE)).unwrap();
        let (frame, _) = world.clone().build_frame();
        let projection = frame.camera.view_projection(720, 1280);
        assert!(projection.is_finite());
        assert!(projection.x_axis.x > projection.y_axis.y);
        let expected_narrow = 1.0 / (30.0_f32.to_radians().tan());
        assert!((projection.x_axis.x - expected_narrow).abs() < 1e-5);
    }

    #[test]
    fn absent_light_uses_unlit_defaults_and_present_light_builds_direction_and_shadow() {
        let mut world = World::from_document(&parse(CAMERA_SCENE)).unwrap();
        let (frame, _) = world.build_frame();
        assert_eq!(frame.light.color, [0.0; 3]);
        assert_eq!(frame.light.direction, [0.0, -1.0, 0.0]);
        assert!(Vec3::from_array(frame.light.direction).is_finite());
        assert!(Vec3::from_array(frame.light.direction).length() > 0.0);
        assert_eq!(frame.light.ambient, [1.0; 3]);
        assert_eq!(frame.light.shadow, None);

        let scene = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"sun\"\n[objects.transform]\nrotation=[0.0,90.0,0.0]\n[objects.directional_light]\nshadows=true\nshadow_distance=50.0\nshadow_cascades=2\n"
        );
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let (frame, _) = world.build_frame();
        assert!(Vec3::from_array(frame.light.direction).abs_diff_eq(Vec3::NEG_X, 1e-5));
        assert_eq!(
            frame.light.shadow,
            Some(ShadowSettings {
                distance: 50.0,
                cascades: 2,
            })
        );
    }

    #[test]
    fn environment_uses_owner_world_rotation_and_directional_light_sun_direction() {
        let scene = r#"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="rig"
[objects.transform]
rotation=[0.0, 30.0, 0.0]
[[objects]]
id="environment"
parent="rig"
[objects.transform]
rotation=[0.0, 45.0, 0.0]
[objects.environment]
[objects.environment.procedural]
zenith_color=[0.2, 0.3, 0.5]
horizon_color=[0.8, 0.7, 0.5]
ground_color=[0.1, 0.1, 0.1]
sun_size_deg=3.0
sun_intensity=2.0
[[objects]]
id="sun"
parent="rig"
[objects.directional_light]
"#;
        let mut world = World::from_document(&parse(scene)).unwrap();
        let frame = world.build_frame().0;
        let environment = frame.environment.unwrap();
        let expected = Quat::from_rotation_y(75.0_f32.to_radians());
        let actual_rotation = Mat3::from_cols_array_2d(&environment.rotation);
        assert!(actual_rotation.abs_diff_eq(Mat3::from_quat(expected), 1e-5));
        let expected_sun = Quat::from_rotation_y(30.0_f32.to_radians()) * Vec3::Z;
        assert!(
            Vec3::from_array(environment.sun_direction.unwrap()).abs_diff_eq(expected_sun, 1e-5)
        );
    }

    #[test]
    fn zero_scale_mesh_is_allowed_and_keeps_document_order_handles() {
        let scene = format!(
            "[[assets]]\npath=\"/m.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"mesh\"\n[objects.transform]\nscale=[0.0,0.0,0.0]\n[objects.mesh_renderer]\nmodel=\"/m.fbx\"\n"
        );
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let (frame, _) = world.build_frame();
        assert_eq!(world.objects()[0].handle, document_handle(0));
        assert_eq!(world.objects()[1].handle, document_handle(1));
        assert_eq!(frame.meshes.len(), 1);
        assert_eq!(frame.meshes[0].object.index(), 1);
        assert_eq!(frame.meshes[0].model, Mat4::from_scale(Vec3::ZERO));
    }

    #[test]
    fn embedded_lod_uses_hysteresis_and_defers_to_manual_groups() {
        let (world, mesh, sphere) = screen_lod_world("");
        let mut selector = crate::LodSelector::default();
        let eye = Vec3::splat(100.);
        assert_eq!(
            selector.select_embedded(&world, mesh, Some(sphere), eye, 1., &[0.9]),
            0
        );
        let scene = format!(
            "[[assets]]\npath=\"/base.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"base\"\n[objects.mesh_renderer]\nmodel=\"/base.fbx\"\n"
        );
        let world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("base").unwrap();
        let size = world.lod_screen_size(mesh, sphere, eye, 1.).unwrap();
        assert_eq!(
            selector.select_embedded(&world, mesh, None, eye, 1., &[0.9]),
            0
        );
        assert_eq!(
            selector.select_embedded(&world, mesh, Some(sphere), eye, 1., &[size * 1.1]),
            1
        );
        selector.finish_frame();
        assert_eq!(
            selector.select_embedded(&world, mesh, Some(sphere), eye, 1., &[size * 0.95]),
            1
        );
        assert_eq!(
            selector.select_embedded(&world, mesh, Some(sphere), eye, 1., &[size * 0.8]),
            0
        );
    }

    #[test]
    fn lod_level_uses_parented_world_origin_and_unconfigured_objects_use_level_zero() {
        let scene = format!(
            "[[assets]]\npath=\"/base.fbx\"\n[[assets]]\npath=\"/lod.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"root\"\n[objects.transform]\nposition=[10.0,0.0,0.0]\n[[objects]]\nid=\"mesh\"\nparent=\"root\"\n[objects.transform]\nposition=[0.0,0.0,5.0]\n[objects.mesh_renderer]\nmodel=\"/base.fbx\"\n[objects.lod_group]\n[[objects.lod_group.levels]]\nmodel=\"/lod.fbx\"\ndistance=11.0\n"
        );
        let world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("mesh").unwrap();
        let camera = world.handle("camera").unwrap();
        let fov = crate::LOD_REFERENCE_FOV;
        let mut selector = crate::LodSelector::default();
        assert_eq!(
            selector.select(&world, mesh, None, Vec3::ZERO, fov),
            Some(1)
        );
        let mut selector = crate::LodSelector::default();
        assert_eq!(
            selector.select(&world, mesh, None, Vec3::new(10.0, 0.0, 4.0), fov),
            Some(0)
        );
        assert_eq!(
            selector.select(&world, camera, None, Vec3::ZERO, fov),
            Some(0)
        );
    }

    #[test]
    fn lod_distance_accounts_for_world_scale_and_field_of_view() {
        let scene = format!(
            "[[assets]]\npath=\"/base.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"root\"\n[objects.transform]\nscale=[2.0,2.0,2.0]\n[[objects]]\nid=\"mesh\"\nparent=\"root\"\n[objects.transform]\nposition=[0.0,0.0,5.0]\nscale=[1.0,2.0,1.0]\n[objects.mesh_renderer]\nmodel=\"/base.fbx\"\n"
        );
        let world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("mesh").unwrap();
        let fov = crate::LOD_REFERENCE_FOV;
        // Позиция (0,0,10), наибольший мировой масштаб 4: метрика 40 / 4.
        let eye = Vec3::new(0.0, 0.0, 50.0);
        assert!((world.lod_distance(mesh, eye, fov).unwrap() - 10.0).abs() < 1e-4);
        // Узкий угол обзора увеличивает объект на экране и уменьшает метрику.
        let narrow = 2.0 * ((0.5 * fov).tan() * 0.5).atan();
        assert!((world.lod_distance(mesh, eye, narrow).unwrap() - 5.0).abs() < 1e-4);
        // Некорректный угол не учитывается.
        assert!((world.lod_distance(mesh, eye, 0.0).unwrap() - 10.0).abs() < 1e-4);
    }

    #[test]
    fn lod_selector_keeps_coarse_level_inside_hysteresis_and_forgets_unselected_objects() {
        let scene = format!(
            "[[assets]]\npath=\"/base.fbx\"\n[[assets]]\npath=\"/lod.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/base.fbx\"\n[objects.lod_group]\n[[objects.lod_group.levels]]\nmodel=\"/lod.fbx\"\ndistance=10.0\n"
        );
        let world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("mesh").unwrap();
        let fov = crate::LOD_REFERENCE_FOV;
        let at = |distance: f32| Vec3::new(0.0, 0.0, distance);
        let mut selector = crate::LodSelector::default();
        assert_eq!(selector.select(&world, mesh, None, at(10.5), fov), Some(1));
        selector.finish_frame();
        assert_eq!(selector.select(&world, mesh, None, at(9.5), fov), Some(1));
        selector.finish_frame();
        assert_eq!(selector.select(&world, mesh, None, at(8.5), fov), Some(0));
        selector.finish_frame();
        assert_eq!(selector.select(&world, mesh, None, at(10.5), fov), Some(1));
        selector.finish_frame();
        // Кадр без выбора объекта сбрасывает его историю.
        selector.finish_frame();
        assert_eq!(selector.select(&world, mesh, None, at(9.5), fov), Some(0));
    }

    /// Объект со сферой, смещённой от pivot, в точке (10, 0, 0) с масштабом 2 и `lod_group`.
    fn screen_lod_world(cull: &str) -> (World, ObjectHandle, crate::LodSphere) {
        let scene = format!(
            "[[assets]]\npath=\"/base.fbx\"\n[[assets]]\npath=\"/lod.fbx\"\n{CAMERA_SCENE}\n[[objects]]\nid=\"mesh\"\n[objects.transform]\nposition=[10.0,0.0,0.0]\nscale=[2.0,1.0,1.0]\n[objects.mesh_renderer]\nmodel=\"/base.fbx\"\n[objects.lod_group]\nmode=\"screen_size\"\n{cull}\n[[objects.lod_group.levels]]\nmodel=\"/lod.fbx\"\nscreen_size=0.5\n"
        );
        let world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("mesh").unwrap();
        // Радиус 0.5, центр (5, 0, 0): в мире радиус 1 и центр (20, 0, 0).
        let sphere = crate::LodSphere::from_bounds([4.5, 0.0, 0.0], [5.5, 0.0, 0.0]);
        (world, mesh, sphere)
    }

    #[test]
    fn lod_screen_size_uses_world_sphere_center_scale_and_field_of_view() {
        let (world, mesh, sphere) = screen_lod_world("");
        // tan(fov / 2) = 1.
        let fov = std::f32::consts::FRAC_PI_2;
        let size = |z: f32, fov: f32| {
            world
                .lod_screen_size(mesh, sphere, Vec3::new(20.0, 0.0, z), fov)
                .unwrap()
        };
        assert!((size(10.0, fov) - 0.1).abs() < 1e-5);
        // Вдвое меньший тангенс половины угла увеличивает объект вдвое.
        assert!((size(10.0, 2.0 * 0.5_f32.atan()) - 0.2).abs() < 1e-5);
        assert!((size(10.0, f32::NAN) - size(10.0, crate::LOD_REFERENCE_FOV)).abs() < 1e-5);
        assert_eq!(size(0.5, fov), f32::INFINITY);
    }

    #[test]
    fn screen_size_selector_ignores_pivot_and_applies_hysteresis_and_cull() {
        let (world, mesh, sphere) = screen_lod_world("cull_screen_size=0.1");
        let fov = std::f32::consts::FRAC_PI_2;
        let mut selector = crate::LodSelector::default();
        let mut select = |z: f32| {
            let level = selector.select(&world, mesh, Some(sphere), Vec3::new(20.0, 0.0, z), fov);
            selector.finish_frame();
            level
        };
        // Размер равен 1 / z.
        assert_eq!(select(0.0), Some(0));
        assert_eq!(select(1.9), Some(0));
        assert_eq!(select(2.1), Some(1));
        assert_eq!(select(1.9), Some(1));
        assert_eq!(select(1.8), Some(0));
        assert_eq!(select(10.5), None);
        assert_eq!(select(9.5), None);
        assert_eq!(select(9.0), Some(1));
    }

    #[test]
    fn screen_size_selector_uses_level_zero_until_bounds_are_known() {
        let (world, mesh, sphere) = screen_lod_world("cull_screen_size=0.1");
        let far = Vec3::new(20.0, 0.0, 100.0);
        let mut selector = crate::LodSelector::default();
        assert_eq!(selector.select(&world, mesh, None, far, 1.0), Some(0));
        selector.finish_frame();
        assert_eq!(selector.select(&world, mesh, Some(sphere), far, 1.0), None);
    }

    #[test]
    fn zero_scale_camera_or_light_basis_is_rejected_during_load() {
        let camera = r#"
[[objects]]
id="camera"
parent="rig"
[objects.camera]

[[objects]]
id="rig"
[objects.transform]
scale=[0.0,0.0,0.0]
"#;
        let error = SceneDocument::parse("zero-camera.rvescene", camera).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("camera"));

        let light = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"sun\"\nparent=\"rig\"\n[objects.directional_light]\n[[objects]]\nid=\"rig\"\n[objects.transform]\nscale=[0.0,0.0,0.0]\n"
        );
        let error = SceneDocument::parse("zero-light.rvescene", &light).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("sun"));
    }

    #[test]
    fn local_transform_setter_preserves_rotation_degrees() {
        let mut world = World::from_document(&parse(CAMERA_SCENE)).unwrap();
        let handle = world.handle("camera").unwrap();
        let transform = LocalTransform {
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation_deg: Vec3::new(12.5, 37.0, -81.0),
            scale: Vec3::ONE,
        };
        world.set_local_transform(handle, transform).unwrap();
        assert_eq!(
            world.local_transform(handle).unwrap().rotation_deg,
            transform.rotation_deg
        );
        assert_eq!(
            world.object(handle).unwrap().transform.position,
            transform.position
        );
    }

    #[test]
    fn set_root_pose_preserves_scale_and_updates_child_matrices() {
        let input = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"child\"\nparent=\"camera\"\n\
             [objects.transform]\nposition=[1.0,2.0,3.0]\nrotation=[10.0,20.0,30.0]\n"
        );
        let mut world = World::from_document(&parse(&input)).unwrap();
        let root = world.handle("camera").unwrap();
        let child = world.handle("child").unwrap();
        let scale = Vec3::new(-2.0, 3.0, 0.5);
        world
            .set_local_transform(
                root,
                LocalTransform {
                    scale,
                    ..LocalTransform::default()
                },
            )
            .unwrap();
        world.recalculate_world_matrices();

        let position = Vec3::new(4.0, -3.0, 7.0);
        let rotation = Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.2);
        world.set_root_pose(root, position, rotation).unwrap();

        let root_transform = *world.local_transform(root).unwrap();
        assert_eq!(root_transform.scale, scale);
        assert!(root_transform.position.abs_diff_eq(position, 1e-6));
        assert!(
            world
                .world_rotation(root)
                .unwrap()
                .abs_diff_eq(rotation, 1e-5)
        );
        let expected_child =
            root_transform.matrix() * world.local_transform(child).unwrap().matrix();
        assert!(
            world
                .world_matrix(child)
                .unwrap()
                .abs_diff_eq(expected_child, 1e-5)
        );
    }

    #[test]
    fn set_root_pose_rejects_non_root_objects() {
        let input = format!("{CAMERA_SCENE}\n[[objects]]\nid=\"child\"\nparent=\"camera\"\n");
        let mut world = World::from_document(&parse(&input)).unwrap();
        let child = world.handle("child").unwrap();
        let error = world
            .set_root_pose(child, Vec3::ONE, Quat::IDENTITY)
            .unwrap_err();
        assert!(error.message.contains("только для корневого"));
    }

    #[test]
    fn world_rotation_cache_is_valid_for_zero_scale_objects() {
        let input = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"collapsed\"\n\
             [objects.transform]\nscale=[0.0,0.0,0.0]\nrotation=[15.0,25.0,35.0]\n"
        );
        let world = World::from_document(&parse(&input)).unwrap();
        let collapsed = world.handle("collapsed").unwrap();
        let rotation = world.world_rotation(collapsed).unwrap();
        assert!(rotation.is_finite());
        assert!(rotation.abs_diff_eq(
            Quat::from_euler(
                EulerRot::YXZ,
                25.0_f32.to_radians(),
                15.0_f32.to_radians(),
                35.0_f32.to_radians(),
            ),
            1e-5
        ));
    }

    #[test]
    fn camera_far_overrides_asset_until_a_runtime_edit() {
        let scene = "[[objects]]\nid='cam'\n[objects.camera]\nfar=75.0";
        let doc = SceneDocument::parse("scene", scene).unwrap();
        let mut world = World::from_document(&doc).unwrap();
        let cam = world.active_camera();
        assert_eq!(world.build_frame().0.camera.far, 75.0);
        let mut asset = crate::CameraSettings::default();
        asset.projection.far = 300.0;
        world.set_camera_asset_settings(cam, asset).unwrap();
        assert_eq!(world.build_frame().0.view.projection.far, 75.0);
        asset.projection.near = 80.0;
        assert!(world.set_camera_asset_settings(cam, asset).is_err());
        assert_eq!(world.camera_of(cam).unwrap().far, 75.0);
        world.set_camera_settings(cam, asset).unwrap();
        assert_eq!(world.camera_of(cam).unwrap().far, 300.0);
        for value in ["0.1", "-1.0", "nan", "inf"] {
            assert!(SceneDocument::parse("scene", &scene.replace("75.0", value)).is_err());
        }
    }

    #[test]
    fn explicit_active_camera_drives_the_frame_and_camera_settings_are_per_camera() {
        let document = SceneDocument::parse(
            "cameras.rvescene",
            r#"
[[objects]]
id="main"
[objects.transform]
position=[1.0,0.0,0.0]
[objects.camera]
active=true

[[objects]]
id="second"
[objects.transform]
position=[2.0,0.0,0.0]
[objects.camera]

"#,
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let main = world.handle("main").unwrap();
        let main_settings =
            crate::CameraSettings::parse("main.camerasettings", "[color]\nexposure_ev = 2.0\n")
                .unwrap();
        let main_post = crate::post_process::resolve_post_process(&main_settings, None);
        world.set_post_process(main, main_post).unwrap();
        world.set_camera_settings(main, main_settings).unwrap();
        assert_eq!(world.build_frame().0.camera.position.x, 1.0);
        assert_eq!(world.build_frame().0.post_process.exposure.ev, 2.0);
        let second = world.handle("second").unwrap();
        assert_eq!(world.camera_of(second).unwrap().position.x, 2.0);
        assert!(world.camera_settings(second).is_some());
        world.set_active_camera(second).unwrap();
        let (frame, _) = world.build_frame();
        assert_eq!(frame.camera.position.x, 2.0);
        assert_eq!(frame.view, crate::CameraSettings::default());
        let mut moved = *world.local_transform(second).unwrap();
        moved.position.x = 5.0;
        world.set_local_transform(second, moved).unwrap();
        assert_eq!(world.build_frame().0.camera.position.x, 5.0);
        assert_eq!(world.camera_of(second).unwrap().position.x, 5.0);
        assert_eq!(world.active_camera(), second);
    }

    #[test]
    fn dynamic_invalid_basis_keeps_last_valid_camera_and_warns_once_per_object() {
        let mut world = World::from_document(&parse(CAMERA_SCENE)).unwrap();
        let handle = world.handle("camera").unwrap();
        let previous = world.build_frame().0.camera;
        world
            .set_local_transform(
                handle,
                LocalTransform {
                    scale: Vec3::new(1.0, 0.0, 1.0),
                    ..LocalTransform::default()
                },
            )
            .unwrap();
        let (first, warnings) = world.build_frame();
        assert_eq!(first.camera, previous);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].object_id, "camera");
        assert!(warnings[0].message.contains("камеры"));
        let (second, warnings) = world.build_frame();
        assert_eq!(second.camera, previous);
        assert!(warnings.is_empty());
    }

    #[test]
    fn demo_scene_ships_three_disabled_screen_shaders_on_its_camera() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/demo-game/Assets/scenes/main.rvescene"
        ))
        .expect("сцена демо");
        let document = SceneDocument::parse("scenes/main.rvescene", &source).unwrap();
        let camera = document
            .objects
            .iter()
            .find(|object| object.id == "camera")
            .and_then(|object| object.camera.as_ref())
            .expect("камера демо");
        let paths: Vec<&str> = camera
            .screen_shaders
            .iter()
            .map(|shader| shader.shader.as_str())
            .collect();
        assert_eq!(
            paths,
            ["fx/color_isolate.glsl", "fx/vhs.glsl", "fx/crt.glsl"]
        );
        assert!(
            camera.screen_shaders.iter().all(|shader| !shader.enabled),
            "демо выглядит как прежде"
        );
    }

    #[test]
    fn screen_shaders_are_per_camera_and_only_slots_change() {
        let document = SceneDocument::parse(
            "screens.rvescene",
            r#"
[[assets]]
path="/fx/vhs.glsl"
[[objects]]
id="main"
[objects.camera]
active=true
[[objects.camera.screen_shaders]]
shader="/fx/vhs.glsl"
stage="after_post"
params=[0.5]
[[objects]]
id="mesh"
"#,
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let main = world.handle("main").unwrap();
        let mesh = world.handle("mesh").unwrap();
        assert_eq!(world.screen_shaders(mesh), None);
        assert_eq!(world.screen_shaders(main).unwrap().len(), 1);
        assert_eq!(world.build_frame().0.screen_shaders.len(), 1);

        world
            .set_screen_shader(main, 0, false, &[0.25, 0.75])
            .unwrap();
        let shader = &world.screen_shaders(main).unwrap()[0];
        assert!(!shader.enabled);
        assert_eq!(shader.params, [0.25, 0.75]);
        assert_eq!(shader.shader.as_str(), "fx/vhs.glsl", "путь не меняется");
        assert!(!world.build_frame().0.screen_shaders[0].enabled);

        assert!(world.set_screen_shader(mesh, 0, true, &[]).is_err());
        assert!(world.set_screen_shader(main, 1, true, &[]).is_err());
        assert!(world.set_screen_shader(main, 0, true, &[f32::NAN]).is_err());
        assert!(world.set_screen_shader(main, 0, true, &[0.0; 17]).is_err());
        assert!(
            !world.screen_shaders(main).unwrap()[0].enabled,
            "ошибочные вызовы не меняют состояние"
        );
    }

    #[test]
    fn post_process_copies_are_per_camera_and_only_cameras_accept_them() {
        let document = SceneDocument::parse(
            "post.rvescene",
            r#"
[[objects]]
id="main"
[objects.camera]
active=true
[[objects]]
id="second"
[objects.camera]
[[objects]]
id="mesh"
"#,
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let main = world.handle("main").unwrap();
        let second = world.handle("second").unwrap();
        let mesh = world.handle("mesh").unwrap();
        assert_eq!(
            world.post_process(main),
            Some(&crate::PostProcessSettings::default())
        );
        assert_eq!(world.post_process(mesh), None);

        let mut graded = crate::PostProcessSettings::default();
        graded.bloom.enabled = true;
        graded.bloom.intensity = 2.0;
        world.set_post_process(main, graded.clone()).unwrap();
        assert_eq!(world.post_process(main), Some(&graded));
        assert_eq!(
            world.post_process(second),
            Some(&crate::PostProcessSettings::default()),
            "правка одной камеры не меняет копию другой"
        );
        assert!(world.build_frame().0.post_process.bloom.enabled);

        world.set_active_camera(second).unwrap();
        assert!(!world.build_frame().0.post_process.bloom.enabled);

        let mut invalid = crate::PostProcessSettings::default();
        invalid.bloom.intensity = -1.0;
        assert!(world.set_post_process(second, invalid).is_err());
        assert_eq!(
            world.post_process(second),
            Some(&crate::PostProcessSettings::default())
        );
        assert!(world.set_post_process(mesh, graded).is_err());
    }

    #[test]
    fn switching_to_invalid_camera_keeps_the_last_valid_camera_and_view() {
        let document = SceneDocument::parse(
            "switch.rvescene",
            r#"
[[objects]]
id="first"
[objects.camera]
active=true
[[objects]]
id="second"
[objects.camera]
"#,
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let first = world.handle("first").unwrap();
        let second = world.handle("second").unwrap();
        let settings =
            crate::CameraSettings::parse("first.camerasettings", "[color]\nexposure_ev = 3.0\n")
                .unwrap();
        world.set_camera_settings(first, settings).unwrap();
        let (valid, _) = world.build_frame();
        world
            .set_local_transform(
                second,
                LocalTransform {
                    scale: Vec3::new(1.0, 0.0, 1.0),
                    ..LocalTransform::default()
                },
            )
            .unwrap();
        world.set_active_camera(second).unwrap();
        let (fallback, warnings) = world.build_frame();
        assert_eq!(fallback.camera, valid.camera);
        assert_eq!(fallback.view, settings);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].object_id, "second");
    }

    #[test]
    fn camera_mutators_reject_non_cameras_and_unknown_handles() {
        let scene = format!("{CAMERA_SCENE}\n[[objects]]\nid=\"mesh\"\n");
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let mesh = world.handle("mesh").unwrap();
        let camera = world.handle("camera").unwrap();
        let defaults = crate::CameraSettings::default();
        assert!(world.set_active_camera(mesh).is_err());
        assert!(world.set_camera_settings(mesh, defaults).is_err());
        assert!(
            world
                .set_active_camera(ObjectHandle {
                    index: 99,
                    generation: 0
                })
                .is_err()
        );
        assert!(
            world
                .set_camera_settings(
                    ObjectHandle {
                        index: 99,
                        generation: 0
                    },
                    defaults
                )
                .is_err()
        );
        assert!(
            world
                .set_camera_settings(
                    camera,
                    crate::CameraSettings {
                        render: crate::CameraRenderSettings {
                            render_scale: 0.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                )
                .is_err()
        );
    }

    #[test]
    fn dynamic_invalid_light_keeps_last_valid_state_and_warns_once() {
        let scene =
            format!("{CAMERA_SCENE}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\n");
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let handle = world.handle("sun").unwrap();
        let previous = world.build_frame().0.light;
        world
            .set_local_transform(
                handle,
                LocalTransform {
                    scale: Vec3::new(1.0, 1.0, 0.0),
                    ..LocalTransform::default()
                },
            )
            .unwrap();

        let (first, warnings) = world.build_frame();
        assert_eq!(first.light, previous);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].object_id, "sun");
        assert!(warnings[0].message.contains("света"));

        let (second, warnings) = world.build_frame();
        assert_eq!(second.light, previous);
        assert!(warnings.is_empty());
    }

    #[test]
    fn local_light_world_position_and_spot_direction_follow_full_hierarchy_matrix() {
        let scene = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"rig\"\n[objects.transform]\nposition=[3.0,2.0,-4.0]\nrotation=[15.0,35.0,5.0]\nscale=[-2.0,3.0,0.75]\n[[objects]]\nid=\"lamp\"\nparent=\"rig\"\n[objects.transform]\nposition=[1.0,0.5,-2.0]\nrotation=[20.0,-10.0,30.0]\n[objects.point_light]\nrange=15.0\n[[objects]]\nid=\"spot\"\nparent=\"rig\"\n[objects.transform]\nposition=[-1.0,0.25,2.0]\nrotation=[10.0,25.0,0.0]\n[objects.spot_light]\n"
        );
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let frame = world.build_frame().0;
        let lamp_matrix = world.world_matrix(world.handle("lamp").unwrap()).unwrap();
        let spot_matrix = world.world_matrix(world.handle("spot").unwrap()).unwrap();
        let expected_position = lamp_matrix.w_axis.truncate().to_array();
        let expected_spot_position = spot_matrix.w_axis.truncate().to_array();
        let expected_direction = spot_matrix
            .transform_vector3(Vec3::NEG_Z)
            .normalize()
            .to_array();
        assert_eq!(frame.local_lights.len(), 2);
        assert!(matches!(
            frame.local_lights[0],
            super::LocalLightState::Point { position, range: 15.0, .. }
                if position == expected_position
        ));
        assert!(matches!(
            frame.local_lights[1],
            super::LocalLightState::Spot { position, direction, .. }
                if position == expected_spot_position
                    && Vec3::from_array(direction).abs_diff_eq(Vec3::from_array(expected_direction), 1e-6)
        ));
    }

    #[test]
    fn dynamic_invalid_spot_basis_keeps_last_valid_state_and_warns_once() {
        let scene = format!("{CAMERA_SCENE}\n[[objects]]\nid=\"spot\"\n[objects.spot_light]\n");
        let mut world = World::from_document(&parse(&scene)).unwrap();
        let handle = world.handle("spot").unwrap();
        let previous = world.build_frame().0.local_lights;
        world
            .set_local_transform(
                handle,
                LocalTransform {
                    scale: Vec3::new(1.0, 1.0, 0.0),
                    ..LocalTransform::default()
                },
            )
            .unwrap();
        let (first, warnings) = world.build_frame();
        assert_eq!(first.local_lights, previous);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].object_id, "spot");
        assert!(warnings[0].message.contains("spot"));
        let (second, warnings) = world.build_frame();
        assert_eq!(second.local_lights, previous);
        assert!(warnings.is_empty());
    }

    #[test]
    fn invalid_initial_spot_basis_is_rejected() {
        let scene = format!(
            "{CAMERA_SCENE}\n[[objects]]\nid=\"spot\"\n[objects.transform]\nscale=[1.0,1.0,0.0]\n[objects.spot_light]\n"
        );
        let error = SceneDocument::parse("invalid-spot.rvescene", &scene).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("spot"));
        assert!(error.message.contains("spot_light"));
    }

    #[test]
    fn recalculate_uses_parent_world_before_child_even_when_parent_follows_it() {
        let input = r#"
[[objects]]
id="child"
parent="parent"
[objects.transform]
position=[1.0,0.0,0.0]
[[objects]]
id="camera"
[objects.camera]

[[objects]]
id="parent"
[objects.transform]
position=[0.0,2.0,0.0]
"#;
        let world = World::from_document(&parse(input)).unwrap();
        let matrix = world.world_matrix(world.handle("child").unwrap()).unwrap();
        assert!(
            matrix
                .transform_point3(Vec3::ZERO)
                .abs_diff_eq(Vec3::new(1.0, 2.0, 0.0), 1e-5)
        );
    }

    #[test]
    fn active_camera_cursor_comes_from_the_selected_camera_only() {
        let document = parse(
            r#"
[[objects]]
id = "first"
[objects.camera]
[objects.camera.cursor]
hide_on_start = true

[[objects]]
id = "second"
[objects.camera]
active = true
[objects.camera.cursor]
lock_on_start = true
"#,
        );
        let world = World::from_document(&document).unwrap();
        let cursor = world.active_camera_cursor();
        assert!(!cursor.hide_on_start);
        assert!(cursor.lock_on_start);
    }
}

#[cfg(test)]
mod particle_tests {
    use super::{ObjectHandle, World};
    use crate::SceneDocument;
    use crate::particles::ParticleEmitterComponent;

    const SCENE: &str = r#"
[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "plain"
[objects.transform]
position = [1.0, 0.0, 0.0]

[[objects]]
id = "fx"
[objects.transform]
position = [0.0, 2.0, 0.0]
[objects.particle_emitter]
capacity = 64
rate = 5.0
"#;

    fn handle_of(world: &World, id: &str) -> ObjectHandle {
        world
            .objects()
            .iter()
            .find(|object| object.id == id)
            .map(|object| object.handle)
            .expect("object exists")
    }

    #[test]
    fn world_exposes_emitters_and_frame_lists_only_their_objects() {
        let document = SceneDocument::parse("particles.rvescene", SCENE).unwrap();
        let mut world = World::from_document(&document).unwrap();
        let fx = handle_of(&world, "fx");
        let plain = handle_of(&world, "plain");
        let emitter: &ParticleEmitterComponent = world.particle_emitter(fx).expect("emitter");
        assert_eq!(emitter.capacity, 64);
        assert!(world.particle_emitter(plain).is_none());

        let (frame, _) = world.build_frame();
        assert_eq!(frame.particle_emitters.len(), 1);
        let instance = frame.particle_emitters[0];
        assert_eq!(instance.object, fx);
        let translation = instance.model.w_axis.truncate();
        assert!((translation - glam::Vec3::new(0.0, 2.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn mesh_emitter_replaces_the_object_draw_and_billboard_keeps_it() {
        let scene = |mode: &str| {
            let text = format!(
                "[[assets]]\npath = \"rock.fbx\"\n{SCENE}{mode}\n[objects.mesh_renderer]\nmodel = \"rock.fbx\"\n[objects.mesh_renderer.material]\nwetness = 0.25\n"
            );
            World::from_document(&SceneDocument::parse("particles.rvescene", &text).unwrap())
                .unwrap()
        };
        let mut billboard = scene("");
        let (frame, _) = billboard.build_frame();
        assert_eq!(frame.meshes.len(), 1);
        assert_eq!(frame.particle_emitters[0].mesh, None);

        let mut mesh = scene("render_mode = \"mesh\"");
        let fx = handle_of(&mesh, "fx");
        let (frame, _) = mesh.build_frame();
        assert!(frame.meshes.is_empty());
        let state = frame.particle_emitters[0].mesh.expect("mesh state");
        assert!(state.visible);
        assert_eq!(state.wetness, Some(0.25));

        mesh.set_mesh_visible(fx, false).unwrap();
        let (frame, _) = mesh.build_frame();
        assert!(frame.meshes.is_empty());
        assert!(!frame.particle_emitters[0].mesh.expect("mesh state").visible);
    }
}
