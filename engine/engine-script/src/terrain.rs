//! Immutable CPU data for one terrain path. Placement belongs to the queried object.
use engine_terrain::{ChunkCoord, SurfacePoint, Terrain, TerrainChunk, TerrainFar, TerrainSurface};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum TerrainSnapshot {
    Full(Arc<Terrain>),
    Regional {
        coverage: engine_terrain::TerrainCoverage<'static>,
        chunks: Arc<BTreeMap<ChunkCoord, Arc<TerrainChunk>>>,
        leaves: Arc<BTreeMap<ChunkCoord, Arc<engine_terrain::TerrainFarChunk>>>,
        stale: Arc<BTreeSet<ChunkCoord>>,
    },
    Streaming {
        far: Arc<TerrainFar>,
        chunks: Arc<BTreeMap<ChunkCoord, Arc<TerrainChunk>>>,
        stale: Arc<BTreeSet<ChunkCoord>>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerrainMiss {
    Outside,
    NotLoaded,
}

impl TerrainSnapshot {
    fn locate(
        &self,
        origin: [f64; 3],
        x: f64,
        z: f64,
    ) -> Result<(SurfacePoint, Option<&TerrainChunk>), TerrainMiss> {
        let (point, chunk) = match self {
            Self::Full(t) => {
                let desc = t.desc();
                let p = SurfacePoint::locate_exact(
                    origin,
                    x,
                    z,
                    desc.cell_size,
                    desc.height_step,
                    |c| t.chunk(c).is_some(),
                )
                .ok_or(TerrainMiss::Outside)?;
                let chunk = t.chunk(p.coord());
                (p, chunk)
            }
            Self::Regional {
                coverage,
                chunks,
                stale,
                ..
            } => {
                let desc = coverage.description();
                let p = SurfacePoint::locate_exact(
                    origin,
                    x,
                    z,
                    desc.cell_size,
                    desc.height_step,
                    |c| coverage.contains(c),
                )
                .ok_or(TerrainMiss::Outside)?;
                if stale.contains(&p.coord()) {
                    return Err(TerrainMiss::NotLoaded);
                }
                let chunk = chunks.get(&p.coord()).map(Arc::as_ref);
                (p, chunk)
            }
            Self::Streaming { far, chunks, stale } => {
                let p = SurfacePoint::locate_exact(
                    origin,
                    x,
                    z,
                    far.cell_size(),
                    far.height_step(),
                    |c| far.chunk(c).is_some(),
                )
                .ok_or(TerrainMiss::Outside)?;
                if stale.contains(&p.coord()) {
                    return Err(TerrainMiss::NotLoaded);
                }
                let chunk = chunks.get(&p.coord()).map(Arc::as_ref);
                (p, chunk)
            }
        };
        Ok((point, chunk))
    }

    pub fn is_loaded(&self, origin: [f32; 3], x: f64, z: f64) -> bool {
        self.is_loaded_exact(origin.map(f64::from), x, z)
    }

    pub fn sample(
        &self,
        origin: [f32; 3],
        x: f64,
        z: f64,
        allow_approximate: bool,
    ) -> Result<TerrainSurface, TerrainMiss> {
        self.sample_exact(origin.map(f64::from), x, z, allow_approximate)
    }

    /// [`Self::is_loaded`] with an origin that `f32` cannot represent far from zero.
    pub fn is_loaded_exact(&self, origin: [f64; 3], x: f64, z: f64) -> bool {
        matches!(self.locate(origin, x, z), Ok((_, Some(_))))
    }

    /// [`Self::sample`] with an origin that `f32` cannot represent far from zero.
    pub fn sample_exact(
        &self,
        origin: [f64; 3],
        x: f64,
        z: f64,
        allow_approximate: bool,
    ) -> Result<TerrainSurface, TerrainMiss> {
        let (point, chunk) = self.locate(origin, x, z)?;
        if let Some(chunk) = chunk {
            return point.exact(chunk).ok_or(TerrainMiss::NotLoaded);
        }
        if allow_approximate && let Self::Regional { leaves, .. } = self {
            return leaves
                .get(&point.coord())
                .and_then(|c| point.approximate(c))
                .ok_or(TerrainMiss::NotLoaded);
        }
        if allow_approximate && let Self::Streaming { far, .. } = self {
            return far
                .chunk(point.coord())
                .and_then(|c| point.approximate(c))
                .ok_or(TerrainMiss::NotLoaded);
        }
        Err(TerrainMiss::NotLoaded)
    }
}

pub(crate) struct TerrainQuery {
    pub snapshot: Option<TerrainSnapshot>,
    pub origin: [f64; 3],
    pub x: f64,
    pub z: f64,
}

impl TerrainQuery {
    pub fn is_loaded(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.is_loaded_exact(self.origin, self.x, self.z))
    }

    pub fn sample(&self, allow: bool) -> Result<TerrainSurface, TerrainMiss> {
        self.snapshot
            .as_ref()
            .ok_or(TerrainMiss::NotLoaded)?
            .sample_exact(self.origin, self.x, self.z, allow)
    }
}
