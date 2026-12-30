use engine_terrain::{CHUNK_CELLS, ChunkCoord, Terrain, TerrainChunk, TerrainDesc, TerrainFar};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use engine_scene::{
    CharacterControllerComponent, ColliderComponent, ColliderShape,
    CombineMode as SceneCombineMode, LocalPose, LocalTransform, ObjectHandle,
    PhysicsMaterialSettings, RigidBodyComponent, RigidBodyKind, ScenePosition, World, WorldObject,
};
use glam::{DVec3, EulerRot, Mat3, Quat, Vec3};

use crate::character::{CharacterController, CharacterError};
use crate::hull::Hull;
use crate::world::{
    BodyChange, BodyDesc, BodyHandle, BodyKind, ColliderDesc, PHYSICS_LAYER_COUNT, PhysicsCommand,
    PhysicsWorld, PhysicsWorldError, StepDriver, collider_bounds,
};
use crate::{
    CombineMode, ExactPose, ExactPosition, GeometryError, PendingRegions, PhysicsMaterial, Shape,
    TriMesh, WorldBounds,
};

mod digest;
#[cfg(test)]
mod far_tests;
mod joints;
pub use digest::streamed_terrain_digest;
pub use joints::joint_kind;

pub const MAX_TERRAIN_BODIES: usize = 4096;

const POSE_POSITION_EPSILON_SQUARED: f32 = 1.0e-8;
const POSE_ROTATION_DOT_EPSILON: f32 = 1.0e-5;

#[derive(Clone, Debug, PartialEq)]
pub struct ModelMesh {
    pub positions: Vec<Vec3>,
    pub indices: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelGeometry {
    pub path: String,
    pub meshes: Vec<ModelMesh>,
}

#[derive(Clone, Debug)]
pub struct PhysicsSceneBody {
    pub object: ObjectHandle,
    pub desc: BodyDesc,
    pub character_controller: Option<CharacterController>,
}

#[derive(Clone, Debug)]
pub struct PhysicsSceneDesc {
    pub gravity: Vec3,
    pub fixed_hz: u32,
    pub max_substeps: usize,
    pub bodies: Vec<PhysicsSceneBody>,
    /// Маски слоёв из настроек проекта; по умолчанию все пары слоёв разрешены.
    pub collision_matrix: [u32; PHYSICS_LAYER_COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsSceneBinding {
    pub object: ObjectHandle,
    pub body: BodyHandle,
    pub kind: BodyKind,
    pub character_controller: Option<CharacterController>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PhysicsSceneError {
    Geometry(GeometryError),
    Character(CharacterError),
    PhysicsWorld(PhysicsWorldError),
    MissingObject(ObjectHandle),
    InvalidObjectTransform(ObjectHandle),
    /// Мировая позиция объекта вне диапазона точных координат: тела у него нет.
    OutsideWorld(ObjectHandle),
    DynamicObjectMustBeRoot(ObjectHandle),
    CharacterObjectMustBeRoot(ObjectHandle),
    ConflictingComponents(ObjectHandle),
    MissingModelGeometry(String),
    InvalidModelGeometry(String),
    ModelPathRepeated(String),
    UnresolvedPhysicsMaterial(String),
    MissingTerrain(String),
    TerrainBodyLimit {
        requested: usize,
    },
}

impl fmt::Display for PhysicsSceneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Geometry(error) => error.fmt(formatter),
            Self::Character(error) => error.fmt(formatter),
            Self::PhysicsWorld(error) => error.fmt(formatter),
            Self::MissingObject(handle) => {
                write!(formatter, "unknown scene object {}", handle.index())
            }
            Self::InvalidObjectTransform(handle) => {
                write!(
                    formatter,
                    "scene object {} has a zero or invalid collider scale",
                    handle.index()
                )
            }
            Self::OutsideWorld(handle) => write!(
                formatter,
                "scene object {} is outside the supported world range; its physics body is disabled until it returns",
                handle.index()
            ),
            Self::DynamicObjectMustBeRoot(handle) => write!(
                formatter,
                "dynamic scene object {} must be a root",
                handle.index()
            ),
            Self::CharacterObjectMustBeRoot(handle) => write!(
                formatter,
                "character scene object {} must be a root",
                handle.index()
            ),
            Self::ConflictingComponents(handle) => write!(
                formatter,
                "scene object {} has incompatible physics components",
                handle.index()
            ),
            Self::MissingModelGeometry(path) => {
                write!(formatter, "missing CPU model geometry for {path:?}")
            }
            Self::InvalidModelGeometry(path) => {
                write!(formatter, "invalid CPU model geometry for {path:?}")
            }
            Self::ModelPathRepeated(path) => {
                write!(formatter, "CPU model geometry path {path:?} is repeated")
            }
            Self::MissingTerrain(path) => {
                write!(formatter, "missing CPU terrain geometry for {path:?}")
            }
            Self::TerrainBodyLimit { requested } => write!(
                formatter,
                "terrain requires {requested} chunk bodies; maximum is {MAX_TERRAIN_BODIES}"
            ),
            Self::UnresolvedPhysicsMaterial(path) => {
                write!(formatter, "physics material {path:?} is not loaded")
            }
        }
    }
}

impl std::error::Error for PhysicsSceneError {}

impl From<GeometryError> for PhysicsSceneError {
    fn from(value: GeometryError) -> Self {
        Self::Geometry(value)
    }
}

impl From<CharacterError> for PhysicsSceneError {
    fn from(value: CharacterError) -> Self {
        Self::Character(value)
    }
}

impl From<PhysicsWorldError> for PhysicsSceneError {
    fn from(value: PhysicsWorldError) -> Self {
        Self::PhysicsWorld(value)
    }
}

impl PhysicsSceneDesc {
    pub fn from_world(
        world: &World,
        model_geometry: &[ModelGeometry],
        gravity: Vec3,
        fixed_hz: u32,
        max_substeps: usize,
    ) -> Result<Self, PhysicsSceneError> {
        let models = model_index(model_geometry)?;
        let mut cache = ShapeCache::default();
        let mut bodies = Vec::new();
        for object in world.objects() {
            // Тело неактивного объекта создаётся при активации, а не при загрузке сцены.
            if world.active_in_hierarchy(object.handle) != Some(true) {
                continue;
            }
            match scene_body(world, object, &models, &mut cache) {
                Ok(body) => bodies.extend(body),
                // О таком объекте предупредит `PhysicsSceneSync::new`.
                Err(PhysicsSceneError::OutsideWorld(_)) => {}
                Err(error) => return Err(error),
            }
        }

        Ok(Self {
            gravity,
            fixed_hz,
            max_substeps,
            bodies,
            collision_matrix: [u32::MAX; PHYSICS_LAYER_COUNT],
        })
    }

    /// Builds cached terrain chunks separately from pose-writing bindings.
    /// Retain the cache for activation through `insert_objects`. Streamed terrains start with no
    /// bodies and pending regions for every chunk; add chunks with `insert_terrain_chunks`.
    pub fn build_with_terrains(
        self,
        scene: &World,
        cache: &mut ShapeCache,
    ) -> Result<(StepDriver, PhysicsSceneSync), PhysicsSceneSyncError> {
        let mut count = 0;
        let mut handles = Vec::new();
        for object in scene.objects() {
            if object.terrain.is_none() || scene.active_in_hierarchy(object.handle) != Some(true) {
                continue;
            }
            count += match terrain_bodies(scene, object, cache) {
                Ok(bodies) => bodies.body_count(),
                Err(PhysicsSceneError::OutsideWorld(_)) => continue,
                Err(error) => return Err(error.into()),
            };
            if count > MAX_TERRAIN_BODIES {
                return Err(PhysicsSceneError::TerrainBodyLimit { requested: count }.into());
            }
            handles.push(object.handle);
        }
        let (mut driver, bindings) = self.build()?;
        let mut sync = PhysicsSceneSync::new(scene, bindings)?;
        sync.start_streamed_terrains(cache);
        for change in sync.insert_objects(scene, &handles, &[], cache)? {
            match change {
                BodyChange::Insert { handle, desc } => {
                    driver
                        .world_mut()
                        .insert_body_with_handle(handle, desc)
                        .map_err(PhysicsSceneError::from)?;
                }
                BodyChange::PendingRegions(regions) => {
                    driver.world_mut().set_pending_regions(regions);
                }
                _ => unreachable!("terrain insertion only adds bodies and pending regions"),
            }
        }
        Ok((driver, sync))
    }

    /// AABB и линейная скорость включённых dynamic- и kinematic-тел, как
    /// [`QuerySnapshot::moving_bounds`](crate::QuerySnapshot::moving_bounds), но до построения мира.
    pub fn moving_bounds(&self) -> impl Iterator<Item = (WorldBounds, Vec3)> + '_ {
        self.moving_bounds_for_layer(None)
    }

    /// Initial streaming demand for a terrain instance before the first query snapshot.
    pub fn moving_bounds_for_layer(
        &self,
        layer: Option<u32>,
    ) -> impl Iterator<Item = (WorldBounds, Vec3)> + '_ {
        self.terrain_demand_for_layer(layer)
            .map(|m| (m.bounds, m.velocity))
    }
    /// With a specific layer, the returned motions are already filtered for
    /// that placement. Otherwise they carry their world collision masks.
    pub fn terrain_demand_for_layer(
        &self,
        layer: Option<u32>,
    ) -> impl Iterator<Item = crate::query::TerrainMotion> + '_ {
        self.bodies.iter().filter_map(move |body| {
            let desc = &body.desc;
            if desc.kind == BodyKind::Static
                || !desc.collider.enabled
                || layer.is_some_and(|l| {
                    l as usize >= PHYSICS_LAYER_COUNT
                        || desc.layer as usize >= PHYSICS_LAYER_COUNT
                        || !crate::world::layers_collide(&self.collision_matrix, desc.layer, l)
                })
            {
                return None;
            }
            let pose = desc.pose.offset(desc.collider.offset);
            Some(crate::query::TerrainMotion {
                bounds: match body.character_controller {
                    Some(controller) => controller
                        .terrain_reach(desc.pose.position, Vec3::ZERO)
                        .ok()?,
                    None => collider_bounds(&desc.collider.shape, pose).ok()?,
                },
                velocity: Vec3::ZERO,
                mask: if layer.is_some() {
                    u32::MAX
                } else {
                    crate::world::collision_mask(&self.collision_matrix, desc.layer)
                },
                dynamic: desc.kind == BodyKind::Dynamic,
                held: false,
            })
        })
    }

    pub fn build(self) -> Result<(StepDriver, Vec<PhysicsSceneBinding>), PhysicsSceneError> {
        let mut world = PhysicsWorld::new(self.gravity)?;
        world.set_collision_matrix(self.collision_matrix);
        let mut bindings = Vec::with_capacity(self.bodies.len());
        for scene_body in self.bodies {
            let kind = scene_body.desc.kind;
            let body = world.insert_body(scene_body.desc)?;
            bindings.push(PhysicsSceneBinding {
                object: scene_body.object,
                body,
                kind,
                character_controller: scene_body.character_controller,
            });
        }
        let driver = StepDriver::new(world, self.fixed_hz, self.max_substeps)?;
        Ok((driver, bindings))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PhysicsSceneSyncError {
    Scene(PhysicsSceneError),
    MissingObject(ObjectHandle),
    InvalidPose(ObjectHandle),
    ObjectAlreadyBound(ObjectHandle),
    BodyHandleOverflow,
}

impl fmt::Display for PhysicsSceneSyncError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene(error) => error.fmt(formatter),
            Self::MissingObject(handle) => {
                write!(formatter, "unknown scene object {}", handle.index())
            }
            Self::InvalidPose(handle) => write!(
                formatter,
                "scene object {} has an invalid world pose",
                handle.index()
            ),
            Self::ObjectAlreadyBound(handle) => write!(
                formatter,
                "scene object {} already has a physics body",
                handle.index()
            ),
            Self::BodyHandleOverflow => formatter.write_str("physics body handles are exhausted"),
        }
    }
}

impl std::error::Error for PhysicsSceneSyncError {}

impl From<PhysicsSceneError> for PhysicsSceneSyncError {
    fn from(value: PhysicsSceneError) -> Self {
        Self::Scene(value)
    }
}

/// Шагов между попытками создать тело, в котором отказано.
const RETURN_RETRY_STEPS: u32 = 60;

/// Объект без тела, который ждёт возврата в мир.
#[derive(Clone, Debug)]
struct Suspended {
    /// Позиция, на которой остался объект: тело вернётся, когда её изменят извне. `None` — объект
    /// вне мира или уже перемещён.
    stayed: Option<ExactPosition>,
    /// Последняя причина отказа и число шагов до новой попытки.
    refused: Option<(PhysicsSceneSyncError, u32)>,
}

#[derive(Clone, Debug)]
pub struct PhysicsSceneSync {
    bindings: Vec<PhysicsSceneBinding>,
    binding_indices: HashMap<BodyHandle, usize>,
    terrain_bindings: HashMap<ObjectHandle, Vec<(ChunkCoord, BodyHandle)>>,
    terrain_objects: HashMap<BodyHandle, ObjectHandle>,
    /// Объекты, чьи чанки приходят через `insert_terrain_chunks`, в порядке появления: от него
    /// зависят номера тел.
    streamed_objects: Vec<(ObjectHandle, StreamedTerrainObject)>,
    /// Загруженные чанки подгружаемых тирейнов по virtual path: из них строятся тела каждого
    /// нового экземпляра.
    terrain_ranges: HashMap<String, Arc<BTreeMap<ChunkCoord, [f64; 2]>>>,
    streamed_chunks: HashMap<String, BTreeMap<ChunkCoord, TerrainChunkShape>>,
    last_synced: Vec<ExactPose>,
    // The public constructor permits multiple bodies to write one object; preserve
    // per-body readback order in that case. insert_objects never creates aliases.
    shared_objects: bool,
    /// Следующий клиентский хендл тела. Удалённые хендлы не переиспользуются.
    next_body: u64,
    /// Тела, удалённые после последнего применённого результата шага.
    removed_bodies: HashMap<BodyHandle, ObjectHandle>,
    /// Тела, удалённые до предыдущего результата шага: их `*_exit` ещё может прийти.
    retired_bodies: HashMap<BodyHandle, ObjectHandle>,
    /// Компонент контроллера, по которому запечена капсула привязки. Капсула пересчитывается только при его смене.
    controller_sources: HashMap<BodyHandle, CharacterControllerComponent>,
    /// Соединения по объектам-владельцам, в том числе временно снятые деактивацией.
    joints: HashMap<ObjectHandle, joints::SceneJoint>,
    /// Следующий хендл соединения. Хендлы не переиспользуются.
    next_joint: u64,
    /// Ошибки пересчёта привязок, которые ещё не забрал `take_warnings`.
    warnings: Vec<PhysicsSceneSyncError>,
    /// Отрезки `(поза перед последним подшагом, поза физики)` dynamic-тел для изображения.
    interpolation: HashMap<BodyHandle, (ExactPose, ExactPose)>,
    /// Положение изображения на отрезках, `0..=1`.
    interpolation_alpha: f32,
    /// Локальные позы физики с точными позициями, временно заменённые `apply_render_poses`.
    render_restore: Vec<(ObjectHandle, LocalPose)>,
    /// Объекты без тела из-за позиции вне мира.
    suspended: HashMap<ObjectHandle, Suspended>,
    /// Удаления тел приостановленных объектов, которые ещё не забрал `sync_joints`.
    suspension_changes: Vec<BodyChange>,
}

impl PhysicsSceneSync {
    pub fn new(
        world: &World,
        bindings: Vec<PhysicsSceneBinding>,
    ) -> Result<Self, PhysicsSceneSyncError> {
        let last_synced = bindings
            .iter()
            .map(|binding| world_pose(world, binding.object))
            .collect::<Result<Vec<_>, _>>()?;
        let binding_indices = bindings
            .iter()
            .enumerate()
            .map(|(index, binding)| (binding.body, index))
            .collect();
        let next_body = bindings
            .iter()
            .map(|binding| binding.body.0)
            .max()
            .map_or(1, |max| max.saturating_add(1));
        let controller_sources = bindings
            .iter()
            .filter_map(|binding| {
                let controller = world.object(binding.object)?.character_controller?;
                Some((binding.body, controller))
            })
            .collect();
        let mut sync = Self {
            shared_objects: shared_objects(&bindings),
            bindings,
            binding_indices,
            terrain_bindings: HashMap::new(),
            terrain_objects: HashMap::new(),
            streamed_objects: Vec::new(),
            terrain_ranges: HashMap::new(),
            streamed_chunks: HashMap::new(),
            last_synced,
            next_body,
            removed_bodies: HashMap::new(),
            retired_bodies: HashMap::new(),
            controller_sources,
            joints: HashMap::new(),
            next_joint: 1,
            warnings: Vec::new(),
            interpolation: HashMap::new(),
            interpolation_alpha: 1.0,
            render_restore: Vec::new(),
            suspended: HashMap::new(),
            suspension_changes: Vec::new(),
        };
        for object in world.objects() {
            let physical = object.collider.is_some()
                || object.character_controller.is_some()
                || object.terrain.is_some();
            if physical
                && world.active_in_hierarchy(object.handle) == Some(true)
                && world.exact_world_position(object.handle).is_none()
            {
                sync.await_return(object.handle, None);
            }
        }
        Ok(sync)
    }

    /// Запоминает объект без тела до возврата в мир и предупреждает об этом один раз.
    fn await_return(&mut self, object: ObjectHandle, stayed: Option<ExactPosition>) {
        let waiting = Suspended {
            stayed,
            refused: None,
        };
        if self.suspended.insert(object, waiting).is_none() {
            self.warnings
                .push(PhysicsSceneError::OutsideWorld(object).into());
        }
    }

    fn suspend(&mut self, object: ObjectHandle, stayed: Option<ExactPosition>) {
        let changes = self.remove_objects(&[object]);
        self.suspension_changes.extend(changes);
        self.await_return(object, stayed);
    }

    /// Обрабатывает тела, покинувшие мир (`StepResult::lost`): объект остаётся на последней
    /// допустимой позе без тела. Вызывается после [`Self::apply_physics_poses`].
    pub fn apply_lost_bodies(
        &mut self,
        world: &mut World,
        lost: &[(BodyHandle, ExactPose)],
    ) -> Result<(), PhysicsSceneSyncError> {
        for &(body, pose) in lost {
            let Some(&index) = self.binding_indices.get(&body) else {
                continue;
            };
            let object = self.bindings[index].object;
            if let Some(position) = pose.position.to_world() {
                world
                    .set_exact_root_pose(object, position, pose.rotation)
                    .map_err(|_| PhysicsSceneSyncError::MissingObject(object))?;
            }
            let pose = world_pose(world, object)?;
            self.suspend(object, Some(pose.position));
        }
        Ok(())
    }

    /// Возвращает тела приостановленным объектам, чью позицию вернули в мир извне. Собственная
    /// запись последней допустимой позы и поворот на месте возвратом не считаются. Объект, чьё тело
    /// создать нельзя, не мешает остальным: он ждёт дальше, а причина один раз попадает в
    /// [`Self::take_warnings`].
    pub fn insert_returned_objects(
        &mut self,
        world: &mut World,
        geometry: &[ModelGeometry],
        cache: &mut ShapeCache,
    ) -> Vec<BodyChange> {
        let returned = self.returned_objects(world);
        if returned.is_empty() {
            return Vec::new();
        }
        if let Ok(changes) = self.insert_objects(world, &returned, geometry, cache) {
            return changes;
        }
        let mut changes = Vec::new();
        for object in returned {
            match self.insert_objects(world, &[object], geometry, cache) {
                Ok(inserted) => changes.extend(inserted),
                Err(error) => self.refuse_return(object, error),
            }
        }
        changes
    }

