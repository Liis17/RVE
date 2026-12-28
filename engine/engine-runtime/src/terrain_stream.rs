//! Подгрузка чанков в оконном player.
mod far;
mod plan;
mod state;
mod worker;
pub(crate) use worker::{Output, Worker};

use crate::prefabs::LoadError;
use engine_files::VirtualPath;
use engine_physics::{TerrainChunkShape, WorldBounds};
use engine_render::{RenderError, Renderer, TerrainId};
use engine_resources::ResourceHandle;
use engine_scene::{ViewOrigin, WorldPoint};
use engine_terrain::{ChunkCoord, TerrainDesc, TerrainFar};
use glam::Vec3;
use plan::{StreamArea, stream_radius};
use state::{FullChunk, TerrainSource, TerrainState};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};
use std::thread;
use std::time::Duration;

struct Notify(thread::Thread);
impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

pub(crate) struct Initial {
    pub far: Arc<TerrainFar>,
    pub source: Arc<TerrainSource>,
    pub shapes: Vec<TerrainChunkShape>,
    state: Mutex<Option<TerrainState>>,
    reader: ResourceHandle,
}

/// XZ камеры от начала тирейна. Разность считается по секторам: вдали от нуля мира выбор чанков
/// не зависит от точности `f32`.
pub(crate) fn camera_in_terrain(camera: WorldPoint, terrain: WorldPoint) -> [f64; 2] {
    let [x, _, z] = terrain
        .exact()
        .and_then(|terrain| camera.relative_to(ViewOrigin::Relative(terrain)))
        .unwrap_or_else(|| {
            let (camera, terrain) = (camera.to_meters(), terrain.to_meters());
            std::array::from_fn(|axis| camera[axis] - terrain[axis])
        });
    [x, z]
}

pub(crate) struct Start<'a> {
    /// Камера в координатах каждого экземпляра, см. [`camera_in_terrain`].
    pub cameras: Vec<[f64; 2]>,
    pub origins: Vec<[f64; 3]>,
    pub moving: &'a [(WorldBounds, Vec3)],
    pub distances: Vec<Option<f32>>,
    pub collides: bool,
    pub disabled: &'a HashSet<u8>,
}

impl Initial {
    pub(crate) fn network_shape(
        &self,
        coord: ChunkCoord,
    ) -> Result<TerrainChunkShape, engine_physics::PhysicsSceneError> {
        use engine_physics::PhysicsSceneError::MissingTerrain;
        let path = &self.source.files[&coord];
        let bytes = self
            .reader
            .read_all(path)
            .and_then(|request| request.wait())
            .map_err(|error| MissingTerrain(format!("{path}: {error}")))?;
        let chunk = engine_terrain::TerrainChunk::decode(&bytes, coord)
            .map_err(|error| MissingTerrain(format!("{path}: {error}")))?;
        if chunk.content_hash() != self.source.hashes[&coord] {
            return Err(MissingTerrain(format!(
                "{path}: чанк не соответствует дальним данным"
            )));
        }
        TerrainChunkShape::from_chunk(&chunk, &self.source.desc)
    }

