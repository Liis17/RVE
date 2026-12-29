//! Навигационная сетка сцены: сбор статических коллайдеров, хеш входов и запекание `.rvenav`.

mod geometry;
mod resources;
mod shapes;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io::{Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_nav::{
    BakeError, NAV_FORMAT_VERSION, NavBakeSummary, NavConfig, NavFile, NavFormatError, NavGraph,
    NavHeader, NavMap, NavMapOptions, NavReader, try_bake_tiles, verify_nav_file,
};
use engine_physics::{ModelGeometry, PhysicsSceneError};
use engine_scene::{
    ColliderComponent, ColliderShape, RigidBodyKind, SceneNavigation, World, WorldObject,
};
use engine_terrain::{ChunkCoord, Terrain, TerrainChunk, TerrainDesc, TerrainFar};
use glam::DVec3;

use geometry::SceneGeometry;
pub use resources::open_resource;

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Расширение файла навигационной сетки, который лежит рядом со сценой.
pub const NAV_EXTENSION: &str = "rvenav";

/// Версия алгоритма запекания. Повышается при любом изменении, от которого сетка по тем же входам
/// получается другой: прежние файлы становятся устаревшими.
const ALGORITHM_VERSION: u32 = 4;

/// Входы запекания: мир сцены и геометрия, на которую ссылаются его коллайдеры.
#[derive(Clone, Copy)]
pub struct NavInputs<'a> {
    pub world: &'a World,
    /// Геометрия моделей из [`collider_models`]; лишние модели не мешают.
    pub models: &'a [ModelGeometry],
    /// Тирейн по виртуальному пути манифеста.
    pub terrain: &'a dyn Fn(&str) -> Option<&'a Terrain>,
}

/// Full resolution chunks from the same snapshot as the navigation input hash.
/// The source must reject changed files and invalid chunks, including on a cache miss.
pub trait TerrainSource: Sync {
    fn description(&self, path: &str) -> Option<&TerrainDesc>;
    fn read(&self, path: &str, coord: ChunkCoord) -> Result<TerrainChunk, TerrainReadError>;
}

/// Preserve the distinction between invalid inputs and operational I/O failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerrainReadError {
    Input(String),
    Io(String),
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
    Terrain {
        path: String,
        coord: ChunkCoord,
        error: TerrainReadError,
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
            Self::Terrain { path, coord, error } => {
                let (TerrainReadError::Input(message) | TerrainReadError::Io(message)) = error;
                write!(
                    formatter,
                    "{path}, chunk ({}, {}): {message}",
                    coord.x, coord.z
                )
            }
            Self::Bake(error) => error.fmt(formatter),
            Self::Format(error) => error.fmt(formatter),
            Self::Stale => {
                formatter.write_str("navigation mesh is stale: the scene changed after the bake")
            }
        }
    }
}

impl std::error::Error for NavSceneError {}

impl From<BakeError> for NavSceneError {
    fn from(error: BakeError) -> Self {
        Self::Bake(error)
    }
}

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

/// Хеш всего, от чего зависит сетка: настройки, точные локальные трансформации иерархии, поля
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
    input_hash_with_digests(inputs, &|path| {
        let far = far(path)?;
        Some(terrain_hash(
            far.cell_size(),
            far.height_step(),
            far.chunks().iter().map(|c| (c.coord(), *c.heights_hash())),
        ))
    })
}