    fn refuse_return(&mut self, object: ObjectHandle, error: PhysicsSceneSyncError) {
        let Some(waiting) = self.suspended.get_mut(&object) else {
            return;
        };
        let known = waiting
            .refused
            .as_ref()
            .is_some_and(|(previous, _)| *previous == error);
        waiting.refused = Some((error.clone(), RETURN_RETRY_STEPS));
        if !known {
            self.warnings.push(error);
        }
    }

    fn returned_objects(&mut self, world: &mut World) -> Vec<ObjectHandle> {
        if self.suspended.is_empty() {
            return Vec::new();
        }
        world.recalculate_world_matrices();
        let mut returned = Vec::new();
        self.suspended.retain(|&object, waiting| {
            if !world.is_alive(object) {
                return false;
            }
            let Ok(current) = world_pose(world, object) else {
                // Прежняя поза больше не действует: возвратом станет любая допустимая.
                waiting.stayed = None;
                return true;
            };
            let moved = waiting.stayed.is_none_or(|stayed| {
                current.position.local(stayed).length_squared() > POSE_POSITION_EPSILON_SQUARED
            });
            if !moved {
                return true;
            }
            waiting.stayed = None;
            match &mut waiting.refused {
                Some((_, wait)) if *wait > 0 => *wait -= 1,
                _ => returned.push(object),
            }
            true
        });
        // Порядок вставки задаёт номера тел.
        returned.sort_unstable_by_key(|object| (object.index(), object.generation()));
        returned
    }

    /// Static chunk bodies indexed separately from ordinary pose bindings.
    pub fn terrain_bindings(&self) -> &HashMap<ObjectHandle, Vec<(ChunkCoord, BodyHandle)>> {
        &self.terrain_bindings
    }

    pub fn bindings(&self) -> &[PhysicsSceneBinding] {
        &self.bindings
    }

    /// Забирает ошибки пересчёта привязок с прошлого вызова. Привязка в этом случае сохраняет
    /// прежние параметры контроллера.
    pub fn take_warnings(&mut self) -> Vec<PhysicsSceneSyncError> {
        std::mem::take(&mut self.warnings)
    }

    /// Объекты из `objects`, которые ещё не привязаны к телу. Привязанные пропускаются: например,
    /// объект, который активация уже вставила в этом кадре, не должен получить второе тело.
    pub fn unbound_objects(&self, objects: &[ObjectHandle]) -> Vec<ObjectHandle> {
        let bound: HashSet<ObjectHandle> =
            self.bindings.iter().map(|binding| binding.object).collect();
        objects
            .iter()
            .copied()
            .filter(|object| !bound.contains(object) && !self.terrain_bindings.contains_key(object))
            .collect()
    }

    /// Объект, которому принадлежит тело. Учитывает тела, удалённые с последним результатом
    /// шага и предыдущим, чтобы доставить их `*_exit` выжившим объектам.
    pub fn object_for_body(&self, body: BodyHandle) -> Option<ObjectHandle> {
        if let Some(&index) = self.binding_indices.get(&body) {
            return Some(self.bindings[index].object);
        }
        self.terrain_objects
            .get(&body)
            .or_else(|| self.removed_bodies.get(&body))
            .or_else(|| self.retired_bodies.get(&body))
            .copied()
    }