    pub fn load(
        resources: &ResourceHandle,
        manifest: &VirtualPath,
        desc: TerrainDesc,
        start: Start<'_>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<Self, LoadError> {
        let files = far::load(resources, manifest, &desc, interrupted)?;
        let path = manifest.as_str().to_owned();
        let radius = start
            .distances
            .iter()
            .map(|&requested| {
                let distances = desc
                    .foliage_types
                    .iter()
                    .filter(|ty| ty.kind.is_some() && !start.disabled.contains(&ty.id))
                    .map(|ty| ty.max_distance);
                stream_radius(&desc, distances, requested).unwrap_or_else(|(min, value)| {
                    log::warn!("[terrain] /{path}: stream_distance {value} m raised to {min} m");
                    min
                })
            })
            .fold(0.0, f32::max);
        let area = StreamArea::new(&desc, radius);
        let capacity = area
            .capacity()
            .saturating_mul(start.distances.len())
            .min(desc.chunks.len());
        let source = Arc::new(TerrainSource {
            path,
            desc,
            area,
            capacity,
            files: files.paths,
            collides: start.collides,
            hashes: files
                .far
                .chunks()
                .iter()
                .map(|c| (c.coord(), *c.content_hash()))
                .collect(),
        });
        let mut state = TerrainState::new(source.clone());
        state.update(&start.cameras, &start.origins, Some(start.moving));
        let waker = Waker::from(Arc::new(Notify(thread::current())));
        let mut cx = Context::from_waker(&waker);
        while !state.is_loaded() {
            if interrupted() {
                return Err(LoadError::Interrupted);
            }
            let mut errors = state.start_reads(resources);
            errors.extend(state.poll_reads(&mut cx, |_| {}));
            if let Some(error) = errors.into_iter().next() {
                return Err(LoadError::Failed(error.message));
            }
            match state.decode_next() {
                Some(Err(error)) if error.stale => log::error!("[terrain] {}", error.message),
                Some(Err(error)) => return Err(LoadError::Failed(error.message)),
                Some(Ok(())) => {}
                None => thread::park_timeout(Duration::from_millis(10)),
            }
        }
        let mut shapes = Vec::new();
        while let Some(shape) = state.next_body() {
            shapes.push(shape.map_err(|e| LoadError::Failed(e.message))?);
        }
        Ok(Self {
            far: Arc::new(files.far),
            source,
            shapes,
            state: Mutex::new(Some(state)),
            reader: resources.clone(),
        })
    }

    pub fn slots(&self) -> u32 {
        (self.source.capacity + 6).min(self.source.desc.chunks.len()) as u32
    }

    pub fn upload(&self, renderer: &mut Renderer, id: TerrainId) -> Result<Seed, RenderError> {
        let format = renderer.terrain_chunk_format(id)?;
        let mut state = self
            .state
            .try_lock()
            .expect("exclusive scene upload")
            .take()
            .expect("one upload per scene");
        let mut group = Vec::new();
        while let Some(chunk) = state.next_full(&format) {
            let chunk = chunk.map_err(|e| RenderError::InvalidTerrain(e.message))?;
            let [x, z] = chunk.coord();
            state.set_full(ChunkCoord::new(x, z), Some(FullChunk::Published));
            group.push(chunk);
            if group.len() == 2 {
                renderer.set_prepared_terrain_chunks(id, std::mem::take(&mut group))?;
            }
        }
        if !group.is_empty() {
            renderer.set_prepared_terrain_chunks(id, group)?;
        }
        Ok(Seed::new(
            state,
            self.far.clone(),
            format,
            Arc::new(self.reader.clone()),
        ))
    }
}

type SharedSnapshot = Arc<Mutex<engine_script::TerrainSnapshot>>;

struct Active {
    snapshot: SharedSnapshot,
    far: Arc<TerrainFar>,
    state: TerrainState,
    format: Arc<engine_render::TerrainChunkFormat>,
    reader: Arc<dyn state::ChunkReader>,
}

#[derive(Clone)]
pub(crate) struct Seed {
    active: Arc<Mutex<Option<Active>>>,
    snapshot: SharedSnapshot,
}

impl Seed {
    fn new(
        state: TerrainState,
        far: Arc<TerrainFar>,
        format: Arc<engine_render::TerrainChunkFormat>,
        reader: Arc<dyn state::ChunkReader>,
    ) -> Self {
        let snapshot = Arc::new(Mutex::new(state.snapshot(&far)));
        Self {
            snapshot: snapshot.clone(),
            active: Arc::new(Mutex::new(Some(Active {
                snapshot,
                far,
                state,
                format,
                reader,
            }))),
        }
    }

    pub fn snapshot(&self) -> engine_script::TerrainSnapshot {
        self.snapshot.lock().unwrap().clone()
    }
}
impl std::fmt::Debug for Seed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Terrain stream")
    }
}
