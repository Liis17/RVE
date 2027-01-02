//! Мягкие тела: тетраэдральная сетка внутри модели и расчёт её деформации на CPU.

use std::fmt;

mod body;
mod cage;
mod surface;
#[cfg(test)]
mod tests;

pub use body::{
    MAX_SOFT_MICROSTEPS, MAX_SOFT_POISSON_RATIO, SoftBody, SoftBodySettings, step_soft_bodies,
};
pub use cage::{
    CageDiagnostics, MAX_SOFT_BUILD_WORK, MAX_SOFT_INPUT_TRIANGLES, MAX_SOFT_INPUT_VERTICES,
    MAX_SOFT_NODES, MAX_SOFT_REGIONS, MAX_SOFT_RESOLUTION, MIN_SOFT_RESOLUTION, RegionInterior,
    SoftCage, SoftRegion, SoftVertex, build_soft_regions, build_soft_volume,
};

/// Отказ при построении сетки или расчёте мягкого тела. `region` — номер зоны во входном списке,
/// для целой модели — 0.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoftBodyError {
    NonFiniteInput,
    OutsideWorld,
    EmptyMesh,
    TooManyVertices,
    TooManyTriangles,
    InvalidTriangleIndex,
    InvalidResolution,
    NoRegions,
    TooManyRegions,
    InvalidRegion { region: usize },
    RegionMissesSurface { region: usize },
    UnrepresentableGrid { region: usize },
    TooComplex { region: usize },
    NoInterior { region: usize },
    AmbiguousInterior { region: usize },
    TooManyNodes { region: usize },
    NoFreeNodes { region: usize },
    InvalidSettings,
    InvalidTimeStep,
    TargetCountMismatch,
}

impl fmt::Display for SoftBodyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (message, region) = match *self {
            Self::NonFiniteInput => ("soft body input must be finite", None),
            Self::OutsideWorld => ("position is outside the supported world range", None),
            Self::EmptyMesh => ("soft body mesh has no usable triangles", None),
            Self::TooManyVertices => ("soft body mesh exceeds the vertex limit", None),
            Self::TooManyTriangles => ("soft body mesh exceeds the triangle limit", None),
            Self::InvalidTriangleIndex => ("soft body mesh index is out of range", None),
            Self::InvalidResolution => ("soft body resolution is out of range", None),
            Self::NoRegions => ("soft body requires at least one region", None),
            Self::TooManyRegions => ("soft body exceeds the region limit", None),
            Self::InvalidRegion { region } => (
                "region requires a unit rotation, positive radii and falloff in (0, 1]",
                Some(region),
            ),
            Self::RegionMissesSurface { region } => {
                ("region does not own any surface vertex", Some(region))
            }
            Self::UnrepresentableGrid { region } => (
                "cage cells are too small for f32 coordinates at this distance from the model origin",
                Some(region),
            ),
            Self::TooComplex { region } => (
                "mesh needs too much work: lower the resolution or split large triangles",
                Some(region),
            ),
            Self::NoInterior { region } => (
                "mesh has no interior here: raise the resolution or use the ellipsoid interior",
                Some(region),
            ),
            Self::AmbiguousInterior { region } => (
                "mesh is too open to tell inside from outside: use the ellipsoid interior",
                Some(region),
            ),
            Self::TooManyNodes { region } => ("soft cage exceeds the node limit", Some(region)),
            Self::NoFreeNodes { region } => (
                "resolution is too low: every cage node is pinned",
                Some(region),
            ),
            Self::InvalidSettings => ("soft body settings are out of range", None),
            Self::InvalidTimeStep => (
                "time step is out of range for the number of microsteps",
                None,
            ),
            Self::TargetCountMismatch => ("soft body requires one target per cage node", None),
        };
        match region {
            Some(region) => write!(formatter, "region {region}: {message}"),
            None => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SoftBodyError {}
