//! Навигационная сетка сцены: сбор статических коллайдеров, хеш входов и запекание `.rvenav`.

mod shapes;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use engine_nav::{
    BakeError, BakeInput, MAX_SPANS, NAV_FORMAT_VERSION, NavConfig, NavFormatError, NavGraph,
    NavMesh, Triangle, bake_navmesh_cancellable,
};
use engine_physics::{
    HeightField, Hull, ModelGeometry, PhysicsSceneError, Pose, object_world_transform,
    primitive_collider_shape,
};
use engine_scene::{
    ColliderComponent, ColliderShape, RigidBodyKind, SceneNavigation, World, WorldObject,
};
use engine_terrain::{CHUNK_CELLS, ChunkCoord, Terrain, TerrainFar};
use glam::{Mat3, Quat, Vec3};

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Расширение файла навигационной сетки, который лежит рядом со сценой.
pub const NAV_EXTENSION: &str = "rvenav";

/// Версия алгоритма запекания. Повышается при любом изменении, от которого сетка по тем же входам
/// получается другой: прежние файлы становятся устаревшими.
const ALGORITHM_VERSION: u32 = 2;

/// Входы запекания: мир сцены и геометрия, на которую ссылаются его коллайдеры.
#[derive(Clone, Copy)]
pub struct NavInputs<'a> {
    pub world: &'a World,
    /// Геометрия моделей из [`collider_models`]; лишние модели не мешают.
    pub models: &'a [ModelGeometry],
    /// Тирейн по виртуальному пути манифеста.
    pub terrain: &'a dyn Fn(&str) -> Option<&'a Terrain>,
}

/// Причина, по которой сетку не удалось запечь или загрузить.
#[derive(Clone, Debug, PartialEq)]
pub enum NavSceneError {
    /// В сцене нет секции `[navigation]`.
    Disabled,
    /// Геометрия коллайдера объекта не построена.
    Collider {
        object: String,
        error: PhysicsSceneError,
    },
    Bake(BakeError),
    Format(NavFormatError),
    /// Сетка запечена по другим настройкам или другой геометрии.
    Stale,
}

impl fmt::Display for NavSceneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => formatter.write_str("the scene has no [navigation] section"),
            Self::Collider { object, error } => write!(formatter, "object {object:?}: {error}"),
            Self::Bake(error) => error.fmt(formatter),
            Self::Format(error) => error.fmt(formatter),
            Self::Stale => {
                formatter.write_str("navigation mesh is stale: the scene changed after the bake")
            }
        }
    }
}

impl std::error::Error for NavSceneError {}

/// Путь `.rvenav` рядом со сценой `.rvescene`; `None` для других файлов.
pub fn sidecar_path(scene_path: &Path) -> Option<PathBuf> {
    scene_path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rvescene"))
        .then(|| scene_path.with_extension(NAV_EXTENSION))
}

/// Пути моделей, геометрия которых нужна коллайдерам навигационной сетки.
pub fn collider_models(world: &World) -> BTreeSet<String> {
    let Some(settings) = world.navigation() else {
        return BTreeSet::new();
    };
    sources(world, settings)
        .filter(|object| object.collider.as_ref().is_some_and(uses_model))
        .filter_map(|object| Some(object.mesh_renderer.as_ref()?.model.as_str().to_owned()))
        .collect()
}

/// Пути тирейнов, поверхность которых входит в навигационную сетку.
pub fn collider_terrains(world: &World) -> BTreeSet<String> {
    let Some(settings) = world.navigation() else {
        return BTreeSet::new();
    };
    sources(world, settings)
        .filter_map(|object| Some(object.terrain.as_ref()?.terrain.as_str().to_owned()))
        .collect()
}

/// Хеш всего, от чего зависит сетка: настройки, локальные трансформации иерархии, поля
/// коллайдеров, геометрия моделей и высоты тирейна. Мировые матрицы не входят: их последние биты
/// могут различаться между платформами.
pub fn input_hash(inputs: NavInputs<'_>) -> Result<[u8; 32], NavSceneError> {
    input_hash_with_far(inputs, &|_| None)
}

