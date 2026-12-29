//! Spline component of an object and world-space queries along it (ABI v39).

use crate::abi::{
    RVE_SPLINE_BEZIER, RVE_SPLINE_BY_DISTANCE, RVE_SPLINE_BY_T, RVE_SPLINE_CATMULL_ROM,
    RVE_SPLINE_EMPTY, RVE_SPLINE_LINEAR, RVE_SPLINE_OK, RVE_SPLINE_POINT_INSERT,
    RVE_SPLINE_POINT_REMOVE, RVE_SPLINE_POINT_SET, RveSplineInfo, RveSplinePoint, RveSplineSample,
};
use crate::{Context, Object, Vec3};

/// How a curve is built from its points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplineKind {
    /// Straight segments.
    Linear,
    /// Smooth centripetal curve through every point.
    #[default]
    CatmullRom,
    /// Cubic Bezier segments shaped by the tangents of the points.
    Bezier,
}

/// Point in the local space of the object. Tangents are offsets from the position and act only on
/// [`SplineKind::Bezier`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SplinePoint {
    pub position: Vec3,
    pub in_tangent: Vec3,
    pub out_tangent: Vec3,
}

impl SplinePoint {
    /// Point without tangents.
    pub const fn new(position: Vec3) -> Self {
        Self {
            position,
            in_tangent: Vec3::ZERO,
            out_tangent: Vec3::ZERO,
        }
    }

    fn to_abi(self) -> RveSplinePoint {
        let array = |value: Vec3| [value.x, value.y, value.z];
        RveSplinePoint {
            position: array(self.position),
            in_tangent: array(self.in_tangent),
            out_tangent: array(self.out_tangent),
        }
    }

    fn from_abi(point: RveSplinePoint) -> Self {
        Self {
            position: vec3(point.position),
            in_tangent: vec3(point.in_tangent),
            out_tangent: vec3(point.out_tangent),
        }
    }
}

/// Spline component of an object: at most one per object and at most 1024 points.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spline {
    pub kind: SplineKind,
    /// Joins the last point to the first one.
    pub closed: bool,
    pub points: Vec<SplinePoint>,
}

/// World-space point of a curve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SplineSample {
    pub position: Vec3,
    /// Unit direction of the curve; zero when it has no direction here.
    pub tangent: Vec3,
    /// Parameter in `0..1` after clamping or wrapping.
    pub t: f32,
    /// Distance from the first point in metres.
    pub distance: f32,
}

/// Curve sample with a precise absolute position in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineSample64 {
    pub position: [f64; 3],
    pub tangent: Vec3,
    pub t: f32,
    pub distance: f32,
}

/// Reason a spline call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplineError {
    /// The host did not provide the requested spline callback.
    Unavailable,
    /// The object is not alive, a value or an index is invalid, or the callback is read-only.
    Rejected,
}

impl std::fmt::Display for SplineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "splines are not available on this host",
            Self::Rejected => "the spline call was rejected",
        })
    }
}

impl std::error::Error for SplineError {}

