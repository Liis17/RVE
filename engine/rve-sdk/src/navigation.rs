//! Path queries over the navigation mesh baked for the current scene.
use crate::Vec3;
use crate::abi::{
    RVE_NAV_COMPLETE, RVE_NAV_INVALID_POINT, RVE_NAV_MAX_POINTS, RVE_NAV_PARTIAL,
    RVE_NAV_PATH_TOO_LONG, RVE_NAV_SEARCH_LIMIT, RVE_NAV_START_OFF_MESH, RveHost,
};

/// Whether a path reaches its goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavPathStatus {
    /// The path ends at the goal.
    Complete,
    /// The goal is unreachable or off the mesh; the path ends at the closest reachable point.
    Partial,
}

/// Path over the navigation mesh; points run from the start to the end, both included.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPath {
    pub status: NavPathStatus,
    pub points: Vec<Vec3>,
}

/// Reason a path query returned no path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavError {
    /// The scene has no usable navigation mesh, the host is older than ABI 36, or the script is
    /// still being created.
    Unavailable,
    /// There is no navigation mesh under the start point.
    StartOffMesh,
    /// The search visited too many polygons.
    SearchLimit,
    /// The path needs more than 256 points.
    PathTooLong,
    /// A coordinate is not finite.
    InvalidPoint,
}

impl std::fmt::Display for NavError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the scene has no usable navigation mesh",
            Self::StartOffMesh => "the path start is off the navigation mesh",
            Self::SearchLimit => "the path search visited too many polygons",
            Self::PathTooLong => "the path has too many points",
            Self::InvalidPoint => "path points must be finite",
        })
    }
}

impl std::error::Error for NavError {}

/// Call-scoped access to the navigation mesh of the current scene.
pub struct Navigation<'a> {
    pub(crate) host: &'a RveHost,
}

impl Navigation<'_> {
    /// Finds a path between two world points synchronously.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Result<NavPath, NavError> {
        let callback = self.host.nav_find_path.ok_or(NavError::Unavailable)?;
        let mut points = vec![[0.0_f32; 3]; RVE_NAV_MAX_POINTS as usize];
        let mut count = 0_u32;
        // SAFETY: the context, inputs and output buffers live for this synchronous call.
        let code = unsafe {
            callback(
                self.host.call_ctx(),
                &[from.x, from.y, from.z],
                &[to.x, to.y, to.z],
                points.as_mut_ptr(),
                RVE_NAV_MAX_POINTS,
                &mut count,
            )
        };
        let status = match code {
            RVE_NAV_COMPLETE => NavPathStatus::Complete,
            RVE_NAV_PARTIAL => NavPathStatus::Partial,
            RVE_NAV_START_OFF_MESH => return Err(NavError::StartOffMesh),
            RVE_NAV_SEARCH_LIMIT => return Err(NavError::SearchLimit),
            RVE_NAV_PATH_TOO_LONG => return Err(NavError::PathTooLong),
            RVE_NAV_INVALID_POINT => return Err(NavError::InvalidPoint),
            _ => return Err(NavError::Unavailable),
        };
        points.truncate(count as usize);
        Ok(NavPath {
            status,
            points: points
                .into_iter()
                .map(|[x, y, z]| Vec3::new(x, y, z))
                .collect(),
        })
    }
    /// Queries a tiled navigation map with precise world points in metres.
    pub fn find_path64(&self, from: [f64; 3], to: [f64; 3]) -> Result<NavPath64, NavError> {
        let callback = self.host.nav_find_path64.ok_or(NavError::Unavailable)?;
        let mut points = vec![[0.0_f64; 3]; RVE_NAV_MAX_POINTS as usize];
        let mut count = 0_u32;
        // SAFETY: the context, inputs and output buffers live for this synchronous call.
        let code = unsafe {
            callback(
                self.host.call_ctx(),
                &from,
                &to,
                points.as_mut_ptr(),
                RVE_NAV_MAX_POINTS,
                &mut count,
            )
        };
        let status = match code {
            RVE_NAV_COMPLETE => NavPathStatus::Complete,
            RVE_NAV_PARTIAL => NavPathStatus::Partial,
            RVE_NAV_START_OFF_MESH => return Err(NavError::StartOffMesh),
            RVE_NAV_SEARCH_LIMIT => return Err(NavError::SearchLimit),
            RVE_NAV_PATH_TOO_LONG => return Err(NavError::PathTooLong),
            RVE_NAV_INVALID_POINT => return Err(NavError::InvalidPoint),
            _ => return Err(NavError::Unavailable),
        };
        if count > RVE_NAV_MAX_POINTS {
            return Err(NavError::PathTooLong);
        }
        points.truncate(count as usize);
        Ok(NavPath64 { status, points })
    }
}

/// World-space path in metres from the tiled map.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPath64 {
    pub status: NavPathStatus,
    pub points: Vec<[f64; 3]>,
}