/// Use the full-resolution height hashes from far data for streamed terrain.
/// Baking still requires all full chunks.
pub fn input_hash_with_far<'a>(
    inputs: NavInputs<'a>,
    far: &dyn Fn(&str) -> Option<&'a TerrainFar>,
) -> Result<[u8; 32], NavSceneError> {
    let world = inputs.world;
    let settings = world.navigation().ok_or(NavSceneError::Disabled)?;
    let models = model_index(inputs.models);
    let mut model_hashes = HashMap::new();
    let mut terrain_hashes = HashMap::new();

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"rve-navigation");
    hasher.update(&ALGORITHM_VERSION.to_le_bytes());
    hasher.update(&NAV_FORMAT_VERSION.to_le_bytes());
    hash_floats(
        &mut hasher,
        &[
            settings.agent_radius,
            settings.agent_height,
            settings.max_climb,
            settings.max_slope,
            settings.cell_size,
            settings.cell_height,
        ],
    );
    for object in sources(world, settings) {
        let mut current = Some(object);
        while let Some(node) = current {
            let transform = &node.transform;
            hasher.update(b"n");
            hash_floats(&mut hasher, &transform.position.to_array());
            hash_floats(&mut hasher, &transform.rotation_deg.to_array());
            hash_floats(&mut hasher, &transform.scale.to_array());
            current = node.parent.and_then(|parent| world.object(parent));
        }
        if let Some(component) = &object.terrain {
            let path = component.terrain.as_str();
            let digest = match terrain_hashes.get(path) {
                Some(digest) => *digest,
                None => {
                    let digest = if let Some(far) = far(path) {
                        terrain_hash(
                            far.cell_size(),
                            far.height_step(),
                            far.chunks().iter().map(|c| (c.coord(), *c.heights_hash())),
                        )
                    } else {
                        let terrain = find_terrain(inputs, object, path)?;
                        terrain_hash(
                            terrain.desc().cell_size,
                            terrain.desc().height_step,
                            terrain
                                .chunks()
                                .map(|(coord, c)| (*coord, c.heights_hash())),
                        )
                    };
                    terrain_hashes.insert(path, digest);
                    digest
                }
            };
            hasher.update(b"t");
            hasher.update(&digest);
        } else if let Some(collider) = &object.collider {
            hasher.update(match collider.shape {
                ColliderShape::Box => b"b",
                ColliderShape::Sphere => b"s",
                ColliderShape::Capsule => b"c",
                ColliderShape::ConvexMesh => b"h",
                ColliderShape::TriangleMesh => b"m",
            });
            hash_floats(&mut hasher, &collider.half_extents);
            hash_floats(&mut hasher, &[collider.radius, collider.height]);
            hash_floats(&mut hasher, &collider.offset);
            if uses_model(collider) {
                let model = find_model(&models, object)?;
                let digest = *model_hashes
                    .entry(model.path.as_str())
                    .or_insert_with(|| model_hash(model));
                hasher.update(&digest);
            }
        }
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Запекает навигационную сетку сцены и записывает в неё хеш входов. `cancelled` опрашивается во
/// время работы; отмена возвращает [`BakeError::Cancelled`].
pub fn bake(inputs: NavInputs<'_>, cancelled: &dyn Fn() -> bool) -> Result<NavMesh, NavSceneError> {
    let world = inputs.world;
    let settings = world.navigation().ok_or(NavSceneError::Disabled)?;
    let hash = input_hash(inputs)?;
    let models = model_index(inputs.models);
    let mut triangles = Vec::new();
    let mut solids = Vec::new();
    for object in sources(world, settings) {
        if cancelled() {
            return Err(NavSceneError::Bake(BakeError::Cancelled));
        }
        collect_object(inputs, &models, object, &mut triangles, &mut solids)?;
        // Каждый треугольник занимает хотя бы одну клетку: такой ввод заведомо превысит бюджет.
        if triangles.len() > MAX_SPANS {
            return Err(NavSceneError::Bake(BakeError::SpanBudgetExceeded));
        }
    }
    let config = NavConfig {
        cell_size: settings.cell_size,
        cell_height: settings.cell_height,
        agent_radius: settings.agent_radius,
        agent_height: settings.agent_height,
        max_climb: settings.max_climb,
        max_slope: settings.max_slope,
        ..NavConfig::default()
    };
    let input = BakeInput {
        triangles: &triangles,
        solids: &solids,
        exclusions: &[],
    };
    let mut mesh =
        bake_navmesh_cancellable(input, config, cancelled).map_err(NavSceneError::Bake)?;
    mesh.input_hash = hash;
    Ok(mesh)
}

/// Разбирает файл `.rvenav`. С `expected_hash` файл, запечённый по другим входам, отклоняется.
pub fn load(bytes: &[u8], expected_hash: Option<[u8; 32]>) -> Result<NavGraph, NavSceneError> {
    let mesh = NavMesh::from_bytes(bytes).map_err(NavSceneError::Format)?;
    if expected_hash.is_some_and(|expected| expected != mesh.input_hash) {
        return Err(NavSceneError::Stale);
    }
    Ok(NavGraph::new(mesh))
}

/// Объекты, поверхность которых входит в сетку: активные, на слое из маски, неподвижные, с
/// не-триггерным коллайдером или тирейном, участвующим в столкновениях.
fn sources(world: &World, settings: SceneNavigation) -> impl Iterator<Item = &WorldObject> {
    world.objects().iter().filter(move |object| {
        let collides = match &object.terrain {
            Some(terrain) => terrain.collides,
            None => object
                .collider
                .as_ref()
                .is_some_and(|collider| !collider.trigger),
        };
        collides
            && settings.layer_mask & (1 << object.layer) != 0
            && world.active_in_hierarchy(object.handle) == Some(true)
            && is_stationary(world, object)
    })
}

/// Ни объект, ни его родители не являются движущимся телом или персонажем.
fn is_stationary(world: &World, object: &WorldObject) -> bool {
    let mut current = Some(object);
    while let Some(node) = current {
        let moves = node
            .rigid_body
            .is_some_and(|body| body.kind != RigidBodyKind::Static);
        if moves || node.character_controller.is_some() {
            return false;
        }
        current = node.parent.and_then(|parent| world.object(parent));
    }
    true
}

fn collect_object(
    inputs: NavInputs<'_>,
    models: &HashMap<&str, &ModelGeometry>,
    object: &WorldObject,
    triangles: &mut Vec<Triangle>,
    solids: &mut Vec<Vec<Triangle>>,
) -> Result<(), NavSceneError> {
    let fail = |error: PhysicsSceneError| collider_error(object, error);
    let transform = object_world_transform(inputs.world, object.handle).map_err(fail)?;
    if let Some(component) = &object.terrain {
        let terrain = find_terrain(inputs, object, component.terrain.as_str())?;
        let desc = terrain.desc();
        for (coord, chunk) in terrain.chunks() {
            if triangles.len() > MAX_SPANS {
                break;
            }
            let field = HeightField::from_chunk(chunk, desc).map_err(|error| fail(error.into()))?;
            let chunk_size = CHUNK_CELLS as f64 * desc.cell_size;
            let offset = transform.pose.position.to_vec3()
                + Vec3::new(
                    (f64::from(coord.x) * chunk_size) as f32,
                    (f64::from(chunk.base()) * desc.height_step) as f32,
                    (f64::from(coord.z) * chunk_size) as f32,
                );
            triangles.extend(
                field
                    .triangles()
                    .map(|[a, b, c]| Triangle::new(a + offset, b + offset, c + offset)),
            );
        }
        return Ok(());
    }
    let Some(collider) = &object.collider else {
        return Ok(());
    };
    let scale = transform.scale;
    let place = Placement::new(
        transform.pose.to_pose(),
        Vec3::from_array(collider.offset) * scale,
    );
    match collider.shape {
        ColliderShape::Box | ColliderShape::Sphere | ColliderShape::Capsule => {
            let shape = primitive_collider_shape(collider.clone(), scale)
                .map_err(|error| fail(error.into()))?;
            solids.push(place.all(shapes::primitive(&shape)));
        }
        ColliderShape::ConvexMesh => {
            let model = find_model(models, object)?;
            let points = model
                .meshes
                .iter()
                .flat_map(|mesh| mesh.positions.iter().map(|&position| position * scale))
                .collect::<Vec<_>>();
            let hull = Hull::from_points(&points).map_err(|error| fail(error.into()))?;
            let vertices = hull.vertices();
            solids.push(
                place.all(
                    hull.triangles()
                        .iter()
                        .map(|triangle| triangle.map(|index| vertices[index as usize])),
                ),
            );
        }
        ColliderShape::TriangleMesh => {
            let model = find_model(models, object)?;
            for mesh in &model.meshes {
                let (indices, rest) = mesh.indices.as_chunks::<3>();
                let vertex = |index: u32| mesh.positions.get(index as usize).copied();
                for &[a, b, c] in indices {
                    let (Some(a), Some(b), Some(c)) = (vertex(a), vertex(b), vertex(c)) else {
                        return Err(invalid_model(object, model));
                    };
                    triangles.push(place.triangle([a * scale, b * scale, c * scale]));
                }
                if !rest.is_empty() {
                    return Err(invalid_model(object, model));
                }
            }
        }
    }
    Ok(())
}

/// Перевод точек коллайдера в мир так же, как это делает физика: поворот и сдвиг тела поверх
/// размеров, в которые уже запечён масштаб.
#[derive(Clone, Copy)]
struct Placement {
    rotation: Mat3,
    position: Vec3,
    offset: Vec3,
}

impl Placement {
    fn new(pose: Pose, offset: Vec3) -> Self {
        let Pose { position, rotation } = pose;
        Self {
            rotation: Mat3::from_quat(Quat::normalize(rotation)),
            position,
            offset,
        }
    }

    fn triangle(self, points: [Vec3; 3]) -> Triangle {
        let [a, b, c] = points.map(|point| self.position + self.rotation * (point + self.offset));
        Triangle::new(a, b, c)
    }

    fn all(self, triangles: impl IntoIterator<Item = [Vec3; 3]>) -> Vec<Triangle> {
        triangles
            .into_iter()
            .map(|points| self.triangle(points))
            .collect()
    }
}

fn uses_model(collider: &ColliderComponent) -> bool {
    matches!(
        collider.shape,
        ColliderShape::ConvexMesh | ColliderShape::TriangleMesh
    )
}

fn model_index(models: &[ModelGeometry]) -> HashMap<&str, &ModelGeometry> {
    models
        .iter()
        .map(|model| (model.path.as_str(), model))
        .collect()
}

fn find_model<'a>(
    models: &HashMap<&str, &'a ModelGeometry>,
    object: &WorldObject,
) -> Result<&'a ModelGeometry, NavSceneError> {
    let Some(renderer) = &object.mesh_renderer else {
        let error = PhysicsSceneError::InvalidModelGeometry("missing mesh_renderer".to_owned());
        return Err(collider_error(object, error));
    };
    let path = renderer.model.as_str();
    models.get(path).copied().ok_or_else(|| {
        let error = PhysicsSceneError::MissingModelGeometry(path.to_owned());
        collider_error(object, error)
    })
}

