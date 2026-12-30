//! Подгрузка чанков в оконном player.
mod far;
use engine_scene_render::terrain_stream as plan;
mod regional;
mod state;
mod worker;
pub(crate) use worker::{Output, Worker};

use crate::prefabs::LoadError;
use engine_files::VirtualPath;
use engine_physics::TerrainChunkShape;
#[cfg(test)]
use engine_physics::WorldBounds;
use engine_render::{RenderError, Renderer, TerrainId};
use engine_resources::ResourceHandle;
use engine_scene::{ViewOrigin, WorldPoint};
use engine_terrain::{ChunkCoord, MAX_STREAMED_CHUNK_BYTES, TerrainDesc, TerrainFar};
#[cfg(test)]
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
    pub far: Option<Arc<TerrainFar>>,
    pub nav: Option<[u8; 32]>,
    pub hierarchy: Option<(
        Arc<engine_terrain::FarHierarchy<'static>>,
        engine_render::TerrainHierarchyBudget,
    )>,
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
    pub moving: &'a [engine_physics::query::TerrainMotion],
    pub distances: Vec<Option<f32>>,
    pub collides: bool,
    pub disabled: &'a HashSet<u8>,
    pub maps: &'a engine_scene_render::TerrainLayerMaps,
    pub far: f64,
    pub resources: usize,
    pub nav: bool,
}

impl Initial {
    /// Read one full source independently of the render window and installed shapes.
    /// The digest owns its index cache, so I/O neither locks nor mutates worker state.
    pub(crate) fn network_shape(
        &self,
        coord: ChunkCoord,
        indices: &mut regional::IndexCache,
    ) -> Result<TerrainChunkShape, engine_physics::PhysicsSceneError> {
        use engine_physics::PhysicsSceneError::MissingTerrain;
        let manifest = VirtualPath::parse(&self.source.path)
            .map_err(|e| MissingTerrain(format!("/{}: {e}", self.source.path)))?;
        let file = TerrainDesc::chunk_path(&manifest, coord)
            .map_err(|e| MissingTerrain(format!("/{}: {e}", self.source.path)))?;
        let path = format!("/{}", file.as_str());
        let missing = || MissingTerrain(path.clone());
        let (len, hash) = if let Some((hierarchy, _)) = &self.hierarchy {
            let index = indices
                .get(&self.reader, &manifest, hierarchy, coord)
                .map_err(|e| MissingTerrain(format!("{path}: {}", e.message())))?;
            let entry = index.entry(coord).ok_or_else(missing)?;
            (entry.file_len, entry.content_hash)
        } else {
            let entry = self
                .far
                .as_ref()
                .and_then(|far| far.chunk(coord))
                .ok_or_else(missing)?;
            (entry.file_len(), *entry.content_hash())
        };
        let read_error = |e| MissingTerrain(format!("{path}: {e}"));
        let size = self
            .reader
            .stat(&path)
            .and_then(|r| r.wait())
            .map_err(read_error)?
            .size;
        if size != len || len > MAX_STREAMED_CHUNK_BYTES {
            return Err(MissingTerrain(format!("{path}: invalid full file length")));
        }
        let bytes = self
            .reader
            .read_range(&path, 0..len)
            .and_then(|r| r.wait())
            .map_err(read_error)?;
        let invalid = |e| MissingTerrain(format!("{path}: {e}"));
        let chunk = engine_terrain::TerrainChunk::decode(&bytes, coord).map_err(invalid)?;
        if bytes.len() as u64 != len || chunk.content_hash() != hash {
            return Err(MissingTerrain(format!(
                "{path}: чанк не соответствует дальним данным"
            )));
        }
        self.source.desc.validate_chunk(&chunk).map_err(invalid)?;
        TerrainChunkShape::from_chunk(&chunk, &self.source.desc)
            .map_err(|e| MissingTerrain(format!("{path}: {e}")))
    }