/// The supplied digests include the grid steps and globally ordered height hashes.
pub fn input_hash_with_digests(
    inputs: NavInputs<'_>,
    digest_for: &dyn Fn(&str) -> Option<[u8; 32]>,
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
            if let Some(position) = world.exact_local_position(node.handle) {
                let (sector, offset) = position.parts();
                hasher.update(b"e");
                for sector in sector {
                    hasher.update(&sector.to_le_bytes());
                }
                hash_floats(&mut hasher, &offset);
            } else {
                hash_floats(&mut hasher, &transform.position.to_array());
            }
            hash_floats(&mut hasher, &transform.rotation_deg.to_array());
            hash_floats(&mut hasher, &transform.scale.to_array());
            current = node.parent.and_then(|parent| world.object(parent));
        }
        if let Some(component) = &object.terrain {
            let path = component.terrain.as_str();
            let digest = match terrain_hashes.get(path) {
                Some(digest) => *digest,
                None => {
                    let digest = if let Some(digest) = digest_for(path) {
                        digest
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

/// Запекает навигационную сетку сцены в файл `.rvenav` с хешем входов. `cancelled` опрашивается во
/// время работы; отмена возвращает [`BakeError::Cancelled`].
pub fn bake(
    inputs: NavInputs<'_>,
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, NavSceneError> {
    bake_snapshot(inputs, None, input_hash(inputs)?, output, cancelled)
}

/// Bake against the verified snapshot used by [`input_hash_with_digests`].
pub fn bake_streamed(
    world: &World,
    models: &[ModelGeometry],
    terrain: &dyn TerrainSource,
    hash: [u8; 32],
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, NavSceneError> {
    let inputs = NavInputs {
        world,
        models,
        terrain: &|_| None,
    };
    bake_snapshot(inputs, Some(terrain), hash, output, cancelled)
}

fn bake_snapshot<'a>(
    inputs: NavInputs<'a>,
    source: Option<&'a dyn TerrainSource>,
    hash: [u8; 32],
    output: &mut (impl Write + Seek),
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<NavBakeSummary, NavSceneError> {
    let settings = inputs.world.navigation().ok_or(NavSceneError::Disabled)?;
    let config = NavConfig {
        cell_size: settings.cell_size,
        cell_height: settings.cell_height,
        agent_radius: settings.agent_radius,
        agent_height: settings.agent_height,
        max_climb: settings.max_climb,
        max_slope: settings.max_slope,
        ..NavConfig::default()
    };
    let geometry = SceneGeometry::collect(inputs, source, settings, config, cancelled)?;
    try_bake_tiles(&geometry, config, hash, output, cancelled)
}

/// Разбирает небольшой файл `.rvenav` в целую сетку с нулём координат в нуле мира. С
/// `expected_hash` файл, запечённый по другим входам, отклоняется.
pub fn load(bytes: &[u8], expected_hash: Option<[u8; 32]>) -> Result<NavGraph, NavSceneError> {
    let mut input = Cursor::new(bytes);
    let file = NavFile::read(&mut input).map_err(NavSceneError::Format)?;
    check_hash(&file.header, expected_hash)?;
    file.read_mesh(&mut input, DVec3::ZERO)
        .map(NavGraph::new)
        .map_err(NavSceneError::Format)
}

/// Открывает `.rvenav` для запросов: читает индекс и, если сетка мала, её плитки. С
/// `expected_hash` файл, запечённый по другим входам, отклоняется.
pub fn open(
    reader: Arc<dyn NavReader>,
    expected_hash: Option<[u8; 32]>,
) -> Result<NavMap, NavSceneError> {
    let header = NavHeader::read(&*reader).map_err(NavSceneError::Format)?;
    check_hash(&header, expected_hash)?;
    NavMap::open(reader, header, NavMapOptions::default()).map_err(NavSceneError::Format)
}

/// Проверяет файл целиком, не загружая его в память. `Ok(false)` — файл цел, но запечён по другим
/// входам.
pub fn verify(
    input: &mut (impl Read + Seek),
    expected_hash: [u8; 32],
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, NavFormatError> {
    verify_nav_file(input, Some(expected_hash), cancelled)
}

fn check_hash(header: &NavHeader, expected: Option<[u8; 32]>) -> Result<(), NavSceneError> {
    if expected.is_some_and(|expected| expected != header.input_hash) {
        return Err(NavSceneError::Stale);
    }
    Ok(())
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
        // Ноль любого знака — одно и то же положение.
        hasher.update(&(value + 0.0).to_le_bytes());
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
/// Supply entries sorted by ChunkCoord, across all regions.
pub fn terrain_hash(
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