fn find_terrain<'a>(
    inputs: NavInputs<'a>,
    object: &WorldObject,
    path: &str,
) -> Result<&'a Terrain, NavSceneError> {
    (inputs.terrain)(path)
        .ok_or_else(|| collider_error(object, PhysicsSceneError::MissingTerrain(path.to_owned())))
}

fn collider_error(object: &WorldObject, error: PhysicsSceneError) -> NavSceneError {
    NavSceneError::Collider {
        object: object.id.clone(),
        error,
    }
}

fn invalid_model(object: &WorldObject, model: &ModelGeometry) -> NavSceneError {
    collider_error(
        object,
        PhysicsSceneError::InvalidModelGeometry(model.path.clone()),
    )
}

fn hash_floats(hasher: &mut blake3::Hasher, values: &[f32]) {
    for value in values {
        hasher.update(&value.to_le_bytes());
    }
}

/// Хеш геометрии модели без её пути: FBX и подготовленная из него модель дают одно значение.
fn model_hash(model: &ModelGeometry) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    let mut bytes = Vec::new();
    for mesh in &model.meshes {
        bytes.clear();
        bytes.extend_from_slice(&(mesh.positions.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&(mesh.indices.len() as u64).to_le_bytes());
        for value in mesh.positions.iter().flat_map(|point| point.to_array()) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for index in &mesh.indices {
            bytes.extend_from_slice(&index.to_le_bytes());
        }
        hasher.update(&bytes);
    }
    *hasher.finalize().as_bytes()
}

/// Хеш рельефа без слоёв и растительности: они не меняют столкновения.
fn terrain_hash(
    cell_size: f64,
    height_step: f64,
    chunks: impl Iterator<Item = (ChunkCoord, [u8; 32])>,
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&cell_size.to_le_bytes());
    hasher.update(&height_step.to_le_bytes());
    for (coord, hash) in chunks {
        hasher.update(&coord.x.to_le_bytes());
        hasher.update(&coord.z.to_le_bytes());
        hasher.update(&hash);
    }
    *hasher.finalize().as_bytes()
}