fn vec3([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(x, y, z)
}

fn accepted(accepted: bool) -> Result<(), SplineError> {
    accepted.then_some(()).ok_or(SplineError::Rejected)
}

/// Maps a query code; `Ok(false)` means there is nothing to read.
fn found(code: u32) -> Result<bool, SplineError> {
    match code {
        RVE_SPLINE_OK => Ok(true),
        RVE_SPLINE_EMPTY => Ok(false),
        _ => Err(SplineError::Rejected),
    }
}

impl Object {
    /// Reads the spline, including writes earlier in this callback. `Ok(None)` means the object has
    /// no spline.
    pub fn spline(&self, ctx: &Context<'_>) -> Result<Option<Spline>, SplineError> {
        let callback = ctx.host.spline_get.ok_or(SplineError::Unavailable)?;
        let mut info = RveSplineInfo::default();
        // SAFETY: the output lives for this synchronous call; null points are valid for zero capacity.
        let code = unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                &mut info,
                std::ptr::null_mut(),
                0,
            )
        };
        if !found(code)? {
            return Ok(None);
        }
        let capacity = info.count;
        let mut points = vec![RveSplinePoint::default(); capacity as usize];
        if capacity > 0 {
            // SAFETY: the buffer holds `capacity` points and lives for this synchronous call.
            let code = unsafe {
                callback(
                    ctx.host.call_ctx(),
                    self.handle,
                    &mut info,
                    points.as_mut_ptr(),
                    capacity,
                )
            };
            if !found(code)? || info.count != capacity {
                return Err(SplineError::Rejected);
            }
        }
        Ok(Some(Spline {
            kind: match info.kind {
                RVE_SPLINE_LINEAR => SplineKind::Linear,
                RVE_SPLINE_CATMULL_ROM => SplineKind::CatmullRom,
                RVE_SPLINE_BEZIER => SplineKind::Bezier,
                _ => return Err(SplineError::Rejected),
            },
            closed: info.closed != 0,
            points: points.into_iter().map(SplinePoint::from_abi).collect(),
        }))
    }

    /// Stages a whole spline, creating the component when the object has none.
    pub fn set_spline(&self, ctx: &mut Context<'_>, spline: &Spline) -> Result<(), SplineError> {
        let callback = ctx.host.spline_set.ok_or(SplineError::Unavailable)?;
        let points = spline
            .points
            .iter()
            .map(|point| point.to_abi())
            .collect::<Vec<_>>();
        let info = RveSplineInfo {
            kind: match spline.kind {
                SplineKind::Linear => RVE_SPLINE_LINEAR,
                SplineKind::CatmullRom => RVE_SPLINE_CATMULL_ROM,
                SplineKind::Bezier => RVE_SPLINE_BEZIER,
            },
            closed: u32::from(spline.closed),
            count: u32::try_from(points.len()).map_err(|_| SplineError::Rejected)?,
        };
        // SAFETY: `points` holds `info.count` elements and lives for this synchronous call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &info, points.as_ptr()) })
    }

    /// Stages removal of the spline. Removing a missing spline succeeds.
    pub fn remove_spline(&self, ctx: &mut Context<'_>) -> Result<(), SplineError> {
        let callback = ctx.host.spline_remove.ok_or(SplineError::Unavailable)?;
        // SAFETY: callback remains valid during this script call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle) })
    }

    /// Stages a new point before `index`, counted from zero. An index equal to the point count
    /// appends it.
    pub fn insert_spline_point(
        &self,
        ctx: &mut Context<'_>,
        index: usize,
        point: SplinePoint,
    ) -> Result<(), SplineError> {
        self.edit_spline_point(ctx, RVE_SPLINE_POINT_INSERT, index, point)
    }

    /// Stages a replacement of the point at `index`, counted from zero.
    pub fn set_spline_point(
        &self,
        ctx: &mut Context<'_>,
        index: usize,
        point: SplinePoint,
    ) -> Result<(), SplineError> {
        self.edit_spline_point(ctx, RVE_SPLINE_POINT_SET, index, point)
    }

    /// Stages removal of the point at `index`, counted from zero.
    pub fn remove_spline_point(
        &self,
        ctx: &mut Context<'_>,
        index: usize,
    ) -> Result<(), SplineError> {
        self.edit_spline_point(ctx, RVE_SPLINE_POINT_REMOVE, index, SplinePoint::default())
    }

    fn edit_spline_point(
        &self,
        ctx: &mut Context<'_>,
        operation: u32,
        index: usize,
        point: SplinePoint,
    ) -> Result<(), SplineError> {
        let callback = ctx.host.spline_edit_point.ok_or(SplineError::Unavailable)?;
        let index = u32::try_from(index).map_err(|_| SplineError::Rejected)?;
        // SAFETY: the point lives for this synchronous call.
        accepted(unsafe {
            callback(
                ctx.host.call_ctx(),
                self.handle,
                operation,
                index,
                &point.to_abi(),
            )
        })
    }

    /// Length of the curve in world metres. `Ok(None)` means there is no spline or it has no points.
    pub fn spline_length(&self, ctx: &Context<'_>) -> Result<Option<f32>, SplineError> {
        let callback = ctx.host.spline_length.ok_or(SplineError::Unavailable)?;
        let mut length = 0.0;
        // SAFETY: the output lives for this synchronous call.
        let code = unsafe { callback(ctx.host.call_ctx(), self.handle, &mut length) };
        Ok(found(code)?.then_some(length))
    }

    /// Samples the curve at `t` in `0..1`, split evenly between the segments. An open curve clamps
    /// `t`, a closed one wraps it. `Ok(None)` means there is no spline or it has no points.
    pub fn sample_spline(
        &self,
        ctx: &Context<'_>,
        t: f32,
    ) -> Result<Option<SplineSample>, SplineError> {
        self.query_spline(ctx, RVE_SPLINE_BY_T, t)
    }

    pub fn sample_spline64(
        &self,
        ctx: &Context<'_>,
        t: f32,
    ) -> Result<Option<SplineSample64>, SplineError> {
        self.query_spline64(ctx, RVE_SPLINE_BY_T, t)
    }

    /// Samples the curve at a distance in world metres from its first point. An open curve clamps the
    /// distance, a closed one wraps it. `Ok(None)` means there is no spline or it has no points.
    pub fn sample_spline_distance(
        &self,
        ctx: &Context<'_>,
        distance: f32,
    ) -> Result<Option<SplineSample>, SplineError> {
        self.query_spline(ctx, RVE_SPLINE_BY_DISTANCE, distance)
    }

    pub fn sample_spline_distance64(
        &self,
        ctx: &Context<'_>,
        distance: f32,
    ) -> Result<Option<SplineSample64>, SplineError> {
        self.query_spline64(ctx, RVE_SPLINE_BY_DISTANCE, distance)
    }

    fn query_spline(
        &self,
        ctx: &Context<'_>,
        mode: u32,
        value: f32,
    ) -> Result<Option<SplineSample>, SplineError> {
        let callback = ctx.host.spline_sample.ok_or(SplineError::Unavailable)?;
        let mut sample = RveSplineSample::default();
        // SAFETY: the output lives for this synchronous call.
        let code = unsafe { callback(ctx.host.call_ctx(), self.handle, mode, value, &mut sample) };
        Ok(found(code)?.then_some(SplineSample {
            position: vec3(sample.position),
            tangent: vec3(sample.tangent),
            t: sample.t,
            distance: sample.distance,
        }))
    }

    fn query_spline64(
        &self,
        ctx: &Context<'_>,
        mode: u32,
        value: f32,
    ) -> Result<Option<SplineSample64>, SplineError> {
        let callback = ctx.host.spline_sample64.ok_or(SplineError::Unavailable)?;
        let mut sample = crate::abi::RveSplineSample64::default();
        // SAFETY: the output lives for this synchronous call.
        let code = unsafe { callback(ctx.host.call_ctx(), self.handle, mode, value, &mut sample) };
        Ok(found(code)?.then_some(SplineSample64 {
            position: sample.position,
            tangent: vec3(sample.tangent),
            t: sample.t,
            distance: sample.distance,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_codes_map_to_results() {
        assert_eq!(found(RVE_SPLINE_OK), Ok(true));
        assert_eq!(found(RVE_SPLINE_EMPTY), Ok(false));
        assert_eq!(found(2), Err(SplineError::Rejected));
        assert_eq!(found(77), Err(SplineError::Rejected));
    }
}
