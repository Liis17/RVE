//! World-space surface queries for a specific terrain object.
use crate::abi::*;
use crate::{Object, Vec3};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainLayer {
    pub id: u8,
    pub weight: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerrainSample {
    pub height: f64,
    pub normal: Vec3,
    pub layers: Vec<TerrainLayer>,
    pub approximate: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerrainError {
    Outside,
    NotLoaded,
    InvalidObject,
    InvalidPoint,
    Unavailable,
}

impl std::fmt::Display for TerrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Outside => "point outside terrain coverage",
            Self::NotLoaded => "terrain data not loaded",
            Self::InvalidObject => "expected a live terrain object",
            Self::InvalidPoint => "terrain coordinates must be finite",
            Self::Unavailable => "terrain queries unavailable",
        })
    }
}

impl std::error::Error for TerrainError {}

fn status(code: u32) -> Result<(), TerrainError> {
    Err(match code {
        RVE_TERRAIN_OK => return Ok(()),
        RVE_TERRAIN_OUTSIDE => TerrainError::Outside,
        RVE_TERRAIN_NOT_LOADED => TerrainError::NotLoaded,
        RVE_TERRAIN_INVALID_OBJECT => TerrainError::InvalidObject,
        RVE_TERRAIN_INVALID_POINT => TerrainError::InvalidPoint,
        _ => TerrainError::Unavailable,
    })
}

/// Immutable view for the current callback.
pub struct Terrain<'a> {
    pub(crate) host: &'a RveHost,
}

impl Terrain<'_> {
    /// Samples exact data first. Pass true to also accept the far grid.
    pub fn sample(
        &self,
        terrain: Object,
        x: f64,
        z: f64,
        allow_approximate: bool,
    ) -> Result<TerrainSample, TerrainError> {
        let callback = self.host.terrain_sample.ok_or(TerrainError::Unavailable)?;
        let mut out = RveTerrainSample::default();
        let flags = if allow_approximate {
            RVE_TERRAIN_ALLOW_APPROXIMATE
        } else {
            0
        };
        // SAFETY: the host and writable output live through this synchronous call.
        status(unsafe { callback(self.host.call_ctx(), terrain.handle, x, z, flags, &mut out) })?;
        let layers = out
            .layers
            .get(..out.layer_count as usize)
            .ok_or(TerrainError::Unavailable)?;
        let [nx, ny, nz] = out.normal;
        Ok(TerrainSample {
            height: out.height,
            normal: Vec3::new(nx as f32, ny as f32, nz as f32),
            approximate: out.flags & RVE_TERRAIN_APPROXIMATE != 0,
            layers: layers
                .iter()
                .map(|l| TerrainLayer {
                    id: l.id as u8,
                    weight: l.weight,
                })
                .collect(),
        })
    }

    /// True only when an exact query at this point can succeed.
    pub fn is_loaded(&self, terrain: Object, x: f64, z: f64) -> Result<bool, TerrainError> {
        let callback = self
            .host
            .terrain_is_loaded
            .ok_or(TerrainError::Unavailable)?;
        // SAFETY: the context lives through this synchronous call.
        match status(unsafe { callback(self.host.call_ctx(), terrain.handle, x, z) }) {
            Ok(()) => Ok(true),
            Err(TerrainError::Outside | TerrainError::NotLoaded) => Ok(false),
            Err(error) => Err(error),
        }
    }
}