    /// Создаёт тела для объектов мира по хендлам, например после `World::spawn`. Объекты без
    /// коллайдера, character controller и terrain пропускаются, как и объекты, неактивные в иерархии. Все проверки выполняются до изменения
    /// привязок: при ошибке состояние не меняется. Объект вне мира пропускается с предупреждением и
    /// ждёт возврата, см. [`Self::insert_returned_objects`].
    /// Terrain objects that exceed the chunk-body limit are skipped as a whole;
    /// retrieve their errors through `take_warnings`. Other objects are inserted.
    pub fn insert_objects(
        &mut self,
        world: &World,
        handles: &[ObjectHandle],
        geometry: &[ModelGeometry],
        cache: &mut ShapeCache,
    ) -> Result<Vec<BodyChange>, PhysicsSceneSyncError> {
        let models = model_index(geometry)?;
        let bound: HashSet<ObjectHandle> =
            self.bindings.iter().map(|binding| binding.object).collect();
        let mut requested = HashSet::with_capacity(handles.len());
        let mut staged = Vec::with_capacity(handles.len());
        let mut streamed = Vec::new();
        let reserved = self.reserved_terrain_bodies();
        let mut terrain_count = reserved;
        let stream_capacity =
            MAX_TERRAIN_BODIES.min(crate::MAX_QUERY_CANDIDATES.saturating_sub(self.bindings.len()));
        let mut warnings = Vec::new();
        let mut outside = Vec::new();
        for &object in handles {
            if bound.contains(&object)
                || self.terrain_bindings.contains_key(&object)
                || !requested.insert(object)
            {
                return Err(PhysicsSceneSyncError::ObjectAlreadyBound(object));
            }
            let scene_object = world
                .object(object)
                .ok_or(PhysicsSceneSyncError::MissingObject(object))?;
            // Тело неактивного объекта создаётся при активации, как и при загрузке сцены.
            if world.active_in_hierarchy(object) != Some(true) {
                continue;
            }
            if scene_object.terrain.is_some() {
                let bodies = match terrain_bodies(world, scene_object, cache) {
                    Ok(bodies) => bodies,
                    Err(PhysicsSceneError::OutsideWorld(_)) => {
                        outside.push(object);
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                let requested = terrain_count + bodies.body_count();
                if requested > MAX_TERRAIN_BODIES {
                    warnings.push(PhysicsSceneError::TerrainBodyLimit { requested }.into());
                    continue;
                }
                terrain_count = requested;
                let chunks = match bodies {
                    TerrainBodies::Full(chunks) => chunks,
                    TerrainBodies::Streamed(terrain) => {
                        let chunks = self
                            .streamed_chunks
                            .get(&terrain.path)
                            .into_iter()
                            .flat_map(BTreeMap::values)
                            // A late activation must not evict a working copy.
                            .take(stream_capacity.saturating_sub(terrain_count))
                            .map(|chunk| (chunk.coord, terrain.template.body(chunk)))
                            .collect();
                        let chunks: Vec<_> = chunks;
                        terrain_count += chunks.len();
                        streamed.push((object, terrain));
                        chunks
                    }
                };
                for (coord, desc) in chunks {
                    desc.validate().map_err(PhysicsSceneError::from)?;
                    staged.push((
                        PhysicsSceneBody {
                            object,
                            desc,
                            character_controller: None,
                        },
                        ExactPose::IDENTITY,
                        Some(coord),
                    ));
                }
                continue;
            }
            let body = match scene_body(world, scene_object, &models, cache) {
                Ok(Some(body)) => body,
                Ok(None) => continue,
                Err(PhysicsSceneError::OutsideWorld(_)) => {
                    outside.push(object);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            body.desc.validate().map_err(PhysicsSceneError::from)?;
            staged.push((body, world_pose(world, object)?, None));
        }

        let total = self.bindings.len() + staged.len() + reserved;
        if !streamed.is_empty() && total > crate::MAX_QUERY_CANDIDATES {
            // An ordinary spawn later in this same batch also needs a slot.
            // Trim only newly staged streamed copies, never an eager terrain.
            let objects: HashSet<_> = streamed.iter().map(|(object, _)| *object).collect();
            let mut excess = total - crate::MAX_QUERY_CANDIDATES;
            staged.retain(|(body, _, _)| {
                if excess > 0 && objects.contains(&body.object) {
                    excess -= 1;
                    return false;
                }
                true
            });
        }
        let first = self.next_body;
        let end = first
            .checked_add(staged.len() as u64)
            .ok_or(PhysicsSceneSyncError::BodyHandleOverflow)?;
        let mut changes = Vec::with_capacity(staged.len());
        for (offset, (body, pose, chunk)) in staged.into_iter().enumerate() {
            let PhysicsSceneBody {
                object,
                desc,
                character_controller,
            } = body;
            let handle = BodyHandle(first + offset as u64);
            if let Some(coord) = chunk {
                self.terrain_bindings
                    .entry(object)
                    .or_default()
                    .push((coord, handle));
                self.terrain_objects.insert(handle, object);
                changes.push(BodyChange::Insert { handle, desc });
                continue;
            }
            if let Some(controller) = world.object(object).and_then(|o| o.character_controller) {
                self.controller_sources.insert(handle, controller);
            }
            self.binding_indices.insert(handle, self.bindings.len());
            self.bindings.push(PhysicsSceneBinding {
                object,
                body: handle,
                kind: desc.kind,
                character_controller,
            });
            self.last_synced.push(pose);
            changes.push(BodyChange::Insert { handle, desc });
        }
        self.next_body = end;
        self.warnings.extend(warnings);
        for object in handles {
            self.suspended.remove(object);
        }
        for object in outside {
            self.await_return(object, None);
        }
        if !streamed.is_empty() {
            for (object, terrain) in streamed {
                self.terrain_bindings.entry(object).or_default();
                self.streamed_objects.push((object, terrain));
            }
            changes.push(self.pending_change());
        }
        Ok(changes)
    }

    /// Начинает подгружаемые тирейны новой сцены: чанки прежней сцены забываются, начальные чанки
    /// переходят сюда из `cache`. Вызывается, когда объектов прежних тирейнов уже нет.
    pub fn start_streamed_terrains(&mut self, cache: &mut ShapeCache) {
        self.terrain_ranges.clear();
        self.streamed_chunks = cache.take_streamed_chunks();
    }

    /// Добавляет чанки подгружаемого тирейна `path` каждому его экземпляру. Уже загруженные чанки
    /// пропускаются. Набор ожидающих областей приходит последним изменением.
    pub fn insert_terrain_chunks(
        &mut self,
        path: &str,
        chunks: Vec<TerrainChunkShape>,
    ) -> Result<Vec<BodyChange>, PhysicsSceneSyncError> {
        self.replace_terrain_chunks(path, &[], chunks, None)
    }

    /// Stage all validation and handle allocation before removing an existing support.
    pub fn replace_terrain_chunks(
        &mut self,
        path: &str,
        remove: &[ChunkCoord],
        chunks: Vec<TerrainChunkShape>,
        ranges: Option<Arc<BTreeMap<ChunkCoord, [f64; 2]>>>,
    ) -> Result<Vec<BodyChange>, PhysicsSceneSyncError> {
        let mut next = self.next_body;
        let mut staged = Vec::new();
        let mut seen = HashSet::new();
        let removed: HashSet<_> = remove.iter().copied().collect();
        let mut count = self.reserved_terrain_bodies();
        let instances: Vec<_> = self
            .streamed_objects
            .iter()
            .filter(|(_, t)| t.path == path)
            .collect();
        for (object, _) in &instances {
            count -= self.terrain_bindings[object]
                .iter()
                .filter(|(c, _)| removed.contains(c))
                .count();
        }
        for chunk in &chunks {
            if !seen.insert(chunk.coord) {
                continue;
            }
            for (object, t) in &instances {
                if !removed.contains(&chunk.coord)
                    && self.terrain_bindings[object]
                        .iter()
                        .any(|(c, _)| *c == chunk.coord)
                {
                    continue;
                }
                count += 1;
                if count > MAX_TERRAIN_BODIES {
                    return Err(PhysicsSceneError::TerrainBodyLimit { requested: count }.into());
                }
                let desc = t.template.body(chunk);
                desc.validate().map_err(PhysicsSceneError::from)?;
                staged.push((*object, chunk.coord, BodyHandle(next), desc));
                next = next
                    .checked_add(1)
                    .ok_or(PhysicsSceneSyncError::BodyHandleOverflow)?;
            }
        }
        let mut changes = self.remove_terrain_chunks(path, remove);
        changes.retain(|c| !matches!(c, BodyChange::PendingRegions(_)));
        self.next_body = next;
        let loaded = self.streamed_chunks.entry(path.to_owned()).or_default();
        for chunk in chunks {
            loaded.entry(chunk.coord).or_insert(chunk);
        }
        for (object, c, handle, desc) in staged {
            self.terrain_bindings
                .entry(object)
                .or_default()
                .push((c, handle));
            self.terrain_objects.insert(handle, object);
            changes.push(BodyChange::Insert { handle, desc });
        }
        let refresh = ranges.is_some();
        if let Some(ranges) = ranges {
            self.terrain_ranges.insert(path.to_owned(), ranges);
        }
        if refresh || !changes.is_empty() {
            changes.push(self.pending_change());
        }
        Ok(changes)
    }

    /// Reuse the cached heightfield when attaching missing bindings to
    /// another instance. A cached shape need not be installed everywhere.
    pub fn streamed_shape(&self, path: &str, coord: ChunkCoord) -> Option<&TerrainChunkShape> {
        self.streamed_chunks.get(path)?.get(&coord)
    }

    pub fn streamed_shape_coords(&self, path: &str) -> impl Iterator<Item = ChunkCoord> + '_ {
        self.streamed_chunks
            .get(path)
            .into_iter()
            .flat_map(|v| v.keys().copied())
    }
    pub fn terrain_instances<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = ([f64; 3], u32)> + 'a {
        self.streamed_objects
            .iter()
            .filter(move |(_, t)| t.path == path)
            .map(|(_, t)| (t.template.origin.to_meters().to_array(), t.template.layer))
    }

    /// Capacity after accounting for all other paths, and the bindings actually shared by every instance.
    pub fn terrain_residency(&self, path: &str) -> (usize, std::collections::BTreeSet<ChunkCoord>) {
        let mut n = 0;
        let mut free = MAX_TERRAIN_BODIES - self.reserved_terrain_bodies();
        let mut shared = std::collections::BTreeSet::new();
        for (o, t) in &self.streamed_objects {
            if t.path != path {
                continue;
            }
            let bindings = &self.terrain_bindings[o];
            free += bindings.len();
            if n == 0 {
                shared.extend(bindings.iter().map(|(c, _)| *c));
            } else {
                let installed: HashSet<_> = bindings.iter().map(|(c, _)| *c).collect();
                shared.retain(|c| installed.contains(c));
            }
            n += 1;
        }
        (free.checked_div(n).unwrap_or(0), shared)
    }

    /// Снимает чанки подгружаемого тирейна `path` у всех экземпляров; их области снова ожидают.
    pub fn remove_terrain_chunks(&mut self, path: &str, coords: &[ChunkCoord]) -> Vec<BodyChange> {
        let Some(loaded) = self.streamed_chunks.get_mut(path) else {
            return Vec::new();
        };
        let removed: HashSet<_> = coords
            .iter()
            .filter(|coord| loaded.remove(coord).is_some())
            .copied()
            .collect();
        self.remove_matching_bindings(|terrain, c, _| terrain.path == path && removed.contains(&c))
    }

    /// Release individual streamed copies without discarding the shared field.
    /// The caller can fill these bindings again with replace_terrain_chunks.
    pub fn remove_terrain_bindings(
        &mut self,
        handles: &std::collections::BTreeSet<BodyHandle>,
    ) -> Vec<BodyChange> {
        self.remove_matching_bindings(|_, _, body| handles.contains(&body))
    }

    fn remove_matching_bindings(
        &mut self,
        remove: impl Fn(&StreamedTerrainObject, ChunkCoord, BodyHandle) -> bool,
    ) -> Vec<BodyChange> {
        let mut changes = Vec::new();
        for (object, terrain) in &self.streamed_objects {
            let Some(bindings) = self.terrain_bindings.get_mut(object) else {
                continue;
            };
            bindings.retain(|(coord, body)| {
                let keep = !remove(terrain, *coord, *body);
                if !keep {
                    self.terrain_objects.remove(body);
                    self.removed_bodies.insert(*body, *object);
                    changes.push(BodyChange::Remove { handle: *body });
                }
                keep
            });
        }
        if !changes.is_empty() {
            changes.push(self.pending_change());
        }
        changes
    }

    /// Apply committed layer edits to the same placements used to produce
    /// pending bounds and future bodies. Call after the last residency delta.
    pub fn sync_streamed_layers(
        &mut self,
        world: &World,
        commands: &mut Vec<PhysicsCommand>,
    ) -> Option<BodyChange> {
        let mut changed = false;
        for (object, terrain) in &mut self.streamed_objects {
            let Some(o) = world.object(*object) else {
                continue;
            };
            let layer = u32::from(o.layer);
            if terrain.template.layer == layer {
                continue;
            }
            terrain.template.layer = layer;
            changed = true;
            commands.extend(
                self.terrain_bindings[object]
                    .iter()
                    .map(|&(_, body)| PhysicsCommand::SetLayer { body, layer }),
            );
        }
        changed.then(|| self.pending_change())
    }

    fn reserved_terrain_bodies(&self) -> usize {
        self.terrain_bindings.values().map(Vec::len).sum()
    }
    fn pending_change(&self) -> BodyChange {
        BodyChange::PendingRegions(PendingRegions::streamed(
            self.streamed_objects
                .iter()
                .map(|(o, t)| crate::pending::PendingGrid {
                    coverage: t.regions.clone(),
                    origin: t.template.origin,
                    layer: t.template.layer,
                    installed: self.terrain_bindings[o].iter().map(|(c, _)| *c).collect(),
                    ranges: self
                        .terrain_ranges
                        .get(&t.path)
                        .cloned()
                        .unwrap_or_default(),
                })
                .collect(),
        ))
    }

    /// Снимает привязки объектов и возвращает `Remove` для их тел. Объекты без привязки
    /// игнорируются, повторы в `handles` дают одно удаление.
    pub fn remove_objects(&mut self, handles: &[ObjectHandle]) -> Vec<BodyChange> {
        let doomed: HashSet<ObjectHandle> = handles.iter().copied().collect();
        self.suspended.retain(|object, _| !doomed.contains(object));
        let mut changes = Vec::new();
        let streamed = self.streamed_objects.len();
        self.streamed_objects
            .retain(|(object, _)| !doomed.contains(object));
        let streamed_removed = self.streamed_objects.len() != streamed;
        for object in handles {
            if let Some(chunks) = self.terrain_bindings.remove(object) {
                for (_, body) in chunks {
                    self.terrain_objects.remove(&body);
                    self.removed_bodies.insert(body, *object);
                    changes.push(BodyChange::Remove { handle: body });
                }
            }
        }
        let bindings = std::mem::take(&mut self.bindings);
        let last_synced = std::mem::take(&mut self.last_synced);
        for (binding, pose) in bindings.into_iter().zip(last_synced) {
            if doomed.contains(&binding.object) {
                self.controller_sources.remove(&binding.body);
                self.interpolation.remove(&binding.body);
                self.removed_bodies.insert(binding.body, binding.object);
                changes.push(BodyChange::Remove {
                    handle: binding.body,
                });
            } else {
                self.bindings.push(binding);
                self.last_synced.push(pose);
            }
        }
        if self.shared_objects {
            self.shared_objects = shared_objects(&self.bindings);
        }
        self.binding_indices = self
            .bindings
            .iter()
            .enumerate()
            .map(|(index, binding)| (binding.body, index))
            .collect();
        if streamed_removed {
            changes.push(self.pending_change());
        }
        changes
    }

    /// Applies dynamic body poses, then records the pose read back from the scene cache.
    /// Bodies removed before the previous step result are forgotten here.
    pub fn apply_physics_poses(
        &mut self,
        world: &mut World,
        poses: &[(BodyHandle, ExactPose)],
    ) -> Result<(), PhysicsSceneSyncError> {
        self.retired_bodies = std::mem::take(&mut self.removed_bodies);
        let updates = poses.iter().filter_map(|(body, pose)| {
            let &index = self.binding_indices.get(body)?;
            let binding = &self.bindings[index];
            let position = pose.position.to_world()?;
            (binding.kind == BodyKind::Dynamic).then_some((
                index,
                binding.object,
                position,
                pose.rotation,
            ))
        });
        if self.shared_objects || poses.len() <= 1 {
            for (index, object, position, rotation) in updates {
                world
                    .set_exact_root_pose(object, position, rotation)
                    .map_err(|_| PhysicsSceneSyncError::MissingObject(object))?;
                self.last_synced[index] = world_pose(world, object)?;
            }
            return Ok(());
        }

        // After conversion through LocalTransform, read *canonical* poses back from the
        // world cache. With unique bindings, repeated writes to a body need only its final
        // value. On error, only the successful prefix is visible, as on the scalar path.
        let batch = world.set_exact_root_poses(
            updates
                .clone()
                .map(|(_, object, position, rotation)| (object, position, rotation)),
        );
        let failed = batch.err().map(|(i, _)| i);
        for (i, (index, object, ..)) in updates.enumerate() {
            if Some(i) == failed {
                return Err(PhysicsSceneSyncError::MissingObject(object));
            }
            self.last_synced[index] = world_pose(world, object)?;
        }
        Ok(())
    }

    /// Запоминает отрезки интерполяции изображения из результата шага (`StepResult::poses`,
    /// `previous_poses`, `substeps`, `interpolation_alpha`). Шаг с подшагами заменяет все отрезки:
    /// тело без отчёта не двигалось на последнем подшаге. Шаг без подшагов только сдвигает alpha,
    /// а тела из его отчёта (телепорт, вставка) показываются без интерполяции.
    pub fn record_interpolation(
        &mut self,
        poses: &[(BodyHandle, ExactPose)],
        previous_poses: &[ExactPose],
        substeps: usize,
        alpha: f32,
    ) {
        self.interpolation_alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if substeps > 0 {
            self.interpolation.clear();
        }
        for (index, &(body, current)) in poses.iter().enumerate() {
            let previous = previous_poses.get(index).copied().unwrap_or(current);
            let dynamic = self
                .binding_indices
                .get(&body)
                .is_some_and(|&binding| self.bindings[binding].kind == BodyKind::Dynamic);
            if substeps > 0 && dynamic && previous != current {
                self.interpolation.insert(body, (previous, current));
            } else {
                self.interpolation.remove(&body);
            }
        }
    }

    /// Ставит dynamic-телам интерполированные позы для построения кадра. Позы физики возвращает
    /// `restore_physics_poses`; между вызовами `World` не должен читать ни скрипт, ни синхронизация.
    /// При ошибке уже поставленные позы возвращаются здесь же.
    pub fn apply_render_poses(&mut self, world: &mut World) -> Result<(), PhysicsSceneSyncError> {
        let result = self.replace_render_poses(world);
        if result.is_err() {
            self.restore_physics_poses(world);
        }
        result
    }

    fn replace_render_poses(&mut self, world: &mut World) -> Result<(), PhysicsSceneSyncError> {
        let alpha = self.interpolation_alpha;
        for (&body, &(previous, current)) in &self.interpolation {
            let Some(&index) = self.binding_indices.get(&body) else {
                continue;
            };
            let binding = self.bindings[index];
            if binding.kind != BodyKind::Dynamic {
                continue;
            }
            let object = world
                .object(binding.object)
                .ok_or(PhysicsSceneSyncError::MissingObject(binding.object))?;
            if object.parent.is_some() {
                continue;
            }
            let scale = object.transform.scale;
            let physics = world
                .local_pose(binding.object)
                .ok_or(PhysicsSceneSyncError::MissingObject(binding.object))?;
            // Между двумя точками мира все точки отрезка тоже внутри мира.
            let Some(position) = previous.position.lerp(current.position, alpha).to_world() else {
                continue;
            };
            let position = ScenePosition::from(position);
            let rotation = previous.rotation.slerp(current.rotation, alpha).normalize();
            let (yaw, pitch, roll) = rotation.to_euler(EulerRot::YXZ);
            let render = LocalTransform {
                position: position.to_array().into(),
                rotation_deg: Vec3::new(pitch, yaw, roll) * (180.0 / std::f32::consts::PI),
                scale,
            };
            world
                .set_local_pose(
                    binding.object,
                    physics.with_transform(render).with_position(position),
                )
                .map_err(|_| PhysicsSceneSyncError::MissingObject(binding.object))?;
            self.render_restore.push((binding.object, physics));
        }
        Ok(())
    }

    /// Возвращает локальные позы, заменённые `apply_render_poses`, и пересчитывает мировые
    /// матрицы: `World` снова совпадает с физикой бит в бит, включая точные позиции.
    pub fn restore_physics_poses(&mut self, world: &mut World) {
        for (object, pose) in self.render_restore.drain(..).rev() {
            // Объект жив: между заменой и возвратом мир не меняется.
            let _ = world.set_local_pose(object, pose);
        }
        world.recalculate_world_matrices();
    }

    /// Converts changed scene transforms into teleport or kinematic-target commands. Bodies whose
    /// objects left the supported world range are removed by the next [`Self::sync_joints`].
    pub fn sync_world_commands(
        &mut self,
        world: &mut World,
    ) -> Result<Vec<PhysicsCommand>, PhysicsSceneSyncError> {
        world.recalculate_world_matrices();
        for binding in &mut self.bindings {
            if let Err(error) = reconcile_binding(world, binding, &mut self.controller_sources) {
                self.warnings.push(PhysicsSceneSyncError::Scene(error));
            }
        }
        let mut commands = Vec::new();
        let mut outside = Vec::new();
        for (index, binding) in self.bindings.iter().enumerate() {
            let current = match world_pose(world, binding.object) {
                Ok(pose) => pose,
                Err(PhysicsSceneSyncError::Scene(PhysicsSceneError::OutsideWorld(object))) => {
                    outside.push(object);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let always_target = binding.character_controller.is_some();
            if !always_target && !pose_changed(self.last_synced[index], current) {
                continue;
            }
            let command = match binding.kind {
                BodyKind::Static | BodyKind::Dynamic => PhysicsCommand::Teleport {
                    body: binding.body,
                    pose: current,
                },
                BodyKind::Kinematic => PhysicsCommand::KinematicTarget {
                    body: binding.body,
                    pose: if always_target {
                        upright_character_pose(current)
                    } else {
                        current
                    },
                },
            };
            commands.push(command);
            // Поза, записанная в сцену, показывается сразу, без отрезка от прежней позы физики.
            self.interpolation.remove(&binding.body);
            self.last_synced[index] = current;
        }
        for object in outside {
            self.suspend(object, None);
        }
        Ok(commands)
    }
}

fn shared_objects(bindings: &[PhysicsSceneBinding]) -> bool {
    let mut seen = HashSet::with_capacity(bindings.len());
    bindings.iter().any(|binding| !seen.insert(binding.object))
}

/// Тип тела и контроллер привязки берутся из компонентов мира. Скрипты меняют их в World при коммите,
/// а копия в `PhysicsScriptState` не доходит до синхронизации: без этого привязка хранила бы старый
/// тип и слала команды, которые тело отвергает.
/// Капсула контроллера пересчитывается только при смене его компонента, по текущему масштабу, как в
/// `set_controller_component`. Масштаб сам по себе тело не перестраивает, поэтому капсула привязки и тела
/// не расходятся. Ошибка пересчёта не останавливает синхронизацию: компонент запоминается, чтобы та же
/// смена не повторялась каждый кадр, а привязка сохраняет прежние параметры.
fn reconcile_binding(
    world: &World,
    binding: &mut PhysicsSceneBinding,
    controller_sources: &mut HashMap<BodyHandle, CharacterControllerComponent>,
) -> Result<(), PhysicsSceneError> {
    let Some(object) = world.object(binding.object) else {
        return Ok(());
    };
    if object.collider.is_some() {
        binding.kind = object.rigid_body.map_or(BodyKind::Static, body_kind);
        return Ok(());
    }
    let Some(settings) = object.character_controller else {
        return Ok(());
    };
    if controller_sources.get(&binding.body) == Some(&settings) {
        return Ok(());
    }
    controller_sources.insert(binding.body, settings);
    let transform = object_world_transform(world, binding.object)?;
    let radial_scale = transform.scale.x.abs().max(transform.scale.z.abs());
    binding.kind = BodyKind::Kinematic;
    binding.character_controller = Some(scale_character(settings, radial_scale, transform.scale)?);
    Ok(())
}

/// Мировая поза объекта и знаковый масштаб, которым физика запекает его коллайдеры.
#[derive(Clone, Copy)]
pub struct ObjectWorldTransform {
    pub pose: ExactPose,
    pub scale: Vec3,
}

/// Поза и масштаб объекта так же, как при построении сцены физики.
pub fn object_world_transform(
    world: &World,
    object: ObjectHandle,
) -> Result<ObjectWorldTransform, PhysicsSceneError> {
    let matrix = world
        .world_matrix(object)
        .ok_or(PhysicsSceneError::MissingObject(object))?;
    let rotation = world
        .world_rotation(object)
        .ok_or(PhysicsSceneError::MissingObject(object))?;
    let world_linear = Mat3::from_mat4(matrix);
    let rotation_basis = Mat3::from_quat(rotation);
    // Bake signed component scale in the cached rotation frame; off-diagonal
    // shear from rotated nonuniform ancestors is intentionally omitted.
    let scale = Vec3::new(
        rotation_basis.x_axis.dot(world_linear.x_axis),
        rotation_basis.y_axis.dot(world_linear.y_axis),
        rotation_basis.z_axis.dot(world_linear.z_axis),
    );
    if !matrix.is_finite() || !scale.is_finite() || scale.abs().max_element() == 0.0 {
        return Err(PhysicsSceneError::InvalidObjectTransform(object));
    }
    let position = world
        .exact_world_position(object)
        .ok_or(PhysicsSceneError::OutsideWorld(object))?;
    let pose = ExactPose::new(position, rotation)?;
    Ok(ObjectWorldTransform { pose, scale })
}

fn world_pose(world: &World, object: ObjectHandle) -> Result<ExactPose, PhysicsSceneSyncError> {
    let rotation = world
        .world_rotation(object)
        .ok_or(PhysicsSceneSyncError::MissingObject(object))?;
    let position = world
        .exact_world_position(object)
        .ok_or(PhysicsSceneError::OutsideWorld(object))?;
    ExactPose::new(position, rotation).map_err(|_| PhysicsSceneSyncError::InvalidPose(object))
}

/// Капсула персонажа в solver вертикальна, как в `CharacterController::move_capsule`: наклон взгляда
/// объекта иначе заваливал бы коллайдер, с которым сталкиваются dynamic-тела и другие персонажи.
/// Капсула симметрична вокруг Y, поэтому поворот отбрасывается целиком.
fn upright_character_pose(pose: ExactPose) -> ExactPose {
    ExactPose {
        rotation: Quat::IDENTITY,
        ..pose
    }
}

fn pose_changed(previous: ExactPose, current: ExactPose) -> bool {
    current.position.local(previous.position).length_squared() > POSE_POSITION_EPSILON_SQUARED
        || previous.rotation.dot(current.rotation).abs() < 1.0 - POSE_ROTATION_DOT_EPSILON
}

fn body_kind(component: RigidBodyComponent) -> BodyKind {
    match component.kind {
        RigidBodyKind::Static => BodyKind::Static,
        RigidBodyKind::Kinematic => BodyKind::Kinematic,
        RigidBodyKind::Dynamic => BodyKind::Dynamic,
    }
}

fn apply_rigid_body(desc: &mut BodyDesc, component: Option<RigidBodyComponent>) {
    if let Some(component) = component {
        desc.mass = component.mass;
        desc.linear_damping = component.linear_damping;
        desc.angular_damping = component.angular_damping;
        desc.ccd = component.ccd;
        desc.gravity_scale = component.gravity_scale;
        desc.lock_rotation = component.lock_rotation;
    }
}

fn scale_character(
    component: CharacterControllerComponent,
    radial_scale: f32,
    scale: Vec3,
) -> Result<CharacterController, CharacterError> {
    CharacterController::new(
        component.radius * radial_scale,
        component.height * scale.y.abs(),
        component.step_height * scale.y.abs(),
        component.max_slope_deg,
        component.snap_distance * scale.y.abs(),
        component.skin * scale.abs().max_element(),
        component.push_strength,
    )
}

/// Примитив коллайдера (`box`, `sphere`, `capsule`) с размерами, запечёнными по масштабу объекта.
/// Для `convex_mesh` и `triangle_mesh` возвращает ошибку: их строит [`PhysicsSceneDesc::from_world`].
pub fn primitive_collider_shape(
    component: ColliderComponent,
    scale: Vec3,
) -> Result<Shape, GeometryError> {
    match component.shape {
        ColliderShape::Box => {
            Shape::cuboid(Vec3::from_array(component.half_extents).abs() * scale.abs())
        }
        ColliderShape::Sphere => Shape::sphere(component.radius * scale.abs().max_element()),
        ColliderShape::Capsule => {
            let radial_scale = scale.x.abs().max(scale.z.abs());
            Shape::capsule(
                component.radius * radial_scale,
                component.height * scale.y.abs(),
            )
        }
        ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => {
            Err(GeometryError::InvalidDimensions)
        }
    }
}

/// Параметры character controller с размерами, запечёнными по масштабу объекта. Тот же расчёт,
/// что у тела при загрузке сцены, поэтому смена параметров скриптом совпадает с построением.
pub fn character_controller_scaled(
    component: CharacterControllerComponent,
    scale: Vec3,
) -> Result<CharacterController, PhysicsSceneError> {
    let radial_scale = scale.x.abs().max(scale.z.abs());
    Ok(scale_character(component, radial_scale, scale)?)
}

/// Капсула character controller с размерами, запечёнными по масштабу объекта.
pub fn character_capsule_shape(
    component: CharacterControllerComponent,
    scale: Vec3,
) -> Result<Shape, PhysicsSceneError> {
    let radial_scale = scale.x.abs().max(scale.z.abs());
    Ok(scale_character(component, radial_scale, scale)?.capsule()?)
}

/// Кэш форм мешей: выпуклая оболочка и треугольная сетка строятся один раз на пару
/// (путь модели, знаковый масштаб, тип формы). Записи освобождаются по пути модели.
#[derive(Clone, Debug, Default)]
pub struct ShapeCache {
    shapes: HashMap<ShapeKey, Shape>,
    terrains: HashMap<String, CachedTerrain>,
    /// Начальные чанки подгружаемых тирейнов до построения тел сцены.
    start_chunks: HashMap<String, BTreeMap<ChunkCoord, TerrainChunkShape>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ShapeKey {
    model: String,
    scale: [u32; 3],
    kind: MeshShapeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum MeshShapeKind {
    Convex,
    Triangle,
}

/// Форма столкновений одного чанка тирейна.
#[derive(Clone, Debug)]
pub struct TerrainChunkShape {
    coord: ChunkCoord,
    /// Положение поля высот относительно объекта тирейна.
    offset: DVec3,
    field: Arc<crate::HeightField>,
    /// The collision mesh rounds offsets to f32. Keep the original extrema
    /// separately for conservative server bounds, outside the field digest.
    source_y: [f64; 2],
}

/// Compact description retained after validation. The hash is of f32
/// collision geometry, distinct from the navigation height hash.
#[derive(Clone, Copy, Debug)]
pub struct TerrainFieldInfo {
    offset: DVec3,
    hash: [u8; 32],
    pub bounds: WorldBounds,
}

impl TerrainChunkShape {
    pub fn field_info(&self, desc: &TerrainDesc) -> TerrainFieldInfo {
        let mut bounds =
            WorldBounds::new(ExactPosition::from_meters(self.offset), self.field.bounds());
        let [x, z] = chunk_corner(self.coord, desc.cell_size, 1);
        bounds.min.y = bounds.min.y.min(self.source_y[0]);
        bounds.max.y = bounds.max.y.max(self.source_y[1]);
        bounds.max.x = bounds.max.x.max(x);
        bounds.max.z = bounds.max.z.max(z);
        // Re-parenting and normalizing sectors changes the order of f64
        // additions. Include their rounding error even near cancellation.
        let pad = (self.offset.abs() + bounds.min.abs() + bounds.max.abs() + DVec3::splat(4096.))
            * (16. * f64::EPSILON);
        bounds.min -= pad;
        bounds.max += pad;
        TerrainFieldInfo {
            offset: self.offset,
            hash: self.field.content_hash(),
            bounds,
        }
    }

    pub fn from_chunk(chunk: &TerrainChunk, desc: &TerrainDesc) -> Result<Self, PhysicsSceneError> {
        let coord = chunk.coord();
        let [x, z] = chunk_corner(coord, desc.cell_size, 0);
        let offsets = chunk.height_offsets();
        let source_y = [offsets.iter().min().unwrap(), offsets.iter().max().unwrap()]
            .map(|q| (f64::from(chunk.base()) + f64::from(*q)) * desc.height_step);
        Ok(Self {
            coord,
            source_y,
            offset: DVec3::new(x, f64::from(chunk.base()) * desc.height_step, z),
            field: Arc::new(crate::HeightField::from_chunk(chunk, desc)?),
        })
    }

    pub fn coord(&self) -> ChunkCoord {
        self.coord
    }
}

fn chunk_corner(coord: ChunkCoord, cell_size: f64, offset: u8) -> [f64; 2] {
    // The far edge of i32::MAX is a valid boundary, not another ChunkCoord.
    [coord.x, coord.z]
        .map(|axis| (f64::from(axis) + f64::from(offset)) * CHUNK_CELLS as f64 * cell_size)
}

#[derive(Clone, Debug)]
enum CachedTerrain {
    /// Все чанки в памяти: редактор, встроенный Play и сервер.
    Full(Vec<TerrainChunkShape>),
    /// Чанки подгружаются; известны только их области.
    Streamed(Arc<crate::TerrainIndex>),
}

/// Общие свойства тел всех чанков объекта тирейна.
#[derive(Clone, Debug)]
struct TerrainBodyTemplate {
    origin: ExactPosition,
    material: Option<PhysicsMaterial>,
    layer: u32,
}

impl TerrainBodyTemplate {
    fn body(&self, chunk: &TerrainChunkShape) -> BodyDesc {
        let mut collider = ColliderDesc::new(Shape::HeightField(chunk.field.clone()));
        if let Some(material) = self.material {
            collider.material = material;
        }
        let mut desc = BodyDesc::new(
            BodyKind::Static,
            ExactPose {
                position: self.origin.translated(chunk.offset),
                rotation: Quat::IDENTITY,
            },
            collider,
        );
        desc.layer = self.layer;
        desc
    }
}

#[derive(Clone, Debug)]
struct StreamedTerrainObject {
    path: String,
    template: TerrainBodyTemplate,
    /// Области чанков относительно объекта.
    regions: Arc<crate::TerrainIndex>,
}

enum TerrainBodies {
    Full(Vec<(ChunkCoord, BodyDesc)>),
    Streamed(StreamedTerrainObject),
}

impl TerrainBodies {
    fn body_count(&self) -> usize {
        match self {
            Self::Full(chunks) => chunks.len(),
            Self::Streamed(_) => 0,
        }
    }
}

impl ShapeCache {
    /// Caches immutable chunk geometry once per canonical virtual path.
    pub fn insert_terrain(
        &mut self,
        path: &str,
        terrain: &Terrain,
    ) -> Result<(), PhysicsSceneError> {
        if self.terrains.contains_key(path) {
            return Ok(());
        }
        let desc = terrain.desc();
        let chunks = terrain
            .chunks()
            .map(|(_, chunk)| TerrainChunkShape::from_chunk(chunk, desc))
            .collect::<Result<_, _>>()?;
        self.terrains
            .insert(path.to_owned(), CachedTerrain::Full(chunks));
        Ok(())
    }

    /// Occupancy is known before the first height page arrives.
    pub fn insert_regional_terrain(&mut self, path: &str, desc: &TerrainDesc) {
        let regions: Vec<_> = desc
            .chunks
            .iter()
            .map(|&c| {
                let [x, z] = chunk_corner(c, desc.cell_size, 0);
                let [u, v] = chunk_corner(c, desc.cell_size, 1);
                (
                    c,
                    WorldBounds {
                        min: DVec3::new(x, f64::NEG_INFINITY, z),
                        max: DVec3::new(u, f64::INFINITY, v),
                    },
                )
            })
            .collect();
        self.insert_terrain_index(path, Arc::new(crate::TerrainIndex::new(regions)));
    }
    /// Server coverage has finite bounds from the first snapshot, even
    /// after a scene switch clears the graphical range overrides.
    pub fn insert_terrain_index(&mut self, path: &str, index: Arc<crate::TerrainIndex>) {
        self.terrains
            .insert(path.to_owned(), CachedTerrain::Streamed(index));
    }

    /// Регистрирует тирейн, чьи чанки придут через `PhysicsSceneSync::insert_terrain_chunks`.
    pub fn insert_streamed_terrain(&mut self, path: &str, far: &TerrainFar) {
        if self.terrains.contains_key(path) {
            return;
        }
        let regions = far
            .chunks()
            .iter()
            .map(|chunk| {
                let [x, z] = chunk_corner(chunk.coord(), far.cell_size(), 0);
                let [next_x, next_z] = chunk_corner(chunk.coord(), far.cell_size(), 1);
                let [low, high] = chunk.height_range_q();
                let height = |value: i32| f64::from(value) * far.height_step();
                let region = WorldBounds {
                    min: DVec3::new(x, height(low), z),
                    max: DVec3::new(next_x, height(high), next_z),
                };
                (chunk.coord(), region)
            })
            .collect();
        self.insert_terrain_index(path, Arc::new(crate::TerrainIndex::new(regions)));
    }

    /// Чанки тирейна `path`, загруженные до старта сцены. Кэш хранит их только до
    /// `PhysicsSceneSync::start_streamed_terrains`.
    pub fn set_streamed_chunks(&mut self, path: &str, chunks: Vec<TerrainChunkShape>) {
        let chunks = chunks.into_iter().map(|chunk| (chunk.coord, chunk));
        self.start_chunks.insert(path.to_owned(), chunks.collect());
    }

    /// Забирает начальные чанки: дальше ими владеют тела.
    pub fn take_streamed_chunks(
        &mut self,
    ) -> HashMap<String, BTreeMap<ChunkCoord, TerrainChunkShape>> {
        std::mem::take(&mut self.start_chunks)
    }

    /// Удаляет все формы, построенные по модели `model`.
    pub fn remove_model(&mut self, model: &str) {
        self.shapes.retain(|key, _| key.model != model);
    }

    fn get_or_build(
        &mut self,
        model: &str,
        scale: Vec3,
        kind: MeshShapeKind,
        build: impl FnOnce() -> Result<Shape, PhysicsSceneError>,
    ) -> Result<Shape, PhysicsSceneError> {
        let key = ShapeKey {
            model: model.to_owned(),
            // Биты, а не значения: знак масштаба влияет на порядок обхода треугольников.
            scale: scale.to_array().map(f32::to_bits),
            kind,
        };
        if let Some(shape) = self.shapes.get(&key) {
            return Ok(shape.clone());
        }
        let shape = build()?;
        self.shapes.insert(key, shape.clone());
        Ok(shape)
    }
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<ShapeCache>();
};

/// Строит описание тела одного объекта мира. `None`, если у объекта нет коллайдера и
/// character controller. Общая для [`PhysicsSceneDesc::from_world`] и вставки объектов.
fn scene_body(
    world: &World,
    object: &WorldObject,
    models: &HashMap<&str, &ModelGeometry>,
    cache: &mut ShapeCache,
) -> Result<Option<PhysicsSceneBody>, PhysicsSceneError> {
    if object.terrain.is_some() {
        check_terrain_components(object)?;
        return Ok(None);
    }
    let Some(collider) = object.collider.clone() else {
        if object.character_controller.is_none() {
            return Ok(None);
        }
        let transform = object_world_transform(world, object.handle)?;
        let settings = object
            .character_controller
            .expect("checked character controller presence");
        if object.parent.is_some() {
            return Err(PhysicsSceneError::CharacterObjectMustBeRoot(object.handle));
        }
        if object.rigid_body.is_some() {
            return Err(PhysicsSceneError::ConflictingComponents(object.handle));
        }
        let radial_scale = transform.scale.x.abs().max(transform.scale.z.abs());
        let controller = scale_character(settings, radial_scale, transform.scale)?;
        let shape = controller.capsule()?;
        let mut desc = BodyDesc::new(
            BodyKind::Kinematic,
            upright_character_pose(transform.pose),
            ColliderDesc::new(shape),
        );
        desc.character_controller = true;
        desc.layer = u32::from(object.layer);
        return Ok(Some(PhysicsSceneBody {
            object: object.handle,
            desc,
            character_controller: Some(controller),
        }));
    };

    if object.character_controller.is_some() {
        return Err(PhysicsSceneError::ConflictingComponents(object.handle));
    }
    let transform = object_world_transform(world, object.handle)?;
    let rigid_body = object.rigid_body;
    let kind = rigid_body.map_or(BodyKind::Static, body_kind);
    if kind == BodyKind::Dynamic && object.parent.is_some() {
        return Err(PhysicsSceneError::DynamicObjectMustBeRoot(object.handle));
    }
    let material = collider_material(&collider)?;
    let shape = build_shape(
        collider.clone(),
        transform.scale,
        object.mesh_renderer.as_ref(),
        models,
        cache,
    )?;
    let mut collider_desc = ColliderDesc::new(shape);
    collider_desc.offset = Vec3::from_array(collider.offset) * transform.scale;
    collider_desc.trigger = collider.trigger;
    collider_desc.material = material;
    let mut desc = BodyDesc::new(kind, transform.pose, collider_desc);
    desc.layer = u32::from(object.layer);
    apply_rigid_body(&mut desc, rigid_body);
    Ok(Some(PhysicsSceneBody {
        object: object.handle,
        desc,
        character_controller: None,
    }))
}

fn check_terrain_components(object: &WorldObject) -> Result<(), PhysicsSceneError> {
    if object.collider.is_some()
        || object.rigid_body.is_some()
        || object.character_controller.is_some()
    {
        return Err(PhysicsSceneError::ConflictingComponents(object.handle));
    }
    Ok(())
}

fn terrain_template<'a>(
    world: &World,
    object: &WorldObject,
    cache: &'a ShapeCache,
) -> Result<Option<(&'a CachedTerrain, TerrainBodyTemplate)>, PhysicsSceneError> {
    check_terrain_components(object)?;
    let terrain = object.terrain.as_ref().expect("terrain object");
    if !terrain.collides {
        return Ok(None);
    }
    let material = match (&terrain.physics_material, terrain.resolved_material) {
        (Some(_), Some(settings)) => Some(physics_material(settings)),
        (Some(path), None) => {
            return Err(PhysicsSceneError::UnresolvedPhysicsMaterial(
                path.as_str().to_owned(),
            ));
        }
        (None, _) => None,
    };
    let cached = cache
        .terrains
        .get(terrain.terrain.as_str())
        .ok_or_else(|| PhysicsSceneError::MissingTerrain(terrain.terrain.as_str().to_owned()))?;
    let template = TerrainBodyTemplate {
        origin: object_world_transform(world, object.handle)?.pose.position,
        material,
        layer: u32::from(object.layer),
    };
    Ok(Some((cached, template)))
}

fn terrain_bodies(
    world: &World,
    object: &WorldObject,
    cache: &ShapeCache,
) -> Result<TerrainBodies, PhysicsSceneError> {
    let Some((cached, template)) = terrain_template(world, object, cache)? else {
        return Ok(TerrainBodies::Full(Vec::new()));
    };
    Ok(match cached {
        CachedTerrain::Full(chunks) => TerrainBodies::Full(
            chunks
                .iter()
                .map(|chunk| (chunk.coord, template.body(chunk)))
                .collect(),
        ),
        CachedTerrain::Streamed(regions) => TerrainBodies::Streamed(StreamedTerrainObject {
            path: object.terrain.as_ref().unwrap().terrain.as_str().to_owned(),
            template,
            regions: regions.clone(),
        }),
    })
}

/// Дайджест рельефа, с которым сталкивается физика; `None`, если таких тел нет.
///
/// Считается по тем же описаниям тел, из которых строится мир: позиция чанка, сетка высот, слой,
/// физический материал и активность объекта. Тирейн без `collides`, слои текстур и растительность
/// не входят. Порядок объектов и чанков на результат не влияет. Вызывать после разрешения
/// физических материалов мира; отсутствующий в кэше тирейн — ошибка.
pub fn terrain_digest(
    world: &World,
    cache: &ShapeCache,
) -> Result<Option<[u8; 32]>, PhysicsSceneError> {
    terrain_digest_with(world, cache, |path, _| {
        Err(PhysicsSceneError::MissingTerrain(path.to_owned()))
    })
}

/// В потоковом режиме читает геометрию по одному чанку независимо от положения камеры.
pub fn terrain_digest_with(
    world: &World,
    cache: &ShapeCache,
    mut load: impl FnMut(&str, ChunkCoord) -> Result<TerrainChunkShape, PhysicsSceneError>,
) -> Result<Option<[u8; 32]>, PhysicsSceneError> {
    let mut fields = HashMap::new();
    let mut bodies = Vec::new();
    for object in world
        .objects()
        .iter()
        .filter(|object| object.terrain.is_some())
    {
        let active = world.active_in_hierarchy(object.handle) == Some(true);
        let path = object.terrain.as_ref().unwrap().terrain.as_str();
        let mut record = |coord, desc: BodyDesc| {
            let Shape::HeightField(field) = &desc.collider.shape else {
                unreachable!("terrain body without a height field");
            };
            let material = desc.collider.material;
            let mut body = Vec::with_capacity(64);
            body.extend_from_slice(
                fields
                    .entry((path, coord))
                    .or_insert_with(|| field.content_hash()),
            );
            desc.pose.position.append_bytes(&mut body);
            for value in [
                material.static_friction,
                material.dynamic_friction,
                material.bounciness,
            ] {
                // `+ 0.0` приводит -0.0 к 0.0: для физики это одно значение.
                body.extend_from_slice(&(value + 0.0).to_le_bytes());
            }
            body.push(material.friction_combine as u8);
            body.push(material.bounce_combine as u8);
            body.extend_from_slice(&desc.layer.to_le_bytes());
            body.push(u8::from(active));
            bodies.push(body);
        };
        match terrain_bodies(world, object, cache)? {
            TerrainBodies::Full(chunks) => {
                for (coord, desc) in chunks {
                    record(coord, desc);
                }
            }
            TerrainBodies::Streamed(stream) => {
                for &(coord, _) in stream.regions.iter() {
                    record(coord, stream.template.body(&load(path, coord)?));
                }
            }
        }
    }
    if bodies.is_empty() {
        return Ok(None);
    }
    bodies.sort_unstable();
    let mut hasher = blake3::Hasher::new_derive_key("RVE terrain physics digest v1");
    for body in &bodies {
        hasher.update(body);
    }
    Ok(Some(*hasher.finalize().as_bytes()))
}

/// Материал коллайдера: разрешённый `.rvephysmat`, если он задан, иначе инлайн-поля. Загрузчик
/// сцены и префабов читает файл до построения физики; если файл не разрешён, это ошибка, а не
/// молчаливый переход к значениям по умолчанию.
fn collider_material(collider: &ColliderComponent) -> Result<PhysicsMaterial, PhysicsSceneError> {
    match (&collider.material, &collider.resolved_material) {
        (Some(_), Some(settings)) => Ok(physics_material(*settings)),
        (Some(path), None) => Err(PhysicsSceneError::UnresolvedPhysicsMaterial(
            path.as_str().to_owned(),
        )),
        (None, _) => Ok(PhysicsMaterial::from_friction_restitution(
            collider.friction,
            collider.restitution,
        )),
    }
}

fn physics_material(settings: PhysicsMaterialSettings) -> PhysicsMaterial {
    PhysicsMaterial {
        static_friction: settings.static_friction,
        dynamic_friction: settings.dynamic_friction,
        bounciness: settings.bounciness,
        friction_combine: combine_mode(settings.friction_combine),
        bounce_combine: combine_mode(settings.bounce_combine),
    }
}

fn combine_mode(mode: SceneCombineMode) -> CombineMode {
    match mode {
        SceneCombineMode::Average => CombineMode::Average,
        SceneCombineMode::Minimum => CombineMode::Minimum,
        SceneCombineMode::Multiply => CombineMode::Multiply,
        SceneCombineMode::Maximum => CombineMode::Maximum,
    }
}

fn model_index(
    model_geometry: &[ModelGeometry],
) -> Result<HashMap<&str, &ModelGeometry>, PhysicsSceneError> {
    let mut models = HashMap::with_capacity(model_geometry.len());
    for model in model_geometry {
        if models.insert(model.path.as_str(), model).is_some() {
            return Err(PhysicsSceneError::ModelPathRepeated(model.path.clone()));
        }
    }
    Ok(models)
}

fn build_shape(
    component: ColliderComponent,
    scale: Vec3,
    mesh_renderer: Option<&engine_scene::MeshRenderer>,
    models: &HashMap<&str, &ModelGeometry>,
    cache: &mut ShapeCache,
) -> Result<Shape, PhysicsSceneError> {
    Ok(match component.shape {
        ColliderShape::Box | ColliderShape::Sphere | ColliderShape::Capsule => {
            primitive_collider_shape(component, scale)?
        }
        ColliderShape::ConvexMesh => {
            let geometry = model_geometry(mesh_renderer, models)?;
            cache.get_or_build(&geometry.path, scale, MeshShapeKind::Convex, || {
                let mut vertices = Vec::new();
                for mesh in &geometry.meshes {
                    vertices.extend(mesh.positions.iter().map(|position| *position * scale));
                }
                Ok(Shape::ConvexHull(std::sync::Arc::new(Hull::from_points(
                    &vertices,
                )?)))
            })?
        }
        ColliderShape::TriangleMesh => {
            let geometry = model_geometry(mesh_renderer, models)?;
            cache.get_or_build(&geometry.path, scale, MeshShapeKind::Triangle, || {
                let (vertices, triangles) = triangle_geometry(geometry, scale)?;
                Ok(Shape::TriMesh(std::sync::Arc::new(TriMesh::new(
                    vertices, triangles,
                )?)))
            })?
        }
    })
}

fn model_geometry<'a>(
    mesh_renderer: Option<&engine_scene::MeshRenderer>,
    models: &'a HashMap<&str, &'a ModelGeometry>,
) -> Result<&'a ModelGeometry, PhysicsSceneError> {
    let Some(renderer) = mesh_renderer else {
        return Err(PhysicsSceneError::InvalidModelGeometry(
            "missing mesh_renderer".to_owned(),
        ));
    };
    let path = renderer.model.as_str();
    models
        .get(path)
        .copied()
        .ok_or_else(|| PhysicsSceneError::MissingModelGeometry(path.to_owned()))
}

fn triangle_geometry(
    geometry: &ModelGeometry,
    scale: Vec3,
) -> Result<(Vec<Vec3>, Vec<[u32; 3]>), PhysicsSceneError> {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for mesh in &geometry.meshes {
        let (indices, remainder) = mesh.indices.as_chunks::<3>();
        if !remainder.is_empty() {
            return Err(PhysicsSceneError::InvalidModelGeometry(
                geometry.path.clone(),
            ));
        }
        let base = u32::try_from(vertices.len())
            .map_err(|_| PhysicsSceneError::InvalidModelGeometry(geometry.path.clone()))?;
        if mesh
            .indices
            .iter()
            .any(|index| *index as usize >= mesh.positions.len())
        {
            return Err(PhysicsSceneError::InvalidModelGeometry(
                geometry.path.clone(),
            ));
        }
        for indices in indices {
            let first = base
                .checked_add(indices[0])
                .ok_or_else(|| PhysicsSceneError::InvalidModelGeometry(geometry.path.clone()))?;
            let second = base
                .checked_add(indices[1])
                .ok_or_else(|| PhysicsSceneError::InvalidModelGeometry(geometry.path.clone()))?;
            let third = base
                .checked_add(indices[2])
                .ok_or_else(|| PhysicsSceneError::InvalidModelGeometry(geometry.path.clone()))?;
            triangles.push([first, second, third]);
        }
        vertices.extend(mesh.positions.iter().map(|position| *position * scale));
    }
    if vertices.is_empty() || triangles.is_empty() {
        return Err(PhysicsSceneError::InvalidModelGeometry(
            geometry.path.clone(),
        ));
    }
    Ok((vertices, triangles))
}

#[cfg(test)]
mod tests {
    use super::{
        ModelGeometry, ModelMesh, PhysicsSceneDesc, PhysicsSceneSync, PhysicsSceneSyncError,
        ShapeCache, character_capsule_shape, primitive_collider_shape,
    };
    use super::{terrain_bodies, terrain_digest};
    use crate::BodyDesc;
    use crate::world::{BodyChange, BodyHandle, BodyKind, PhysicsCommand, StepDriver};
    use crate::{
        CombineMode, GeometryError, PhysicsMaterial, PhysicsSceneError, Pose, Ray, Shape, raycast,
    };
    use engine_files::VirtualPath;
    use engine_scene::{
        ColliderComponent, ColliderShape, LocalTransform, ObjectHandle, PrefabTemplate,
        RigidBodyComponent, RigidBodyKind, SceneDocument, SpawnOptions, World,
    };
    use engine_terrain::{ChunkCoord, Terrain};
    use glam::{Quat, Vec3};
    use std::sync::Arc;

    const CAMERA: &str = "[[objects]]\nid='camera'\n[objects.camera]\n";
    const CUBE_MESH: &[Vec3] = &[
        Vec3::new(-0.5, -0.5, -0.5),
        Vec3::new(0.5, -0.5, -0.5),
        Vec3::new(0.5, 0.5, -0.5),
        Vec3::new(-0.5, 0.5, -0.5),
        Vec3::new(-0.5, -0.5, 0.5),
        Vec3::new(0.5, -0.5, 0.5),
        Vec3::new(0.5, 0.5, 0.5),
        Vec3::new(-0.5, 0.5, 0.5),
    ];
    const CUBE_INDICES: &[u32] = &[
        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 3, 7, 6, 3, 6, 2, 0, 4, 7, 0, 7, 3,
        1, 2, 6, 1, 6, 5,
    ];

    fn world(text: &str) -> World {
        World::from_document(&SceneDocument::parse("physics-test.rvescene", text).unwrap()).unwrap()
    }

    fn cube_model() -> ModelGeometry {
        ModelGeometry {
            path: "models/cube.fbx".to_owned(),
            meshes: vec![ModelMesh {
                positions: CUBE_MESH.to_vec(),
                indices: CUBE_INDICES.to_vec(),
            }],
        }
    }

    fn desc(world: &World, models: &[ModelGeometry]) -> PhysicsSceneDesc {
        PhysicsSceneDesc::from_world(world, models, Vec3::ZERO, 60, 8).unwrap()
    }

    #[test]
    fn inactive_objects_and_their_children_get_no_body_at_load() {
        let scene = world(
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n\
[[objects]]\nid = \"hidden\"\nactive = false\n[objects.collider]\n\
[[objects]]\nid = \"hidden_child\"\nparent = \"hidden\"\n[objects.collider]\n\
[[objects]]\nid = \"shown\"\n[objects.collider]\n",
        );
        let description = desc(&scene, &[]);
        let bodies: Vec<_> = description.bodies.iter().map(|body| body.object).collect();
        assert_eq!(bodies, [scene.handle("shown").unwrap()]);
    }

    #[test]
    fn scene_builds_convex_hull_and_triangle_mesh_from_base_model_geometry() {
        let scene = world(&format!(
            "{CAMERA}\n[[assets]]\npath='/models/cube.fbx'\n\
             [[objects]]\nid='hull'\n[objects.mesh_renderer]\nmodel='/models/cube.fbx'\n\
             [objects.collider]\nshape='convex_mesh'\n\
             [[objects]]\nid='floor'\n[objects.transform]\nposition=[0,-2,0]\n\
             [objects.mesh_renderer]\nmodel='/models/cube.fbx'\n\
             [objects.collider]\nshape='triangle_mesh'\n"
        ));
        let descriptor = desc(&scene, &[cube_model()]);
        assert_eq!(descriptor.bodies.len(), 2);
        assert!(matches!(
            descriptor.bodies[0].desc.collider.shape,
            Shape::ConvexHull(_)
        ));
        let Shape::TriMesh(mesh) = &descriptor.bodies[1].desc.collider.shape else {
            panic!("expected triangle mesh")
        };
        assert_eq!(mesh.triangles().len(), 12);
    }

    #[test]
    fn negative_root_scale_reflects_offsets_hulls_and_triangle_meshes() {
        let scene = world(&format!(
            "{CAMERA}\n[[assets]]\npath='/models/asymmetric.fbx'\n\
             [[objects]]\nid='offset'\n[objects.transform]\nscale=[-1,1,1]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[0.25,0.25,0.25]\noffset=[1,0,0]\n\
             [[objects]]\nid='hull'\n[objects.transform]\nscale=[-1,1,1]\n\
             [objects.mesh_renderer]\nmodel='/models/asymmetric.fbx'\n\
             [objects.collider]\nshape='convex_mesh'\n\
             [[objects]]\nid='mesh'\n[objects.transform]\nscale=[-1,1,1]\n\
             [objects.mesh_renderer]\nmodel='/models/asymmetric.fbx'\n\
             [objects.collider]\nshape='triangle_mesh'\n"
        ));
        let model = ModelGeometry {
            path: "models/asymmetric.fbx".to_owned(),
            meshes: vec![ModelMesh {
                positions: vec![
                    Vec3::ZERO,
                    Vec3::new(2.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 0.0, 1.0),
                ],
                indices: vec![0, 1, 2],
            }],
        };
        let descriptor = desc(&scene, &[model]);
        assert_eq!(descriptor.bodies[0].desc.collider.offset, -Vec3::X);
        let hull = &descriptor.bodies[1].desc.collider.shape;
        let triangle_mesh = &descriptor.bodies[2].desc.collider.shape;
        let left_ray = Ray::new(Vec3::new(-0.5, 0.2, 2.0), -Vec3::Z, 4.0).unwrap();
        let right_ray = Ray::new(Vec3::new(0.5, 0.2, 2.0), -Vec3::Z, 4.0).unwrap();

        assert!(raycast(&left_ray, hull, Pose::IDENTITY).unwrap().is_some());
        assert!(raycast(&right_ray, hull, Pose::IDENTITY).unwrap().is_none());
        assert!(
            raycast(&left_ray, triangle_mesh, Pose::IDENTITY)
                .unwrap()
                .is_some()
        );
        assert!(
            raycast(&right_ray, triangle_mesh, Pose::IDENTITY)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn missing_and_degenerate_model_geometry_are_errors() {
        let scene = world(&format!(
            "{CAMERA}\n[[assets]]\npath='/models/cube.fbx'\n\
             [[objects]]\nid='hull'\n[objects.mesh_renderer]\nmodel='/models/cube.fbx'\n\
             [objects.collider]\nshape='convex_mesh'\n"
        ));
        assert!(matches!(
            PhysicsSceneDesc::from_world(&scene, &[], Vec3::ZERO, 60, 8),
            Err(super::PhysicsSceneError::MissingModelGeometry(_))
        ));

        let flat = ModelGeometry {
            path: "models/cube.fbx".to_owned(),
            meshes: vec![ModelMesh {
                positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y],
                indices: vec![0, 1, 2],
            }],
        };
        assert!(matches!(
            PhysicsSceneDesc::from_world(&scene, &[flat], Vec3::ZERO, 60, 8),
            Err(super::PhysicsSceneError::Geometry(
                crate::GeometryError::DegenerateHull
            ))
        ));

        let invalid_triangles = ModelGeometry {
            path: "models/cube.fbx".to_owned(),
            meshes: vec![ModelMesh {
                positions: CUBE_MESH.to_vec(),
                indices: vec![0, 1, 99],
            }],
        };
        let triangle_scene = world(&format!(
            "{CAMERA}\n[[assets]]\npath='/models/cube.fbx'\n\
             [[objects]]\nid='mesh'\n[objects.mesh_renderer]\nmodel='/models/cube.fbx'\n\
             [objects.collider]\nshape='triangle_mesh'\n"
        ));
        assert!(matches!(
            PhysicsSceneDesc::from_world(&triangle_scene, &[invalid_triangles], Vec3::ZERO, 60, 8),
            Err(super::PhysicsSceneError::InvalidModelGeometry(_))
        ));
    }

    #[test]
    fn collider_under_rotated_nonuniform_parent_uses_finite_cached_world_pose() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='parent'\n\
             [objects.transform]\nrotation=[0,30,0]\nscale=[2,1,0.5]\n\
             [[objects]]\nid='floor'\nparent='parent'\n\
             [objects.transform]\nrotation=[0,45,0]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[0.5,0.5,0.5]\n"
        ));
        let descriptor = desc(&scene, &[]);
        let collider = &descriptor.bodies[0].desc.collider;
        let Shape::Box { half_extents } = &collider.shape else {
            panic!("expected box")
        };
        assert!(half_extents.is_finite());
        assert!((half_extents.x - 0.625).abs() < 1.0e-5, "{half_extents:?}");
        assert!((half_extents.y - 0.5).abs() < 1.0e-5, "{half_extents:?}");
        assert!((half_extents.z - 0.625).abs() < 1.0e-5, "{half_extents:?}");
        assert!(descriptor.bodies[0].desc.pose.rotation.is_finite());
        assert!(
            descriptor.bodies[0]
                .desc
                .pose
                .rotation
                .dot(
                    scene
                        .world_rotation(scene.handle("floor").unwrap())
                        .unwrap()
                )
                .abs()
                > 0.999_99
        );

        let (_, bindings) = descriptor.clone().build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let collapsed_parent = scene.handle("parent").unwrap();
        scene
            .set_local_transform(
                collapsed_parent,
                LocalTransform {
                    scale: Vec3::ZERO,
                    ..*scene.local_transform(collapsed_parent).unwrap()
                },
            )
            .unwrap();
        scene.recalculate_world_matrices();
        assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
        assert!(
            scene
                .world_matrix(scene.handle("floor").unwrap())
                .unwrap()
                .is_finite()
        );
        let zero_scale = PhysicsSceneDesc::from_world(&scene, &[], Vec3::ZERO, 60, 8);
        assert!(matches!(
            zero_scale,
            Err(super::PhysicsSceneError::InvalidObjectTransform(_))
        ));
    }

    #[test]
    fn world_sync_handles_zero_scale_without_decomposition_or_false_teleport() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='box'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='dynamic'\n"
        ));
        let descriptor = desc(&scene, &[]);
        let (_, bindings) = descriptor.build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let handle = scene.handle("box").unwrap();
        scene
            .set_local_transform(
                handle,
                LocalTransform {
                    scale: Vec3::ZERO,
                    ..*scene.local_transform(handle).unwrap()
                },
            )
            .unwrap();
        assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
        let rotation = scene.world_rotation(handle).unwrap();
        assert!(rotation.is_finite());
        assert!(scene.world_matrix(handle).unwrap().is_finite());
    }

    #[test]
    fn dynamic_physics_pose_updates_root_and_children_then_syncs_without_teleport() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='box'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='dynamic'\n\
             [[objects]]\nid='child'\nparent='box'\n\
             [objects.transform]\nposition=[0,1,0]\n"
        ));
        let descriptor = desc(&scene, &[]);
        let (driver, bindings) = descriptor.build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let body = sync.bindings()[0].body;
        sync.apply_physics_poses(
            &mut scene,
            &[(
                body,
                Pose::new(Vec3::new(3.0, 2.0, 0.0), Quat::IDENTITY)
                    .unwrap()
                    .into(),
            )],
        )
        .unwrap();
        assert_eq!(
            scene
                .world_matrix(scene.handle("child").unwrap())
                .unwrap()
                .w_axis
                .truncate(),
            Vec3::new(3.0, 3.0, 0.0)
        );
        assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
        assert_eq!(driver.world().body_pose(body).unwrap().position, Vec3::ZERO);
    }

    /// Сцена с одним коробом заданного типа тела. Скрипт меняет тип через World, а команду
    /// `SetBodyProperties` в том же кадре шлёт перед командами синхронизации, как рантайм.
    fn boxed_body_scene(kind: &str) -> (World, PhysicsSceneSync, StepDriver) {
        let scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='box'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='{kind}'\n"
        ));
        let (driver, bindings) =
            PhysicsSceneDesc::from_world(&scene, &[], Vec3::new(0.0, -9.81, 0.0), 60, 8)
                .unwrap()
                .build()
                .unwrap();
        let sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        (scene, sync, driver)
    }

    fn script_kind_command(body: BodyHandle, kind: BodyKind) -> PhysicsCommand {
        PhysicsCommand::SetBodyProperties {
            body,
            kind,
            mass: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            ccd: Default::default(),
            gravity_scale: 1.0,
            lock_rotation: false,
        }
    }

    fn set_rigid_kind(scene: &mut World, object: ObjectHandle, kind: RigidBodyKind) {
        scene
            .set_rigid_body(
                object,
                RigidBodyComponent {
                    kind,
                    ..RigidBodyComponent::default()
                },
            )
            .unwrap();
    }

    #[test]
    fn kinematic_to_dynamic_script_change_moves_body_with_physics() {
        let (mut scene, mut sync, mut driver) = boxed_body_scene("kinematic");
        let object = scene.handle("box").unwrap();
        let body = sync.bindings()[0].body;
        set_rigid_kind(&mut scene, object, RigidBodyKind::Dynamic);

        let mut frame = vec![script_kind_command(body, BodyKind::Dynamic)];
        frame.extend(sync.sync_world_commands(&mut scene).unwrap());
        let result = driver.advance_step(1.0 / 60.0, frame).unwrap();
        sync.apply_physics_poses(&mut scene, &result.poses).unwrap();
        for _ in 0..30 {
            let result = driver.advance_step(1.0 / 60.0, []).unwrap();
            sync.apply_physics_poses(&mut scene, &result.poses).unwrap();
        }

        assert!(scene.world_matrix(object).unwrap().w_axis.y < 0.0);
    }

    #[test]
    fn kinematic_to_static_then_move_teleports_without_kinematic_target() {
        let (mut scene, mut sync, mut driver) = boxed_body_scene("kinematic");
        let object = scene.handle("box").unwrap();
        let body = sync.bindings()[0].body;
        set_rigid_kind(&mut scene, object, RigidBodyKind::Static);
        scene
            .set_local_transform(
                object,
                LocalTransform {
                    position: Vec3::new(2.0, 0.0, 0.0),
                    ..*scene.local_transform(object).unwrap()
                },
            )
            .unwrap();

        let commands = sync.sync_world_commands(&mut scene).unwrap();
        assert!(matches!(
            commands.as_slice(),
            [PhysicsCommand::Teleport { body: moved, .. }] if *moved == body
        ));
        let mut frame = vec![script_kind_command(body, BodyKind::Static)];
        frame.extend(commands);
        driver.advance_step(1.0 / 60.0, frame).unwrap();

        assert_eq!(
            driver.world().body_pose(body).unwrap().position,
            Vec3::new(2.0, 0.0, 0.0)
        );
    }

    #[test]
    fn dynamic_to_kinematic_move_uses_kinematic_target() {
        let (mut scene, mut sync, mut driver) = boxed_body_scene("dynamic");
        let object = scene.handle("box").unwrap();
        let body = sync.bindings()[0].body;
        set_rigid_kind(&mut scene, object, RigidBodyKind::Kinematic);
        scene
            .set_local_transform(
                object,
                LocalTransform {
                    position: Vec3::new(2.0, 0.0, 0.0),
                    ..*scene.local_transform(object).unwrap()
                },
            )
            .unwrap();

        let commands = sync.sync_world_commands(&mut scene).unwrap();
        assert!(matches!(
            commands.as_slice(),
            [PhysicsCommand::KinematicTarget { body: moved, .. }] if *moved == body
        ));
        let mut frame = vec![script_kind_command(body, BodyKind::Kinematic)];
        frame.extend(commands);
        driver.advance_step(1.0 / 60.0, frame).unwrap();
    }

    #[test]
    fn primitive_helpers_bake_signed_scale_like_scene_build() {
        let box_component = ColliderComponent {
            shape: ColliderShape::Box,
            half_extents: [1.0, 2.0, 3.0],
            ..ColliderComponent::default()
        };
        assert_eq!(
            primitive_collider_shape(box_component, Vec3::new(-2.0, 0.5, -1.0)).unwrap(),
            Shape::Box {
                half_extents: Vec3::new(2.0, 1.0, 3.0)
            }
        );
        let sphere = ColliderComponent {
            shape: ColliderShape::Sphere,
            radius: 1.0,
            ..ColliderComponent::default()
        };
        assert_eq!(
            primitive_collider_shape(sphere, Vec3::new(1.0, -3.0, 2.0)).unwrap(),
            Shape::Sphere { radius: 3.0 }
        );
        let capsule = ColliderComponent {
            shape: ColliderShape::Capsule,
            radius: 0.5,
            height: 2.0,
            ..ColliderComponent::default()
        };
        assert_eq!(
            primitive_collider_shape(capsule, Vec3::new(2.0, -3.0, -1.0)).unwrap(),
            Shape::Capsule {
                radius: 1.0,
                height: 6.0
            }
        );
        let mesh = ColliderComponent {
            shape: ColliderShape::TriangleMesh,
            ..ColliderComponent::default()
        };
        assert!(primitive_collider_shape(mesh, Vec3::ONE).is_err());

        let controller = engine_scene::CharacterControllerComponent::default();
        assert_eq!(
            character_capsule_shape(controller, Vec3::new(2.0, 0.5, 1.0)).unwrap(),
            Shape::Capsule {
                radius: 0.7,
                height: 0.55
            }
        );
    }

    #[test]
    fn dynamic_scene_box_can_sleep_without_repeated_sync_commands() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='floor'\n\
             [objects.transform]\nposition=[0,-0.5,0]\n\
             [objects.collider]\nshape='box'\nhalf_extents=[5,0.5,5]\n\
             [[objects]]\nid='box'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='dynamic'\n"
        ));
        let descriptor =
            PhysicsSceneDesc::from_world(&scene, &[], Vec3::new(0.0, -9.81, 0.0), 60, 8).unwrap();
        let (mut driver, bindings) = descriptor.build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let dynamic = sync.bindings()[1].body;
        for _ in 0..120 {
            let result = driver.advance_step(1.0 / 60.0, []).unwrap();
            sync.apply_physics_poses(&mut scene, &result.poses).unwrap();
            assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
        }
        assert!(driver.world().body_is_sleeping(dynamic).unwrap());
    }

    #[test]
    fn built_scene_bindings_preserve_static_dynamic_kinematic_and_character_kinds() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='static'\n\
             [objects.collider]\nshape='box'\n\
             [[objects]]\nid='kinematic'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='kinematic'\n\
             [[objects]]\nid='dynamic'\n\
             [objects.collider]\nshape='sphere'\n\
             [objects.rigid_body]\nkind='dynamic'\n\
             [[objects]]\nid='character'\n\
             [objects.character_controller]\n"
        ));
        let (driver, bindings) = desc(&scene, &[]).build().unwrap();
        assert_eq!(bindings[0].kind, BodyKind::Static);
        assert_eq!(bindings[1].kind, BodyKind::Kinematic);
        assert_eq!(bindings[2].kind, BodyKind::Dynamic);
        assert_eq!(bindings[3].kind, BodyKind::Kinematic);
        assert!(bindings[3].character_controller.is_some());
        assert_eq!(
            driver.world().body_pose(bindings[3].body).unwrap().position,
            Vec3::ZERO
        );

        let mut sync = PhysicsSceneSync::new(&scene, bindings.clone()).unwrap();
        let initial = sync.sync_world_commands(&mut scene).unwrap();
        assert_eq!(initial.len(), 1);
        assert!(matches!(
            initial[0],
            PhysicsCommand::KinematicTarget { body, .. } if body == bindings[3].body
        ));
        for (id, x) in [("static", 1.0), ("kinematic", 2.0), ("dynamic", 3.0)] {
            let handle = scene.handle(id).unwrap();
            let mut transform = *scene.local_transform(handle).unwrap();
            transform.position.x = x;
            scene.set_local_transform(handle, transform).unwrap();
        }
        let changed = sync.sync_world_commands(&mut scene).unwrap();
        assert_eq!(changed.len(), 4);
        assert!(matches!(
            changed[0],
            PhysicsCommand::Teleport { body, .. } if body == bindings[0].body
        ));
        assert!(matches!(
            changed[1],
            PhysicsCommand::KinematicTarget { body, .. } if body == bindings[1].body
        ));
        assert!(matches!(
            changed[2],
            PhysicsCommand::Teleport { body, .. } if body == bindings[2].body
        ));
        assert!(matches!(
            changed[3],
            PhysicsCommand::KinematicTarget { body, .. } if body == bindings[3].body
        ));
    }

    #[test]
    fn pose_comparison_treats_quaternion_signs_as_equivalent() {
        let first = Pose::new(Vec3::ONE, Quat::from_rotation_y(0.7)).unwrap();
        let second = Pose::new(Vec3::ONE, -first.rotation).unwrap();
        assert!(!super::pose_changed(first.into(), second.into()));
    }

    const BALL_PREFAB: &str = "[[objects]]\nid = \"root\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\n\
[objects.rigid_body]\nkind = \"dynamic\"\nmass = 1.0\n";

    fn prefab(text: &str) -> PrefabTemplate {
        let path = VirtualPath::parse("prefabs/unit.rveprefab").unwrap();
        let mut read = |_: &VirtualPath| -> Result<String, String> { Ok(text.to_owned()) };
        PrefabTemplate::load(&path, &mut read).unwrap()
    }

    /// Создаёт экземпляр однообъектного префаба и возвращает его хендл.
    fn spawn_one(world: &mut World, template: &PrefabTemplate, position: Vec3) -> ObjectHandle {
        let reserved = vec![world.reserve_object()];
        let options = SpawnOptions {
            position: Some(position.into()),
            ..SpawnOptions::default()
        };
        world.spawn(reserved, template, options).unwrap()[0]
    }

    fn insert_body(change: &BodyChange) -> (BodyHandle, &crate::BodyDesc) {
        match change {
            BodyChange::Insert { handle, desc } => (*handle, desc),
            other => panic!("expected an insertion, got {other:?}"),
        }
    }

    #[test]
    fn unbound_objects_skips_objects_that_already_have_a_body() {
        let scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='ball'\n[objects.collider]\n"
        ));
        let ball = scene.handle("ball").unwrap();
        let camera = scene.handle("camera").unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();
        sync.insert_objects(&scene, &[ball], &[], &mut cache)
            .unwrap();

        assert_eq!(sync.unbound_objects(&[ball, camera]), [camera]);
        assert!(sync.unbound_objects(&[ball]).is_empty());
    }

    #[test]
    fn inserted_objects_inactive_in_the_hierarchy_get_no_body_until_activated() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='hidden'\nactive=false\n[objects.collider]\n\
             [[objects]]\nid='hidden_child'\nparent='hidden'\n[objects.collider]\n"
        ));
        let hidden = scene.handle("hidden").unwrap();
        let hidden_child = scene.handle("hidden_child").unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();

        let changes = sync
            .insert_objects(&scene, &[hidden, hidden_child], &[], &mut cache)
            .unwrap();
        assert!(changes.is_empty(), "{changes:?}");
        assert!(sync.bindings().is_empty());

        scene.set_active(hidden, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[hidden, hidden_child], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(sync.bindings().len(), 2);
    }

    #[test]
    fn shape_cache_reuses_hulls_per_model_and_scale_and_forgets_removed_models() {
        let mut scene = world(CAMERA);
        let hull = prefab(
            "[[assets]]\npath = \"/models/cube.fbx\"\n[[objects]]\nid = \"root\"\n\
             [objects.mesh_renderer]\nmodel = \"/models/cube.fbx\"\n\
             [objects.collider]\nshape = \"convex_mesh\"\n",
        );
        let first = spawn_one(&mut scene, &hull, Vec3::ZERO);
        let second = spawn_one(&mut scene, &hull, Vec3::X * 3.0);
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();
        let changes = sync
            .insert_objects(&scene, &[first, second], &[cube_model()], &mut cache)
            .unwrap();
        let [first_change, second_change] = changes.as_slice() else {
            panic!("expected two insertions")
        };
        let (_, first_desc) = insert_body(first_change);
        let (_, second_desc) = insert_body(second_change);
        let (Shape::ConvexHull(first_hull), Shape::ConvexHull(second_hull)) =
            (&first_desc.collider.shape, &second_desc.collider.shape)
        else {
            panic!("expected convex hulls")
        };
        assert!(Arc::ptr_eq(first_hull, second_hull));

        cache.remove_model("models/cube.fbx");
        let third = spawn_one(&mut scene, &hull, Vec3::X * 6.0);
        let changes = sync
            .insert_objects(&scene, &[third], &[cube_model()], &mut cache)
            .unwrap();
        let (_, third_desc) = insert_body(&changes[0]);
        let Shape::ConvexHull(rebuilt) = &third_desc.collider.shape else {
            panic!("expected a convex hull")
        };
        assert!(!Arc::ptr_eq(first_hull, rebuilt));
    }

    #[test]
    fn spawned_objects_get_bodies_by_handle_and_removals_keep_exit_owners_for_one_result() {
        let mut scene = world(CAMERA);
        let ball = prefab(BALL_PREFAB);
        let camera = scene.handle("camera").unwrap();
        let first = spawn_one(&mut scene, &ball, Vec3::ZERO);
        let second = spawn_one(&mut scene, &ball, Vec3::X * 2.0);
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();

        let changes = sync
            .insert_objects(&scene, &[first, second, camera], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2, "the camera has no physics body");
        let (first_body, _) = insert_body(&changes[0]);
        let (second_body, _) = insert_body(&changes[1]);
        assert_eq!((first_body, second_body), (BodyHandle(1), BodyHandle(2)));
        assert_eq!(sync.bindings().len(), 2);
        assert_eq!(sync.bindings()[0].object, first);
        assert_eq!(sync.bindings()[1].object, second);
        assert_eq!(
            sync.insert_objects(&scene, &[first], &[], &mut cache)
                .unwrap_err(),
            PhysicsSceneSyncError::ObjectAlreadyBound(first)
        );

        scene.despawn_many(&[first]).unwrap();
        let removals = sync.remove_objects(&[first, first, camera]);
        assert_eq!(removals, vec![BodyChange::Remove { handle: first_body }]);
        assert_eq!(sync.bindings().len(), 1);
        assert_eq!(sync.object_for_body(first_body), Some(first));
        assert_eq!(sync.object_for_body(second_body), Some(second));

        let pose = Pose::new(Vec3::Y * 4.0, Quat::IDENTITY).unwrap();
        sync.apply_physics_poses(&mut scene, &[(second_body, pose.into())])
            .unwrap();
        assert_eq!(
            sync.object_for_body(first_body),
            Some(first),
            "the exit of the removed body is still delivered after the removal result"
        );
        sync.apply_physics_poses(&mut scene, &[]).unwrap();
        assert_eq!(sync.object_for_body(first_body), None);

        let reused = spawn_one(&mut scene, &ball, Vec3::X * 8.0);
        assert_ne!(reused, first, "a reused slot has a new generation");
        let changes = sync
            .insert_objects(&scene, &[reused], &[], &mut cache)
            .unwrap();
        let (reused_body, _) = insert_body(&changes[0]);
        assert_eq!(
            reused_body,
            BodyHandle(3),
            "removed body handles are not reused"
        );
        assert_eq!(sync.object_for_body(reused_body), Some(reused));
    }

    #[test]
    fn failed_insertion_changes_no_bindings_and_leaves_body_handles_free() {
        let mut scene = world(CAMERA);
        let ball = prefab(BALL_PREFAB);
        let flat_hull = prefab(
            "[[assets]]\npath = \"/models/flat.fbx\"\n[[objects]]\nid = \"root\"\n\
             [objects.mesh_renderer]\nmodel = \"/models/flat.fbx\"\n\
             [objects.collider]\nshape = \"convex_mesh\"\n",
        );
        let good = spawn_one(&mut scene, &ball, Vec3::ZERO);
        let bad = spawn_one(&mut scene, &flat_hull, Vec3::X * 2.0);
        let flat = ModelGeometry {
            path: "models/flat.fbx".to_owned(),
            meshes: vec![ModelMesh {
                positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y],
                indices: vec![0, 1, 2],
            }],
        };
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();
        assert!(matches!(
            sync.insert_objects(&scene, &[good, bad], &[flat], &mut cache),
            Err(PhysicsSceneSyncError::Scene(PhysicsSceneError::Geometry(
                GeometryError::DegenerateHull
            )))
        ));
        assert!(sync.bindings().is_empty());

        let changes = sync
            .insert_objects(&scene, &[good], &[], &mut cache)
            .unwrap();
        let (body, _) = insert_body(&changes[0]);
        assert_eq!(body, BodyHandle(1));
    }

    #[test]
    fn collider_material_asset_overrides_inline_friction_and_restitution() {
        let text = "[[assets]]\npath=\"/materials/ice.rvephysmat\"\n\
                    [[objects]]\nid='camera'\n[objects.camera]\n\
                    [[objects]]\nid='ice'\n[objects.collider]\nshape='box'\n\
                    half_extents=[0.5,0.5,0.5]\nfriction=0.2\nrestitution=0.8\n\
                    material='/materials/ice.rvephysmat'\n\
                    [[objects]]\nid='inline'\n[objects.collider]\nshape='box'\n\
                    half_extents=[0.5,0.5,0.5]\nfriction=0.2\nrestitution=0.8\n";
        let mut world = world(text);
        let mut read = |_: &engine_files::VirtualPath| {
            Ok(
                "static_friction = 0.05\ndynamic_friction = 0.02\nbounciness = 0.9\n\
                friction_combine = \"multiply\"\nbounce_combine = \"maximum\"\n"
                    .to_owned(),
            )
        };
        world.resolve_physics_materials(&mut read).unwrap();
        let descriptor = desc(&world, &[]);
        let material_of = |id: &str| {
            let handle = world.handle(id).unwrap();
            descriptor
                .bodies
                .iter()
                .find(|body| body.object == handle)
                .unwrap()
                .desc
                .collider
                .material
        };
        assert_eq!(
            material_of("ice"),
            PhysicsMaterial {
                static_friction: 0.05,
                dynamic_friction: 0.02,
                bounciness: 0.9,
                friction_combine: CombineMode::Multiply,
                bounce_combine: CombineMode::Maximum,
            }
        );
        assert_eq!(
            material_of("inline"),
            PhysicsMaterial::from_friction_restitution(0.2, 0.8)
        );
    }

    #[test]
    fn unresolved_material_asset_is_an_error_instead_of_default_friction() {
        let text = "[[assets]]\npath=\"/materials/ice.rvephysmat\"\n\
                    [[objects]]\nid='camera'\n[objects.camera]\n\
                    [[objects]]\nid='ice'\n[objects.collider]\nshape='box'\n\
                    half_extents=[0.5,0.5,0.5]\nmaterial='/materials/ice.rvephysmat'\n";
        let scene = world(text);
        assert_eq!(
            PhysicsSceneDesc::from_world(&scene, &[], Vec3::ZERO, 60, 8).unwrap_err(),
            PhysicsSceneError::UnresolvedPhysicsMaterial("materials/ice.rvephysmat".to_owned())
        );
    }

    #[test]
    fn spawned_prefab_material_reaches_its_body_and_unresolved_spawn_is_rejected() {
        let rubber_ball = "[[assets]]\npath = \"/materials/rubber.rvephysmat\"\n\
            [[objects]]\nid = \"root\"\n[objects.collider]\nshape = \"sphere\"\nradius = 0.5\n\
            material = \"/materials/rubber.rvephysmat\"\n\
            [objects.rigid_body]\nkind = \"dynamic\"\nmass = 1.0\n";
        let path = VirtualPath::parse("prefabs/ball.rveprefab").unwrap();
        let mut template =
            PrefabTemplate::load(&path, &mut |_| Ok(rubber_ball.to_owned())).unwrap();
        let mut scene = world(CAMERA);
        let mut sync = PhysicsSceneSync::new(&scene, Vec::new()).unwrap();
        let mut cache = ShapeCache::default();

        let unresolved = spawn_one(&mut scene, &template, Vec3::ZERO);
        assert_eq!(
            sync.insert_objects(&scene, &[unresolved], &[], &mut cache)
                .unwrap_err(),
            PhysicsSceneSyncError::Scene(PhysicsSceneError::UnresolvedPhysicsMaterial(
                "materials/rubber.rvephysmat".to_owned()
            ))
        );
        assert!(sync.bindings().is_empty());

        template
            .resolve_physics_materials(&mut |_| {
                Ok("static_friction = 0.8\ndynamic_friction = 0.6\nbounciness = 0.7\n".to_owned())
            })
            .unwrap();
        let resolved = spawn_one(&mut scene, &template, Vec3::X * 2.0);
        let changes = sync
            .insert_objects(&scene, &[resolved], &[], &mut cache)
            .unwrap();
        let (_, desc) = insert_body(&changes[0]);
        assert_eq!(desc.collider.material.static_friction, 0.8);
        assert_eq!(desc.collider.material.dynamic_friction, 0.6);
        assert_eq!(desc.collider.material.bounciness, 0.7);
    }

    fn controller_scene() -> (World, PhysicsSceneSync, StepDriver) {
        let scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='player'\n[objects.transform]\nposition=[0,1,0]\n\
             [objects.character_controller]\nradius=0.3\nheight=1.0\n"
        ));
        let (driver, bindings) = desc(&scene, &[]).build().unwrap();
        let sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        (scene, sync, driver)
    }

    fn set_scale(scene: &mut World, object: ObjectHandle, scale: Vec3) {
        scene
            .set_local_transform(
                object,
                LocalTransform {
                    scale,
                    ..*scene.local_transform(object).unwrap()
                },
            )
            .unwrap();
    }

    #[test]
    fn terrain_controller_clearance_tracks_the_command_target_and_activation() {
        let (scene, sync, driver) = controller_scene();
        let binding = sync.bindings()[0];
        let snapshot = driver.world().query_snapshot().unwrap();
        let start = desc(&scene, &[])
            .terrain_demand_for_layer(None)
            .next()
            .unwrap();
        let ask = |commands: &[PhysicsCommand]| {
            snapshot
                .terrain_demand_after_with_controllers([], commands, sync.bindings())
                .unwrap()
        };
        let still = ask(&[]);
        assert_eq!(still.len(), 1);
        assert_eq!(still[0].bounds, start.bounds);
        let pose = crate::ExactPose::new(Vec3::new(512., 1., 0.), Quat::IDENTITY).unwrap();
        let mut commands = vec![PhysicsCommand::KinematicTarget {
            body: binding.body,
            pose,
        }];
        let moved = ask(&commands);
        assert_eq!(moved[0].bounds.min.y, start.bounds.min.y);
        assert!(moved[0].bounds.min.x > 511.);
        commands.push(PhysicsCommand::SetColliderEnabled {
            body: binding.body,
            enabled: false,
        });
        assert!(ask(&commands).is_empty());
    }

    #[test]
    fn pitched_character_object_keeps_an_upright_solver_capsule() {
        // Контроллер двигает вертикальную капсулу; solver-коллайдер, с которым сталкиваются
        // dynamic-тела и другие персонажи, не должен наклоняться вместе со взглядом объекта.
        let scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='player'\n[objects.transform]\nposition=[0,1,0]\n\
             rotation=[-60,30,0]\n[objects.character_controller]\nradius=0.3\nheight=1.0\n"
        ));
        let built = desc(&scene, &[]);
        assert_eq!(built.bodies[0].desc.pose.rotation, Quat::IDENTITY);

        let (_, bindings) = built.build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let mut scene = scene;
        let player = scene.handle("player").unwrap();
        scene
            .set_local_transform(
                player,
                LocalTransform {
                    position: Vec3::new(2.0, 1.0, 0.0),
                    rotation_deg: Vec3::new(45.0, -90.0, 10.0),
                    ..*scene.local_transform(player).unwrap()
                },
            )
            .unwrap();
        let commands = sync.sync_world_commands(&mut scene).unwrap();
        let [PhysicsCommand::KinematicTarget { pose, .. }] = commands.as_slice() else {
            panic!("{commands:?}");
        };
        assert_eq!(pose.rotation, Quat::IDENTITY);
        assert!(
            pose.position.to_vec3().distance(Vec3::new(2.0, 1.0, 0.0)) < 1.0e-5,
            "{pose:?}"
        );
    }

    #[test]
    fn controller_scaled_flat_or_to_zero_during_play_does_not_fail_the_sync() {
        let (mut scene, mut sync, _driver) = controller_scene();
        let player = scene.handle("player").unwrap();
        for scale in [Vec3::new(1.0, 0.0, 1.0), Vec3::ZERO] {
            set_scale(&mut scene, player, scale);
            assert!(
                sync.sync_world_commands(&mut scene).is_ok(),
                "scale {scale:?} must not be fatal"
            );
        }
    }

    #[test]
    fn controller_scale_change_alone_keeps_the_binding_capsule() {
        let (mut scene, mut sync, _driver) = controller_scene();
        let player = scene.handle("player").unwrap();
        let before = sync.bindings()[0].character_controller;
        assert!(before.is_some());
        set_scale(&mut scene, player, Vec3::splat(2.0));
        sync.sync_world_commands(&mut scene).unwrap();
        assert_eq!(sync.bindings()[0].character_controller, before);
    }

    #[test]
    fn controller_component_change_rebakes_the_capsule_with_the_current_scale() {
        let (mut scene, mut sync, _driver) = controller_scene();
        let player = scene.handle("player").unwrap();
        set_scale(&mut scene, player, Vec3::splat(2.0));
        let mut controller = scene.object(player).unwrap().character_controller.unwrap();
        controller.radius = 0.5;
        scene.set_character_controller(player, controller).unwrap();
        sync.sync_world_commands(&mut scene).unwrap();
        let radius = sync.bindings()[0].character_controller.unwrap().radius;
        assert!((radius - 1.0).abs() < 1.0e-6, "radius {radius}");
    }

    #[test]
    fn failed_controller_rebake_keeps_the_previous_binding_and_warns_once() {
        let (mut scene, mut sync, _driver) = controller_scene();
        let player = scene.handle("player").unwrap();
        let before = sync.bindings()[0].character_controller;
        set_scale(&mut scene, player, Vec3::new(1.0, 0.0, 1.0));
        let mut controller = scene.object(player).unwrap().character_controller.unwrap();
        controller.radius = 0.5;
        scene.set_character_controller(player, controller).unwrap();

        assert!(sync.sync_world_commands(&mut scene).is_ok());
        assert_eq!(sync.bindings()[0].character_controller, before);
        assert_eq!(sync.take_warnings().len(), 1);
        assert!(sync.sync_world_commands(&mut scene).is_ok());
        assert!(
            sync.take_warnings().is_empty(),
            "the same component change is not reported again"
        );
    }

    /// Dynamic-короб с дочерним объектом; результат шага физики уже применён к сцене: короб
    /// перешёл из начала координат в `(2, 0, 0)` с поворотом на 90° вокруг Y за последний подшаг.
    fn interpolated_box_scene() -> (
        World,
        PhysicsSceneSync,
        BodyHandle,
        ObjectHandle,
        Pose,
        Pose,
    ) {
        let mut scene = world(&format!(
            "{CAMERA}\n[[objects]]\nid='box'\n\
             [objects.collider]\nshape='box'\n\
             [objects.rigid_body]\nkind='dynamic'\n\
             [[objects]]\nid='child'\nparent='box'\n\
             [objects.transform]\nposition=[0,1,0]\n"
        ));
        let (_, bindings) = desc(&scene, &[]).build().unwrap();
        let mut sync = PhysicsSceneSync::new(&scene, bindings).unwrap();
        let body = sync.bindings()[0].body;
        let object = sync.bindings()[0].object;
        let previous = Pose::IDENTITY;
        let current = Pose::new(
            Vec3::new(2.0, 0.0, 0.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        )
        .unwrap();
        sync.apply_physics_poses(&mut scene, &[(body, current.into())])
            .unwrap();
        sync.record_interpolation(&[(body, current.into())], &[previous.into()], 1, 0.5);
        (scene, sync, body, object, previous, current)
    }

    fn position(scene: &World, object: ObjectHandle) -> Vec3 {
        scene.world_matrix(object).unwrap().w_axis.truncate()
    }

    #[test]
    fn render_poses_interpolate_root_and_children_then_restore_physics_exactly() {
        let (mut scene, mut sync, _, object, _, _) = interpolated_box_scene();
        let child = scene.handle("child").unwrap();
        let physics_transform = scene.object(object).unwrap().transform;
        let physics_matrix = scene.world_matrix(object).unwrap();
        let physics_child = scene.world_matrix(child).unwrap();

        sync.apply_render_poses(&mut scene).unwrap();
        scene.recalculate_world_matrices();
        assert!(position(&scene, object).abs_diff_eq(Vec3::new(1.0, 0.0, 0.0), 1e-5));
        assert!(position(&scene, child).abs_diff_eq(Vec3::new(1.0, 1.0, 0.0), 1e-5));
        let rotation = scene.world_rotation(object).unwrap();
        let expected = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
        assert!(rotation.dot(expected).abs() > 1.0 - 1e-5, "{rotation:?}");

        sync.restore_physics_poses(&mut scene);
        assert_eq!(scene.object(object).unwrap().transform, physics_transform);
        assert_eq!(scene.world_matrix(object).unwrap(), physics_matrix);
        assert_eq!(scene.world_matrix(child).unwrap(), physics_child);
        assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
    }

    /// Точная поза физики возвращается из кадра без потерь, даже если `f32` на время кадра
    /// изменился только по одной оси или не изменился вовсе.
    #[test]
    fn render_poses_restore_precise_positions() {
        let far = engine_scene::WorldPosition::from_meters([10_000_003.01, 600.1, -0.3]).unwrap();
        let (mut scene, mut sync, body, object, _, _) = interpolated_box_scene();
        let child = scene.handle("child").unwrap();
        scene.set_exact_local_position(object, far).unwrap();
        scene.recalculate_world_matrices();
        let shown = scene.world_position(object).unwrap();
        let physics = scene.local_pose(object).unwrap();
        let child_position = scene.exact_world_position(child).unwrap();
        let current = Pose::new(shown, Quat::IDENTITY).unwrap();
        for previous in [
            Vec3::new(shown.x, shown.y + 2.0, shown.z),
            Vec3::new(shown.x - 8.0, shown.y, shown.z),
            shown + Vec3::splat(16.0),
        ] {
            let previous = Pose::new(previous, Quat::from_rotation_y(0.5)).unwrap();
            for alpha in [0.0, 0.25, 0.5, 1.0, 1.0] {
                sync.record_interpolation(&[(body, current.into())], &[previous.into()], 1, alpha);
                sync.apply_render_poses(&mut scene).unwrap();
                scene.recalculate_world_matrices();
                if alpha == 0.0 {
                    assert_eq!(scene.world_position(object).unwrap(), previous.position);
                    assert_ne!(scene.local_pose(object), Some(physics));
                }
                sync.restore_physics_poses(&mut scene);
                assert_eq!(scene.local_pose(object), Some(physics));
                assert_eq!(scene.exact_world_position(object), Some(far));
                assert_eq!(scene.exact_world_position(child), Some(child_position));
            }
        }
    }

    #[test]
    fn failed_render_replacement_returns_poses_already_set() {
        let (mut scene, mut sync, body, object, previous, current) = interpolated_box_scene();
        let physics = scene.local_pose(object).unwrap();
        // Порядок отрезков в HashMap не задан: набор тел перебирает разные порядки.
        for lost in 1_000..1_032 {
            let lost = BodyHandle(lost);
            sync.bindings.push(super::PhysicsSceneBinding {
                object: scene.reserve_object(),
                body: lost,
                ..sync.bindings[0]
            });
            sync.binding_indices.insert(lost, sync.bindings.len() - 1);
            sync.interpolation.clear();
            sync.interpolation
                .insert(body, (previous.into(), current.into()));
            sync.interpolation
                .insert(lost, (previous.into(), current.into()));
            assert!(sync.apply_render_poses(&mut scene).is_err());
            assert_eq!(scene.local_pose(object), Some(physics));
            assert!(sync.render_restore.is_empty());
        }
    }

    #[test]
    fn step_without_substeps_moves_render_pose_toward_physics_pose() {
        let (mut scene, mut sync, _, object, _, _) = interpolated_box_scene();
        sync.record_interpolation(&[], &[], 0, 0.75);
        sync.apply_render_poses(&mut scene).unwrap();
        scene.recalculate_world_matrices();
        assert!(position(&scene, object).abs_diff_eq(Vec3::new(1.5, 0.0, 0.0), 1e-5));
        sync.restore_physics_poses(&mut scene);
        assert_eq!(position(&scene, object), Vec3::new(2.0, 0.0, 0.0));
    }

    #[test]
    fn substep_without_report_and_snapping_report_show_physics_pose() {
        for (poses_reported, substeps) in [(false, 1), (true, 0)] {
            let (mut scene, mut sync, body, object, _, current) = interpolated_box_scene();
            let poses = if poses_reported {
                vec![(body, current.into())]
            } else {
                Vec::new()
            };
            sync.record_interpolation(&poses, &[current.into()], substeps, 0.5);
            sync.apply_render_poses(&mut scene).unwrap();
            scene.recalculate_world_matrices();
            assert_eq!(position(&scene, object), Vec3::new(2.0, 0.0, 0.0));
            sync.restore_physics_poses(&mut scene);
        }
    }

    #[test]
    fn scene_pose_written_by_script_teleports_and_is_not_interpolated() {
        let (mut scene, mut sync, body, object, _, _) = interpolated_box_scene();
        scene
            .set_root_pose(object, Vec3::new(5.0, 0.0, 0.0), Quat::IDENTITY)
            .unwrap();
        let commands = sync.sync_world_commands(&mut scene).unwrap();
        assert!(matches!(
            commands.as_slice(),
            [PhysicsCommand::Teleport { body: teleported, .. }] if *teleported == body
        ));
        sync.apply_render_poses(&mut scene).unwrap();
        scene.recalculate_world_matrices();
        assert_eq!(position(&scene, object), Vec3::new(5.0, 0.0, 0.0));
        sync.restore_physics_poses(&mut scene);
    }

    fn terrain_fixture(slope: i64) -> Terrain {
        use engine_terrain::{TerrainChunk, TerrainDesc, TerrainLayer};
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
        desc.chunks = vec![ChunkCoord::new(1, 0), ChunkCoord::new(0, 0)];
        desc.height_step = 0.25;
        let chunks = desc
            .chunks
            .iter()
            .map(|&coord| {
                let mut chunk = TerrainChunk::new(coord, 0).unwrap();
                let heights: Vec<_> = (0..=256)
                    .flat_map(|_| {
                        (0..=256).map(move |x| slope * (i64::from(coord.x) * 256 + x) - 100 * slope)
                    })
                    .collect();
                chunk.replace_heights_q(&heights).unwrap();
                chunk
            })
            .collect();
        Terrain::from_parts(desc, chunks).unwrap()
    }

    fn terrain_scene(count: usize, active: bool) -> World {
        terrain_scene_with(count, active, "")
    }

    fn terrain_scene_with(count: usize, active: bool, extra: &str) -> World {
        let mut text = format!("{CAMERA}\n[[assets]]\npath='/ground.rveterrain'\n");
        for index in 0..count {
            text.push_str(&format!("[[objects]]\nid='terrain{index}'\nstatic=true\nactive={active}\n[objects.terrain]\nterrain='/ground.rveterrain'\n"));
        }
        text.push_str(extra);
        world(&text)
    }

    fn terrain_cache(slope: i64) -> ShapeCache {
        let mut cache = ShapeCache::default();
        cache
            .insert_terrain("ground.rveterrain", &terrain_fixture(slope))
            .unwrap();
        cache
    }

    #[test]
    fn terrain_chunk_poses_material_layer_and_cached_allocations() {
        let mut scene = world(&format!(
            "{CAMERA}\n[[assets]]\npath='/ground.rveterrain'\n[[assets]]\npath='/ground.rvephysmat'\n[[objects]]\nid='ground'\nstatic=true\nlayer=3\n[objects.transform]\nposition=[10,5,20]\n[objects.terrain]\nterrain='/ground.rveterrain'\nphysics_material='/ground.rvephysmat'\n"
        ));
        let ground = scene.handle("ground").unwrap();
        let mut cache = terrain_cache(1);
        let mut sync = PhysicsSceneSync::new(&scene, vec![]).unwrap();
        assert!(matches!(
            sync.insert_objects(&scene, &[ground], &[], &mut cache),
            Err(PhysicsSceneSyncError::Scene(
                PhysicsSceneError::UnresolvedPhysicsMaterial(_)
            ))
        ));
        scene
            .resolve_physics_materials(&mut |_| {
                Ok("static_friction=0.2\ndynamic_friction=0.1\nbounciness=0.3".into())
            })
            .unwrap();
        let changes = sync
            .insert_objects(&scene, &[ground], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2);
        for (index, change) in changes.iter().enumerate() {
            let (_, body) = insert_body(change);
            assert_eq!(body.kind, BodyKind::Static);
            assert_eq!(body.layer, 3);
            assert_eq!(body.collider.material.static_friction, 0.2);
            assert_eq!(body.collider.material.bounciness, 0.3);
            assert_eq!(
                body.pose.position,
                if index == 0 {
                    Vec3::new(10., -20., 20.)
                } else {
                    Vec3::new(266., 44., 20.)
                }
                .into()
            );
        }
        let first_field = |cache: &ShapeCache| match &cache.terrains["ground.rveterrain"] {
            super::CachedTerrain::Full(chunks) => chunks[0].field.clone(),
            super::CachedTerrain::Streamed(_) => panic!("the terrain is loaded in full"),
        };
        let saved = first_field(&cache);
        cache
            .insert_terrain("ground.rveterrain", &terrain_fixture(0))
            .unwrap();
        assert!(Arc::ptr_eq(&saved, &first_field(&cache)));
        let scene = terrain_scene(2, true);
        let a = terrain_bodies(
            &scene,
            scene.object(scene.handle("terrain0").unwrap()).unwrap(),
            &cache,
        )
        .unwrap();
        let b = terrain_bodies(
            &scene,
            scene.object(scene.handle("terrain1").unwrap()).unwrap(),
            &cache,
        )
        .unwrap();
        let (super::TerrainBodies::Full(a), super::TerrainBodies::Full(b)) = (a, b) else {
            panic!("the terrain is loaded in full")
        };
        let (Shape::HeightField(a), Shape::HeightField(b)) =
            (&a[0].1.collider.shape, &b[0].1.collider.shape)
        else {
            panic!()
        };
        assert!(Arc::ptr_eq(a, b));
    }

    fn digest_of(scene: &World, terrain: &Terrain) -> Option<[u8; 32]> {
        let mut cache = ShapeCache::default();
        cache.insert_terrain("ground.rveterrain", terrain).unwrap();
        terrain_digest(scene, &cache).unwrap()
    }

    #[test]
    fn terrain_digest_bounded_blocks_keep_repeated_records_and_inactive_placements() {
        for slope in [0, 3] {
            let scene = terrain_scene_with(
                5,
                false,
                "[[objects]]\nid='active'\nstatic=true\nlayer=4\n[objects.transform]\nposition=[10000000.01,5,-10000000.02]\n[objects.terrain]\nterrain='/ground.rveterrain'\n",
            );
            let terrain = terrain_fixture(slope);
            let cache = streamed_cache(&terrain);
            let field = |_: &str, c: ChunkCoord| {
                Some(chunk_shape(&terrain, c.x).field_info(terrain.desc()))
            };
            let mut eager = ShapeCache::default();
            eager.insert_terrain(GROUND, &terrain).unwrap();
            for block in [1, 2, 3, 5, 17] {
                assert_eq!(
                    super::digest::compute(
                        &scene,
                        &eager,
                        |_, _| panic!("eager reread"),
                        &|| false,
                        block
                    )
                    .unwrap(),
                    digest_of(&scene, &terrain)
                );
                assert_eq!(
                    super::digest::compute(&scene, &cache, field, &|| false, block).unwrap(),
                    digest_of(&scene, &terrain)
                );
            }
            assert!(super::streamed_terrain_digest(&scene, &cache, field, &|| true).is_err());
        }
    }

    #[test]
    fn terrain_index_includes_both_quantized_and_rounded_heights() {
        use engine_terrain::{TerrainChunk, TerrainDesc};
        let mut desc = TerrainDesc::new(vec![]);
        desc.height_step = 0.1;
        let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
        chunk.set_height_q(1, 1, 9).unwrap();
        let shape = super::TerrainChunkShape::from_chunk(&chunk, &desc).unwrap();
        let bounds = shape.field_info(&desc).bounds;
        assert!(f64::from(shape.field.bounds().max.y) < 0.9);
        assert!(bounds.max.y >= 0.9 && bounds.min.y <= 0.);
        chunk.set_height_q(1, 1, 11).unwrap();
        let shape = super::TerrainChunkShape::from_chunk(&chunk, &desc).unwrap();
        assert!(shape.field_info(&desc).bounds.max.y >= f64::from(shape.field.bounds().max.y));
    }

    #[test]
    fn terrain_digest_follows_heights_grid_and_missing_chunks() {
        use engine_terrain::TerrainChunk;
        let scene = terrain_scene(1, true);
        let base = terrain_fixture(1);
        let expected = digest_of(&scene, &base);
        assert!(expected.is_some());

        let mut raised = base.clone();
        let height = raised.height_q_at(300, 7).unwrap();
        raised.set_height_q(300, 7, height + 1).unwrap();
        assert_ne!(expected, digest_of(&scene, &raised));

        let mut hole = base.clone();
        hole.remove_chunk(ChunkCoord::new(1, 0)).unwrap();
        assert_ne!(expected, digest_of(&scene, &hole));

        let chunks = |terrain: &Terrain| -> Vec<TerrainChunk> {
            terrain.chunks().map(|(_, chunk)| chunk.clone()).collect()
        };
        for scale in [
            |desc: &mut engine_terrain::TerrainDesc| desc.cell_size *= 2.0,
            |desc: &mut engine_terrain::TerrainDesc| desc.height_step *= 2.0,
        ] {
            let mut desc = base.desc().clone();
            scale(&mut desc);
            let scaled = Terrain::from_parts(desc, chunks(&base)).unwrap();
            assert_ne!(expected, digest_of(&scene, &scaled));
        }

        let mut desc = base.desc().clone();
        desc.chunks.reverse();
        let mut reordered = chunks(&base);
        reordered.reverse();
        let reordered = Terrain::from_parts(desc, reordered).unwrap();
        assert_eq!(expected, digest_of(&scene, &reordered));
    }

    #[test]
    fn terrain_digest_ignores_layers_and_foliage() {
        use engine_terrain::{FoliageCell, TerrainFoliageType, TerrainLayer};
        let scene = terrain_scene(1, true);
        let base = terrain_fixture(1);
        let mut desc = base.desc().clone();
        desc.foliage_types.push(TerrainFoliageType::new(0, "Grass"));
        let chunks = base.chunks().map(|(_, chunk)| chunk.clone()).collect();
        let mut painted = Terrain::from_parts(desc, chunks).unwrap();
        painted
            .add_layer(TerrainLayer::new(1, "Rock", "/rock.png"))
            .unwrap();
        painted.set_layer_weight(5, 5, 1, 200).unwrap();
        let mut chunk = painted.chunk(ChunkCoord::new(0, 0)).unwrap().clone();
        let grass = FoliageCell {
            type_id: 0,
            density: 255,
        };
        chunk.set_foliage(3, 3, grass).unwrap();
        painted.replace_chunks(vec![chunk]).unwrap();
        assert_eq!(digest_of(&scene, &base), digest_of(&scene, &painted));
    }

    #[test]
    fn terrain_digest_follows_object_state_but_not_object_order() {
        let terrain = terrain_fixture(1);
        let ground = |fields: &str, component: &str| {
            format!(
                "[[objects]]\nid='ground'\nstatic=true\n{fields}\n[objects.terrain]\nterrain='/ground.rveterrain'\n{component}\n"
            )
        };
        let assets =
            "[[assets]]\npath='/ground.rveterrain'\n[[assets]]\npath='/ground.rvephysmat'\n";
        let digest = |objects: &str| {
            let mut scene = world(&format!("{CAMERA}\n{assets}{objects}"));
            scene
                .resolve_physics_materials(&mut |_| Ok("static_friction=0.2".into()))
                .unwrap();
            digest_of(&scene, &terrain)
        };
        let base = digest(&ground("", ""));
        for changed in [
            ground("[objects.transform]\nposition=[0,1,0]", ""),
            ground("layer=3", ""),
            ground("active=false", ""),
            ground("", "physics_material='/ground.rvephysmat'"),
            ground("", "collides=false"),
        ] {
            assert_ne!(base, digest(&changed), "{changed}");
        }
        assert_eq!(base, digest(&ground("", "casts_shadow=false")));
        assert_eq!(
            base,
            digest(&ground("[objects.transform]\nposition=[-0.0,0,0]", ""))
        );

        let other =
            ground("[objects.transform]\nposition=[0,1,0]", "").replace("ground'\ns", "b'\ns");
        let first = ground("", "");
        let pair = digest(&format!("{first}{other}"));
        assert_ne!(base, pair);
        assert_eq!(pair, digest(&format!("{other}{first}")));
    }

    #[test]
    fn terrain_digest_without_colliding_terrain_is_none_and_missing_geometry_is_an_error() {
        assert_eq!(
            terrain_digest(&world(CAMERA), &ShapeCache::default()).unwrap(),
            None
        );
        assert!(matches!(
            terrain_digest(&terrain_scene(1, true), &ShapeCache::default()),
            Err(PhysicsSceneError::MissingTerrain(path)) if path == "ground.rveterrain"
        ));
    }

    #[test]
    fn terrain_activation_ownership_and_pose_batch_remain_separate() {
        let mut scene = terrain_scene(1, false);
        let object = scene.handle("terrain0").unwrap();
        let mut cache = terrain_cache(0);
        let (mut driver, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        assert!(sync.terrain_bindings().is_empty());
        scene.set_active(object, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[object], &[], &mut cache)
            .unwrap();
        let chunks = sync.terrain_bindings()[&object].clone();
        assert_eq!(
            chunks.iter().map(|v| v.0).collect::<Vec<_>>(),
            [ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)]
        );
        assert_eq!(sync.object_for_body(chunks[0].1), Some(object));
        assert!(sync.unbound_objects(&[object]).is_empty());
        assert!(sync.bindings().is_empty());
        assert!(!sync.shared_objects);
        assert!(sync.sync_world_commands(&mut scene).unwrap().is_empty());
        driver.advance_step_with_changes(0., changes, []).unwrap();
        scene.set_active(object, false).unwrap();
        let removals = sync.remove_objects(&[object, object]);
        assert_eq!(removals.len(), 2);
        driver.advance_step_with_changes(0., removals, []).unwrap();
        assert_eq!(sync.object_for_body(chunks[0].1), Some(object));
        sync.apply_physics_poses(&mut scene, &[]).unwrap();
        sync.apply_physics_poses(&mut scene, &[]).unwrap();
        assert_eq!(sync.object_for_body(chunks[0].1), None);
        assert_eq!(sync.unbound_objects(&[object]), [object]);
        scene.set_active(object, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[object], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2);
        assert!(sync.terrain_bindings()[&object][0].1.0 > chunks[1].1.0);
        assert!(!sync.shared_objects);
    }

    const GROUND: &str = "ground.rveterrain";

    fn streamed_cache(terrain: &Terrain) -> ShapeCache {
        let mut builder = engine_terrain::TerrainFarBuilder::new(terrain.desc());
        for (_, chunk) in terrain.chunks() {
            builder.add(chunk, 0).unwrap();
        }
        let mut cache = ShapeCache::default();
        cache.insert_streamed_terrain(GROUND, &builder.finish().unwrap());
        cache
    }

    fn chunk_shape(terrain: &Terrain, x: i32) -> super::TerrainChunkShape {
        let chunk = terrain.chunk(ChunkCoord::new(x, 0)).unwrap();
        super::TerrainChunkShape::from_chunk(chunk, terrain.desc()).unwrap()
    }

    fn pending(changes: &[BodyChange]) -> crate::PendingRegions {
        match changes.last() {
            Some(BodyChange::PendingRegions(regions)) => regions.clone(),
            _ => panic!("pending regions must be the last change"),
        }
    }

    #[test]
    fn streamed_terrain_boundaries_include_the_last_cell_at_i32_extremes() {
        let mut desc = terrain_fixture(0).desc().clone();
        desc.cell_size = 0.75;
        desc.chunks = vec![
            ChunkCoord::new(i32::MAX, i32::MIN),
            ChunkCoord::new(i32::MIN, i32::MAX),
        ];
        let mut cache = ShapeCache::default();
        cache.insert_regional_terrain(GROUND, &desc);
        let terrain = Terrain::new(desc).unwrap();
        for cache in [cache, streamed_cache(&terrain)] {
            let super::CachedTerrain::Streamed(regions) = &cache.terrains[GROUND] else {
                panic!("expected streamed bounds")
            };
            assert_eq!(regions.len(), 2);
            for (coord, bounds) in regions.iter() {
                for (axis, min, max) in [
                    (coord.x, bounds.min.x, bounds.max.x),
                    (coord.z, bounds.min.z, bounds.max.z),
                ] {
                    assert_eq!(min, f64::from(axis) * 192.);
                    assert_eq!(max, (f64::from(axis) + 1.) * 192.);
                }
            }
        }
    }

    #[test]
    fn regional_terrain_tracks_real_capacity_late_activation_and_y_without_expanding_coverage() {
        let terrain = terrain_fixture(0);
        let mut descriptor = terrain.desc().clone();
        descriptor.chunks = (0..5000).map(|x| ChunkCoord::new(x, 0)).collect();
        let mut cache = ShapeCache::default();
        cache.insert_regional_terrain(GROUND, &descriptor);
        let mut scene = terrain_scene(2, true);
        let second = scene.handle("terrain1").unwrap();
        scene.set_active(second, false).unwrap();
        let (driver, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        let snapshot = driver.world().query_snapshot().unwrap();
        let unknown = snapshot.pending_regions();
        let point = |x, y| crate::WorldBounds {
            min: glam::DVec3::new(x, y, 1.),
            max: glam::DVec3::new(x, y, 1.),
        };
        assert!(unknown.overlaps(point(1., 10000.)));
        assert!(!unknown.overlaps_layers(point(1., 10000.), 2));
        assert!(!unknown.overlaps(point(-1., 0.)));
        let c = ChunkCoord::new(0, 0);
        let changes = sync
            .replace_terrain_chunks(GROUND, &[], vec![], Some(Arc::new([(c, [-1., 1.])].into())))
            .unwrap();
        let known = pending(&changes);
        assert!(!known.overlaps(point(1., 10000.)));
        assert!(!known.overlaps(point(1., -10000.)));
        assert!(known.overlaps(point(1., 0.)));
        assert!(unknown.overlaps(point(1., 10000.)));
        sync.insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 0)])
            .unwrap();
        scene.set_active(second, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[second], &[], &mut cache)
            .unwrap();
        assert_eq!(sync.terrain_residency(GROUND), (2048, [c].into()));
        assert!(!pending(&changes).overlaps(point(1., 0.)));
        assert!(pending(&changes).overlaps(point(256., 0.)));
        let old = sync.terrain_bindings.clone();
        sync.next_body = u64::MAX;
        assert!(
            sync.replace_terrain_chunks(GROUND, &[c], vec![chunk_shape(&terrain, 1)], None)
                .is_err()
        );
        assert_eq!(sync.terrain_bindings, old);
    }

    #[test]
    fn regional_terrain_registers_a_late_instance_when_no_body_slots_remain() {
        let terrain = terrain_fixture(0);
        let mut cache = streamed_cache(&terrain);
        cache.set_streamed_chunks(
            GROUND,
            vec![chunk_shape(&terrain, 0), chunk_shape(&terrain, 1)],
        );
        let mut scene = terrain_scene(2049, true);
        let late = scene.handle("terrain2048").unwrap();
        scene.set_active(late, false).unwrap();
        let (_, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        assert_eq!(sync.terrain_objects.len(), 4096);
        scene.set_active(late, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[late], &[], &mut cache)
            .unwrap();
        assert!(sync.terrain_bindings[&late].is_empty());
        assert_eq!(pending(&changes).regions().len(), 2);
        assert!(
            sync.insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 1)])
                .is_err()
        );
        assert_eq!(sync.terrain_objects.len(), 4096);
        let changes = sync
            .replace_terrain_chunks(
                GROUND,
                &[ChunkCoord::new(0, 0)],
                vec![chunk_shape(&terrain, 1)],
                None,
            )
            .unwrap();
        assert_eq!(pending(&changes).regions().len(), 2049);
        assert_eq!(sync.terrain_objects.len(), 2049);
    }

    #[test]
    fn streamed_terrain_bodies_match_the_full_ones_chunk_by_chunk() {
        let terrain = terrain_fixture(1);
        let scene = terrain_scene(2, true);
        let (full, full_sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut terrain_cache(1))
            .unwrap();
        let mut cache = streamed_cache(&terrain);
        let (mut driver, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        let snapshot = driver.world().query_snapshot().unwrap();
        assert_eq!(snapshot.pending_regions().regions().len(), 4);
        // Высоты чанка 0 — от -100 до 156 квантов по 0,25 м.
        let region = snapshot.pending_regions().regions()[0];
        assert!(
            region
                .min
                .abs_diff_eq(glam::DVec3::new(0.0, -25.0, 0.0), 1.0e-9)
        );
        assert!(
            region
                .max
                .abs_diff_eq(glam::DVec3::new(256.0, 39.0, 256.0), 1.0e-9)
        );

        let changes = sync
            .insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 0)])
            .unwrap();
        assert_eq!(changes.len(), 3);
        assert_eq!(pending(&changes).regions().len(), 2);
        assert!(
            sync.insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 0)])
                .unwrap()
                .is_empty()
        );
        driver.advance_step_with_changes(0.0, changes, []).unwrap();
        let changes = sync
            .insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 1)])
            .unwrap();
        assert!(pending(&changes).is_empty());
        driver.advance_step_with_changes(0.0, changes, []).unwrap();
        // Начальные чанки дают те же тела, что полный тирейн, без ожидающих областей.
        let shapes = vec![chunk_shape(&terrain, 1), chunk_shape(&terrain, 0)];
        cache.set_streamed_chunks(GROUND, shapes);
        let (started, started_sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        assert_eq!(
            started_sync.terrain_bindings(),
            full_sync.terrain_bindings()
        );
        let snapshot = started.world().query_snapshot().unwrap();
        assert!(snapshot.pending_regions().is_empty());
        assert!(cache.take_streamed_chunks().is_empty());

        let ground = |driver: &StepDriver| {
            let snapshot = driver.world().query_snapshot().unwrap();
            [0.0, 100.3, 256.0, 400.7, 512.0].map(|x| {
                let ray = crate::Ray::new(Vec3::new(x, 500.0, 80.5), Vec3::NEG_Y, 1000.0).unwrap();
                let hit = snapshot
                    .raycast(&ray, crate::QueryFilter::default())
                    .unwrap();
                hit.unwrap().point
            })
        };
        assert_eq!(ground(&driver), ground(&full));

        let object = scene.handle("terrain0").unwrap();
        let (_, body) = sync.terrain_bindings()[&object][0];
        let changes = sync.remove_terrain_chunks(GROUND, &[ChunkCoord::new(0, 0)]);
        assert_eq!(changes.len(), 3);
        assert_eq!(pending(&changes).regions().len(), 2);
        assert!(changes.contains(&BodyChange::Remove { handle: body }));
        assert_eq!(sync.terrain_bindings()[&object].len(), 1);
        assert!(
            sync.remove_terrain_chunks(GROUND, &[ChunkCoord::new(0, 0)])
                .is_empty()
        );
    }

    #[test]
    fn streamed_terrain_object_can_disappear_and_return_while_chunks_load() {
        let terrain = terrain_fixture(0);
        let mut scene = terrain_scene(1, true);
        let object = scene.handle("terrain0").unwrap();
        let mut cache = streamed_cache(&terrain);
        let (_, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        sync.insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 0)])
            .unwrap();
        scene.set_active(object, false).unwrap();
        let changes = sync.remove_objects(&[object]);
        assert_eq!(changes.len(), 2);
        assert!(pending(&changes).is_empty());

        // Чанк, прочитанный уже после удаления объекта, не создаёт тел и ждёт следующего.
        assert!(
            sync.insert_terrain_chunks(GROUND, vec![chunk_shape(&terrain, 1)])
                .unwrap()
                .is_empty()
        );
        sync.remove_terrain_chunks(GROUND, &[ChunkCoord::new(0, 0)]);
        scene.set_active(object, true).unwrap();
        let changes = sync
            .insert_objects(&scene, &[object], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(pending(&changes).regions().len(), 1);
        assert_eq!(sync.terrain_bindings()[&object][0].0, ChunkCoord::new(1, 0));
        assert!(sync.unbound_objects(&[object]).is_empty());
    }

    #[test]
    fn a_new_scene_forgets_streamed_chunks_of_the_previous_one() {
        let terrain = terrain_fixture(0);
        let scene = terrain_scene(1, true);
        let object = scene.handle("terrain0").unwrap();
        let mut cache = streamed_cache(&terrain);
        cache.set_streamed_chunks(GROUND, vec![chunk_shape(&terrain, 0)]);
        let (_, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        assert_eq!(sync.terrain_bindings()[&object][0].0, ChunkCoord::new(0, 0));

        sync.remove_objects(&[object]);
        cache.set_streamed_chunks(GROUND, vec![chunk_shape(&terrain, 1)]);
        sync.start_streamed_terrains(&mut cache);
        let changes = sync
            .insert_objects(&scene, &[object], &[], &mut cache)
            .unwrap();
        assert_eq!(pending(&changes).regions().len(), 1);
        let bindings = &sync.terrain_bindings()[&object];
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].0, ChunkCoord::new(1, 0));
    }

    #[test]
    fn moving_bounds_before_the_build_match_the_built_world() {
        let scene = world(
            "[[objects]]\nid='camera'\n[objects.camera]\n\
             [[objects]]\nid='crate'\n[objects.transform]\nposition=[4,5,6]\nrotation=[0,45,0]\n\
             [objects.collider]\noffset=[1,0,0]\n[objects.rigid_body]\nkind='dynamic'\n\
             [[objects]]\nid='lift'\n[objects.collider]\n[objects.rigid_body]\nkind='kinematic'\n\
             [[objects]]\nid='wall'\n[objects.collider]\n",
        );
        let mut desc = desc(&scene, &[]);
        desc.collision_matrix[7] = 0;
        assert_eq!(desc.moving_bounds_for_layer(Some(7)).count(), 0);
        assert_eq!(desc.moving_bounds_for_layer(Some(0)).count(), 2);
        let before = desc.moving_bounds().collect::<Vec<_>>();
        let masks = desc
            .terrain_demand_for_layer(None)
            .map(|m| m.mask)
            .collect::<Vec<_>>();
        let (driver, _) = desc.build().unwrap();
        let after = driver.world().query_snapshot().unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before, after.moving_bounds().collect::<Vec<_>>());
        assert_eq!(
            masks,
            after.terrain_demand().map(|m| m.mask).collect::<Vec<_>>()
        );
        assert!(masks.iter().all(|m| m & (1 << 7) == 0));
    }

    #[test]
    fn terrain_disabled_collision_needs_no_geometry_and_components_conflict() {
        let text = format!(
            "{CAMERA}\n[[assets]]\npath='/ground.rveterrain'\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\ncollides=false\n"
        );
        let scene = world(&text);
        let (_, sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut ShapeCache::default())
            .unwrap();
        assert!(sync.terrain_bindings().is_empty());
        let source = scene.object(scene.handle("ground").unwrap()).unwrap();
        for index in 0..3 {
            let mut object = source.clone();
            match index {
                0 => object.collider = Some(ColliderComponent::default()),
                1 => object.rigid_body = Some(RigidBodyComponent::default()),
                _ => {
                    object.character_controller =
                        Some(engine_scene::CharacterControllerComponent::default())
                }
            }
            assert!(matches!(
                super::scene_body(
                    &scene,
                    &object,
                    &std::collections::HashMap::new(),
                    &mut ShapeCache::default()
                ),
                Err(PhysicsSceneError::ConflictingComponents(_))
            ));
        }
    }

    #[test]
    fn terrain_limit_at_build_and_batch_activation_is_atomic_per_object() {
        let mut cache = terrain_cache(0);
        let scene = terrain_scene(2049, true);
        assert!(matches!(
            desc(&scene, &[]).build_with_terrains(&scene, &mut cache),
            Err(PhysicsSceneSyncError::Scene(
                PhysicsSceneError::TerrainBodyLimit { .. }
            ))
        ));
        let mut sync = PhysicsSceneSync::new(&scene, vec![]).unwrap();
        let objects: Vec<_> = scene
            .objects()
            .iter()
            .filter(|o| o.terrain.is_some())
            .map(|o| o.handle)
            .collect();
        let changes = sync
            .insert_objects(&scene, &objects[..2047], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 4094);
        let changes = sync
            .insert_objects(&scene, &objects[2047..], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(sync.terrain_objects.len(), 4096);
        assert!(!sync.terrain_bindings().contains_key(&objects[2048]));
        assert!(matches!(
            sync.take_warnings().as_slice(),
            [PhysicsSceneSyncError::Scene(
                PhysicsSceneError::TerrainBodyLimit { requested: 4098 }
            )]
        ));
        sync.remove_objects(&[objects[0]]);
        assert_eq!(
            sync.insert_objects(&scene, &[objects[2048]], &[], &mut cache)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn terrain_box_and_rolling_ball_cross_chunk_seam_without_bounce() {
        let scene = terrain_scene(1, true);
        let mut cache = terrain_cache(0);
        let mut description = desc(&scene, &[]);
        description.gravity = Vec3::new(0., -9.81, 0.);
        let (mut driver, _) = description.build_with_terrains(&scene, &mut cache).unwrap();
        for shape in [
            Shape::cuboid(Vec3::splat(0.5)).unwrap(),
            Shape::sphere(0.5).unwrap(),
        ] {
            let rolling = matches!(&shape, Shape::Sphere { .. });
            let mut body = BodyDesc::dynamic(
                shape,
                Pose::new(Vec3::new(254., 0.5, 10.), Quat::IDENTITY).unwrap(),
                1.,
            );
            body.collider.material = PhysicsMaterial::from_friction_restitution(0., 0.);
            let handle = driver.world_mut().insert_body(body).unwrap();
            driver
                .advance_step(
                    0.,
                    [PhysicsCommand::SetVelocity {
                        body: handle,
                        velocity: Vec3::X * 10.,
                    }],
                )
                .unwrap();
            for _ in 0..60 {
                let result = driver.advance_step(1. / 60., []).unwrap();
                for event in result.events {
                    if let crate::PhysicsEvent::CollisionEnter { normal, .. } = event {
                        assert!(normal.y.abs() > 0.99, "seam normal {normal:?}");
                    }
                }
                let y = driver.world().body_pose(handle).unwrap().position.y;
                assert!((y - 0.5).abs() < 0.06, "seam height {y}");
            }
            assert!(driver.world().body_pose(handle).unwrap().position.x > 257.);
            if rolling {
                assert!(
                    driver
                        .world()
                        .body_angular_velocity(handle)
                        .unwrap()
                        .length()
                        > 0.1
                );
            }
            driver.world_mut().remove_body(handle).unwrap();
        }
    }

    fn ramp_cache(slope_q: i64) -> ShapeCache {
        use engine_terrain::{TerrainChunk, TerrainDesc, TerrainLayer};
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
        desc.height_step = 0.25;
        desc.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
        let chunks = desc
            .chunks
            .iter()
            .map(|&coord| {
                let mut chunk = TerrainChunk::new(coord, 0).unwrap();
                let heights: Vec<_> = (0..=256)
                    .flat_map(|_| {
                        (0..=256)
                            .map(move |x| (i64::from(coord.x) * 256 + x - 256).max(0) * slope_q)
                    })
                    .collect();
                chunk.replace_heights_q(&heights).unwrap();
                chunk
            })
            .collect();
        let terrain = Terrain::from_parts(desc, chunks).unwrap();
        let mut cache = ShapeCache::default();
        cache.insert_terrain("ground.rveterrain", &terrain).unwrap();
        cache
    }

    #[test]
    fn terrain_preserves_batched_dynamic_pose_application() {
        let mut scene = terrain_scene_with(
            1,
            true,
            "[[objects]]\nid='a'\n[objects.collider]\n[objects.rigid_body]\n[[objects]]\nid='b'\n[objects.collider]\n[objects.rigid_body]\n",
        );
        let (_, mut sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut terrain_cache(0))
            .unwrap();
        assert!(!sync.shared_objects);
        assert_eq!(sync.bindings().len(), 2);
        let bindings = sync.bindings().to_vec();
        let mut poses: Vec<_> = bindings
            .iter()
            .enumerate()
            .map(|(i, b)| {
                (
                    b.body,
                    crate::ExactPose::new(Vec3::X * (i + 1) as f32, Quat::IDENTITY).unwrap(),
                )
            })
            .collect();
        poses.push((
            sync.terrain_bindings()[&scene.handle("terrain0").unwrap()][0].1,
            crate::ExactPose::new(Vec3::Y * 50., Quat::IDENTITY).unwrap(),
        ));
        sync.apply_physics_poses(&mut scene, &poses).unwrap();
        for (i, binding) in bindings.iter().enumerate() {
            assert_eq!(
                super::world_pose(&scene, binding.object).unwrap().position,
                (Vec3::X * (i + 1) as f32).into()
            );
        }
        assert_eq!(
            super::world_pose(&scene, scene.handle("terrain0").unwrap())
                .unwrap()
                .position,
            Vec3::ZERO.into()
        );
    }

    #[test]
    fn terrain_character_crosses_seam_and_respects_slope_limit() {
        let controller = crate::CharacterController::new(0.3, 1., 0.2, 45., 0.2, 0.01, 0.).unwrap();
        for slope in [0, 1, 8] {
            let scene = terrain_scene(1, true);
            let (driver, _) = desc(&scene, &[])
                .build_with_terrains(&scene, &mut ramp_cache(slope))
                .unwrap();
            let snapshot = driver.world().query_snapshot().unwrap();
            let mut pose = Pose::new(Vec3::new(254.5, 0.81, 10.3), Quat::IDENTITY).unwrap();
            for _ in 0..40 {
                let result = controller
                    .move_capsule(
                        &snapshot,
                        BodyHandle(u64::MAX),
                        pose,
                        Vec3::new(0.15, -0.1, 0.),
                    )
                    .unwrap();
                assert!(!result.degraded);
                pose.position += result.translation;
            }
            if slope < 8 {
                assert!(pose.position.x > 258., "slope={slope}, pose={pose:?}");
                let surface = (pose.position.x - 256.).max(0.) * slope as f32 * 0.25;
                assert!((pose.position.y - surface - 0.81).abs() < 0.15, "{pose:?}");
            } else {
                assert!(pose.position.x < 257., "steep slope passed: {pose:?}");
            }
        }
    }

    #[test]
    fn terrain_static_mesh_trigger_and_neighbor_chunk_ccd_are_safe() {
        let scene = terrain_scene(1, true);
        let mut description = desc(&scene, &[]);
        description.gravity = Vec3::new(0., -9.81, 0.);
        let (mut driver, _) = description
            .build_with_terrains(&scene, &mut ramp_cache(16))
            .unwrap();
        let mut trigger = BodyDesc::static_collider(
            Shape::TriMesh(Arc::new(
                crate::TriMesh::new(
                    vec![
                        Vec3::new(255., 0., 9.),
                        Vec3::new(257., 0., 9.),
                        Vec3::new(255., 0., 11.),
                    ],
                    vec![[0, 1, 2]],
                )
                .unwrap(),
            )),
            Pose::IDENTITY,
        );
        trigger.collider.trigger = true;
        driver.world_mut().insert_body(trigger).unwrap();
        let sphere = driver
            .world_mut()
            .insert_body(BodyDesc::dynamic(
                Shape::sphere(0.1).unwrap(),
                Pose::new(Vec3::new(255., 0.1, 10.), Quat::IDENTITY).unwrap(),
                1.,
            ))
            .unwrap();
        driver.advance_step(1. / 60., []).unwrap();
        // An active contact with the first chunk must not disable CCD against its neighbor.
        driver
            .advance_step(
                1. / 60.,
                [PhysicsCommand::SetVelocity {
                    body: sphere,
                    velocity: Vec3::X * 300.,
                }],
            )
            .unwrap();
        let pose = driver.world().body_pose(sphere).unwrap();
        assert!(
            pose.position.x < 257.,
            "CCD missed neighboring ramp: {pose:?}"
        );
    }

    #[test]
    fn terrain_limit_accepts_exact_build_and_skips_two_chunks_with_one_slot_left() {
        let mut cache = terrain_cache(0);
        let scene = terrain_scene(2048, true);
        let (_, sync) = desc(&scene, &[])
            .build_with_terrains(&scene, &mut cache)
            .unwrap();
        assert_eq!(sync.terrain_objects.len(), 4096);
        drop(sync);
        let terrain = terrain_fixture(0);
        let mut descriptor = terrain.desc().clone();
        descriptor.chunks = vec![ChunkCoord::new(0, 0)];
        let single = Terrain::from_parts(
            descriptor,
            vec![terrain.chunk(ChunkCoord::new(0, 0)).unwrap().clone()],
        )
        .unwrap();
        cache.insert_terrain("single.rveterrain", &single).unwrap();
        let scene = terrain_scene_with(
            2048,
            true,
            "[[assets]]\npath='/single.rveterrain'\n[[objects]]\nid='single'\nstatic=true\n[objects.terrain]\nterrain='/single.rveterrain'\n[[objects]]\nid='ordinary'\n[objects.collider]\n",
        );
        let mut sync = PhysicsSceneSync::new(&scene, vec![]).unwrap();
        let objects: Vec<_> = (0..2047)
            .map(|i| scene.handle(&format!("terrain{i}")).unwrap())
            .collect();
        sync.insert_objects(&scene, &objects, &[], &mut cache)
            .unwrap();
        let single = scene.handle("single").unwrap();
        sync.insert_objects(&scene, &[single], &[], &mut cache)
            .unwrap();
        assert_eq!(sync.terrain_objects.len(), 4095);
        let rejected = scene.handle("terrain2047").unwrap();
        let ordinary = scene.handle("ordinary").unwrap();
        let changes = sync
            .insert_objects(&scene, &[rejected, ordinary], &[], &mut cache)
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(
            sync.object_for_body(insert_body(&changes[0]).0),
            Some(ordinary)
        );
        assert!(!sync.terrain_bindings.contains_key(&rejected));
        assert_eq!(sync.terrain_objects.len(), 4095);
        assert!(matches!(
            sync.take_warnings().as_slice(),
            [PhysicsSceneSyncError::Scene(
                PhysicsSceneError::TerrainBodyLimit { requested: 4097 }
            )]
        ));
    }
}

#[cfg(test)]
mod pose_batch_tests;