    pub fn load(
        resources: &ResourceHandle,
        manifest: &VirtualPath,
        desc: TerrainDesc,
        start: Start<'_>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<Self, LoadError> {
        let large = desc.chunks.len() > engine_terrain::MAX_FAR_CHUNKS;
        // Large scenes never consult a stray v1 file, even in a loose project.
        let use_regions = if large {
            true
        } else {
            let legacy =
                TerrainDesc::far_path(manifest).map_err(|e| LoadError::Failed(e.to_string()))?;
            match resources.stat(format!("/{legacy}")).and_then(|r| r.wait()) {
                Ok(_) => false,
                Err(e) if e.kind() == engine_resources::ResourceErrorKind::NotFound => true,
                Err(e) => return Err(LoadError::Failed(format!("/{legacy}: {e}"))),
            }
        };
        let fallback = !large && !resources.is_packed();
        let failure = |error| match error {
            _ if interrupted() => LoadError::Interrupted,
            LoadError::Failed(e) if large => LoadError::Failed(format!(
                "/{manifest}: RVTF v2 regions required, save the terrain in the editor or rebuild the archives: {e}"
            )),
            other => other,
        };
        if use_regions {
            let budget = engine_render::TerrainHierarchyBudget::for_scene(
                start.resources,
                start.distances.len(),
            );
            let means = engine_scene_render::terrain_material_means(start.maps)
                .map_err(LoadError::Failed)?;
            let regional = regional::Regional::open(
                Arc::new(resources.clone()),
                manifest,
                &desc,
                &means,
                budget,
                start.nav,
                interrupted,
            );
            match regional {
                Ok(r) => {
                    budget.check_window(desc.chunks.len()).map_err(|e| {
                        LoadError::Failed(format!("/{manifest}: RVTF v2: {e}; reduce terrain instances or resources in the scene"))
                    })?;
                    let retry = fallback.then(|| desc.clone());
                    let result = Self::prepare(
                        resources,
                        manifest,
                        desc,
                        &start,
                        interrupted,
                        Some(Box::new(r)),
                        false,
                    )
                    .map_err(failure);
                    return match (result, retry) {
                        (Err(LoadError::Failed(e)), Some(desc)) => {
                            log::warn!("[terrain] {e}; rebuilding RVTF v1 in memory");
                            Self::prepare(
                                resources,
                                manifest,
                                desc,
                                &start,
                                interrupted,
                                None,
                                false,
                            )
                        }
                        (result, _) => result,
                    };
                }
                Err(LoadError::Failed(e)) if fallback && !interrupted() => {
                    log::warn!("[terrain] {e}; rebuilding RVTF v1 in memory")
                }
                Err(e) => return Err(failure(e)),
            }
        }
        Self::prepare(resources, manifest, desc, &start, interrupted, None, false)
    }

