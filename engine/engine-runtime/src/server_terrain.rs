//! CPU-only terrain for large headless scenes. Validation owns no resident
//! window. The live scene owns its requests, bindings and script snapshots.
mod demand;
mod worker;

use crate::prefabs::LoadError;
use engine_files::VirtualPath;
use engine_physics::{
    ExactPosition, MAX_QUERY_CANDIDATES, MAX_TERRAIN_BODIES, PhysicsSceneDesc, TerrainChunkShape,
    TerrainFieldInfo, TerrainIndex,
};
use engine_resources::{ResourceError, ResourceErrorKind, ResourceHandle};
use engine_scene::World;
use engine_script::TerrainSnapshot;
use engine_terrain::{
    ChunkCoord, MAX_STREAMED_CHUNK_BYTES, TerrainChunk, TerrainCoverage, TerrainDesc, TerrainError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub(crate) use worker::Stream;

const SAMPLES: usize = 128;
const STAGING: usize = 7;
type Key = (usize, ChunkCoord);

#[derive(Debug)]
struct Revision {
    len: u64,
    content: [u8; 32],
    field: TerrainFieldInfo,
}

#[derive(Debug)]
pub(crate) struct Source {
    manifest: VirtualPath,
    resources: ResourceHandle,
    coverage: TerrainCoverage<'static>,
    revisions: BTreeMap<ChunkCoord, Revision>,
    pub index: Arc<TerrainIndex>,
    pub nav: [u8; 32],
}

pub(crate) struct Initial {
    pub source: Arc<Source>,
    pub shapes: Vec<TerrainChunkShape>,
    pub samples: TerrainSnapshot,
}

#[derive(Debug)]
enum ReadError {
    Retry,
    Budget(String),
    Failed(String),
}

fn read(
    resources: &ResourceHandle,
    manifest: &VirtualPath,
    c: ChunkCoord,
    expected: Option<&Revision>,
) -> Result<(TerrainChunk, u64, [u8; 32]), ReadError> {
    let file = TerrainDesc::chunk_path(manifest, c)
        .map_err(|e| ReadError::Failed(format!("/{manifest}: {e}")))?;
    let name = format!("/{file}");
    let failed = |e: ResourceError| match e.kind() {
        ResourceErrorKind::QueueFull | ResourceErrorKind::Cancelled => ReadError::Retry,
        ResourceErrorKind::BudgetExceeded => ReadError::Budget(format!("{name}: {e}")),
        _ => ReadError::Failed(format!("{name}: {e}")),
    };
    let len = resources
        .stat(&name)
        .and_then(|r| r.wait())
        .map_err(failed)?
        .size;
    if len > MAX_STREAMED_CHUNK_BYTES || expected.is_some_and(|r| r.len != len) {
        return Err(ReadError::Failed(format!(
            "{name}: invalid chunk length {len}, limit {MAX_STREAMED_CHUNK_BYTES} or changed revision"
        )));
    }
    let bytes = resources
        .read_range(&name, 0..len)
        .and_then(|r| r.wait())
        .map_err(failed)?;
    let chunk =
        TerrainChunk::decode(&bytes, c).map_err(|e| ReadError::Failed(format!("{name}: {e}")))?;
    let content = chunk.content_hash();
    if bytes.len() as u64 != len || expected.is_some_and(|r| r.content != content) {
        return Err(ReadError::Failed(format!(
            "{name}: changed since validation"
        )));
    }
    Ok((chunk, len, content))
}

impl Source {
    pub fn desc(&self) -> &TerrainDesc {
        self.coverage.description()
    }
    pub fn field(&self, c: ChunkCoord) -> Option<TerrainFieldInfo> {
        Some(self.revisions.get(&c)?.field)
    }
    fn path(&self) -> &str {
        self.manifest.as_str()
    }
    fn validate(
        resources: &ResourceHandle,
        manifest: VirtualPath,
        desc: TerrainDesc,
        stop: &dyn Fn() -> bool,
    ) -> Result<Self, LoadError> {
        let fail = |e| LoadError::Failed(format!("/{manifest}: {e}"));
        let coverage = TerrainCoverage::owned(desc).map_err(fail)?;
        let desc = coverage.description();
        let mut revisions = BTreeMap::new();
        let mut heights = BTreeMap::new();
        for (region, _) in coverage.regions() {
            let mut failure = None;
            let mut last = None;
            let result = coverage.validate_region(region, |coord| {
                last = Some(coord);
                let mut load = || {
                    let (chunk, len, content) =
                        startup_read(resources, &manifest, coord, revisions.get(&coord), stop)?;
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        revisions.entry(coord)
                    {
                        let shape = TerrainChunkShape::from_chunk(&chunk, desc).map_err(|e| {
                            LoadError::Failed(format!("/{manifest} {coord:?}: {e}"))
                        })?;
                        entry.insert(Revision {
                            len,
                            content,
                            field: shape.field_info(desc),
                        });
                        heights.insert(coord, chunk.heights_hash());
                    }
                    Ok((chunk, len))
                };
                load().map_err(|e| {
                    failure = Some(e);
                    TerrainError::ChunkMissing(coord)
                })
            });
            if let Err(e) = result {
                if let Some(error) = failure {
                    return Err(error);
                }
                let file = |c| {
                    TerrainDesc::chunk_path(&manifest, c)
                        .map_or_else(|_| format!("{c:?}"), |p| format!("/{p}"))
                };
                let paths = match e {
                    TerrainError::SeamMismatch { a, b } => format!("{} and {}", file(a), file(b)),
                    _ => last.map_or_else(|| format!("region {region:?}"), file),
                };
                return Err(LoadError::Failed(format!("/{manifest}: {paths}: {e}")));
            }
        }
        let nav =
            engine_nav_scene::terrain_hash(desc.cell_size, desc.height_step, heights.into_iter());
        let index = Arc::new(TerrainIndex::new(
            revisions
                .iter()
                .map(|(&c, r)| (c, r.field.bounds))
                .collect(),
        ));
        Ok(Self {
            manifest,
            resources: resources.clone(),
            coverage,
            revisions,
            index,
            nav,
        })
    }
}

fn startup_read(
    resources: &ResourceHandle,
    manifest: &VirtualPath,
    c: ChunkCoord,
    revision: Option<&Revision>,
    stop: &dyn Fn() -> bool,
) -> Result<(TerrainChunk, u64, [u8; 32]), LoadError> {
    loop {
        if stop() {
            return Err(LoadError::Interrupted);
        }
        match read(resources, manifest, c, revision) {
            _ if stop() => return Err(LoadError::Interrupted),
            Ok(data) => return Ok(data),
            Err(ReadError::Failed(message) | ReadError::Budget(message)) => {
                return Err(LoadError::Failed(format!("/{manifest}: {message}")));
            }
            Err(ReadError::Retry) => std::thread::park_timeout(std::time::Duration::from_millis(1)),
        }
    }
}

pub(crate) fn capacity(ordinary: usize) -> usize {
    MAX_TERRAIN_BODIES.min(MAX_QUERY_CANDIDATES.saturating_sub(ordinary))
}

pub(crate) struct Startup {
    physics: PhysicsSceneDesc,
    remaining: usize,
    samples: usize,
}

impl Startup {
    pub fn new(physics: PhysicsSceneDesc) -> Self {
        Self {
            remaining: capacity(physics.bodies.len()),
            physics,
            samples: SAMPLES,
        }
    }
    pub fn prepare(
        &mut self,
        resources: &ResourceHandle,
        manifest: VirtualPath,
        desc: TerrainDesc,
        world: &World,
        stop: &dyn Fn() -> bool,
    ) -> Result<Box<Initial>, LoadError> {
        let source = Arc::new(Source::validate(resources, manifest, desc, stop)?);
        let mut required = BTreeSet::new();
        let mut samples = BTreeSet::new();
        let mut copies = 0;
        for o in world.objects() {
            if stop() {
                return Err(LoadError::Interrupted);
            }
            let Some(t) = o.terrain.as_ref().filter(|t| t.terrain == source.manifest) else {
                continue;
            };
            if world.active_in_hierarchy(o.handle) != Some(true) {
                continue;
            }
            let Some(position) = world.current_exact_world_position(o.handle) else {
                continue;
            };
            let origin = ExactPosition::from(position);
            if t.collides {
                copies += 1;
            }
            let mask = 1u32 << o.layer;
            for m in self.physics.terrain_demand_for_layer(None) {
                if t.collides && m.mask & mask != 0 {
                    source.index.visit(origin, m.bounds, |c, _| {
                        required.insert(c);
                        required.len() > self.remaining
                    });
                }
                if samples.len() < self.samples {
                    demand::near(&source, origin, m.bounds.center(), 0., |c, _| {
                        samples.insert(c);
                        samples.len() >= self.samples
                    });
                }
                if required.len() * copies > self.remaining {
                    break;
                }
            }
            if required.len() * copies > self.remaining {
                return Err(LoadError::Failed(format!(
                    "/{}: mandatory terrain supports exceed available body slots ({} remaining, maximum {MAX_TERRAIN_BODIES})",
                    source.path(),
                    self.remaining
                )));
            }
        }
        self.remaining -= required.len() * copies;
        self.samples -= samples.len();
        let mut chunks = BTreeMap::new();
        let mut shapes = Vec::with_capacity(required.len());
        for &c in required.union(&samples) {
            let (chunk, _, _) = startup_read(
                resources,
                &source.manifest,
                c,
                source.revisions.get(&c),
                stop,
            )?;
            if required.contains(&c) {
                shapes.push(
                    TerrainChunkShape::from_chunk(&chunk, source.desc())
                        .map_err(|e| LoadError::Failed(format!("/{} {c:?}: {e}", source.path())))?,
                );
            }
            if samples.contains(&c) {
                chunks.insert(c, Arc::new(chunk));
            }
        }
        let samples = TerrainSnapshot::Regional {
            coverage: source.coverage.clone(),
            chunks: Arc::new(chunks),
            leaves: Default::default(),
            stale: Default::default(),
        };
        Ok(Box::new(Initial {
            source,
            shapes,
            samples,
        }))
    }
}

#[cfg(test)]
mod tests;