    fn prepare(
        resources: &ResourceHandle,
        manifest: &VirtualPath,
        desc: TerrainDesc,
        start: &Start<'_>,
        interrupted: &dyn Fn() -> bool,
        regional: Option<Box<regional::Regional>>,
        rebuild: bool,
    ) -> Result<Self, LoadError> {
        let (far, files, hashes, nav) = if let Some(r) = regional.as_ref() {
            (None, Default::default(), Default::default(), r.nav)
        } else {
            let files = far::load(resources, manifest, &desc, interrupted, rebuild)?;
            let f = Arc::new(files.far);
            let hashes = f
                .chunks()
                .iter()
                .map(|c| (c.coord(), *c.content_hash()))
                .collect();
            let nav = start.nav.then(|| {
                engine_nav_scene::terrain_hash(
                    desc.cell_size,
                    desc.height_step,
                    f.chunks().iter().map(|c| (c.coord(), *c.heights_hash())),
                )
            });
            (Some(f), files.paths, hashes, nav)
        };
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
        let capacity = if regional.is_some() {
            area.capacity()
        } else {
            area.legacy_capacity()
        }
        .saturating_mul(start.distances.len())
        .min(desc.chunks.len())
        .min(
            regional
                .as_ref()
                .map_or(usize::MAX, |r| r.budget.full_limit()),
        );
        let source = Arc::new(TerrainSource {
            path,
            desc,
            area,
            capacity,
            files,
            hashes,
            collides: start.collides,
        });
        if capacity == 0 {
            return Err(LoadError::Failed(format!(
                "/{}: no full terrain slots",
                source.path
            )));
        }
        let mut state = TerrainState::new(source.clone());
        let hierarchy = regional.as_ref().map(|r| (r.hierarchy.clone(), r.budget));
        state.regional = regional;
        state.far_distance = start.far;
        state.initial = true;
        state.body_limit = (engine_physics::MAX_TERRAIN_BODIES
            / start.resources.max(1)
            / start.distances.len().max(1))
        .min(256 / start.resources.max(1));
        state.set_demand(
            far.as_deref(),
            &[([0.; 3], 0)],
            Some(start.moving),
            &Default::default(),
            &Default::default(),
        );
        state.update(&start.cameras, &start.origins, Some(&[]));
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
                Some(Err(error))
                    if error.stale
                        && state.regional.is_none()
                        && !rebuild
                        && !resources.is_packed() =>
                {
                    // Release outstanding requests and decoded data before the single rebuild.
                    drop(state);
                    drop(far);
                    let desc = Arc::try_unwrap(source)
                        .expect("no published terrain before Ready")
                        .desc;
                    return Self::prepare(
                        resources,
                        manifest,
                        desc,
                        start,
                        interrupted,
                        None,
                        true,
                    );
                }
                Some(Err(error)) => return Err(LoadError::Failed(error.message)),
                Some(Ok(())) => {}
                None => thread::park_timeout(Duration::from_millis(10)),
            }
        }
        let mut shapes = Vec::new();
        while let Some(shape) = state.next_body() {
            shapes.push(shape.map_err(|e| LoadError::Failed(e.message))?);
        }
        if let Some(r) = &mut state.regional {
            while r.advance(&source.area).map_err(LoadError::Failed)? {
                if interrupted() {
                    return Err(LoadError::Interrupted);
                }
            }
        }
        if let Some(r) = &state.regional {
            for &c in &state.plan.full {
                if !r.desired.iter().any(|&(k, f)| f && k.coord == [c.x, c.z]) {
                    return Err(LoadError::Failed(format!(
                        "/{}: initial chain exceeds terrain page budget",
                        source.path
                    )));
                }
            }
        }
        state.startup.extend(
            state
                .plan
                .bodies
                .iter()
                .take(state.plan.under_count)
                .copied(),
        );
        state.initial = false;
        Ok(Self {
            far,
            nav,
            hierarchy,
            source,
            shapes,
            state: Mutex::new(Some(state)),
            reader: resources.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) fn snapshot_before_upload(&self) -> engine_script::TerrainSnapshot {
        self.state
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot(self.far.as_ref())
    }

    pub fn slots(&self) -> u32 {
        if let Some((_, budget)) = &self.hierarchy {
            return self.source.capacity as u32 + budget.full_reserve;
        }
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
        if let Some(r) = &mut state.regional {
            loop {
                let pages = r
                    .batch(&format, &state.chunks, &state.source.area)
                    .map_err(RenderError::InvalidTerrain)?;
                if pages.is_empty() {
                    if !r.desired.iter().all(|(k, f)| r.installed.get(k) == Some(f)) {
                        return Err(RenderError::InvalidTerrain(
                            "incomplete initial terrain window".into(),
                        ));
                    }
                    break;
                }
                let installed = renderer
                    .publish_initial_terrain_window(id, &r.desired, pages)?
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>();
                let progress = |resident: &std::collections::BTreeMap<_, bool>| {
                    resident.len() + resident.values().filter(|&&full| full).count()
                };
                if progress(&installed) <= progress(&r.installed) {
                    return Err(RenderError::InvalidTerrain(
                        "initial terrain residency stalled".into(),
                    ));
                }
                r.installed = installed;
                r.dirty = false;
            }
            return Ok(Seed::new(
                state,
                None,
                format,
                Arc::new(self.reader.clone()),
            ));
        }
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
    far: Option<Arc<TerrainFar>>,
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
        far: impl Into<Option<Arc<TerrainFar>>>,
        format: Arc<engine_render::TerrainChunkFormat>,
        reader: Arc<dyn state::ChunkReader>,
    ) -> Self {
        let far = far.into();
        let snapshot = Arc::new(Mutex::new(state.snapshot(far.as_ref())));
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
