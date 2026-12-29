//! Spline ribbon and trail components of an object (ABI v41).

use crate::abi::{
    RVE_RIBBON_EMPTY, RVE_RIBBON_OK, RVE_TRAIL_BREAK, RVE_TRAIL_CLEAR, RveSplineMeshValue,
    RveTrailValue,
};
use crate::{Context, Object, Vec3};

/// Runtime settings of the `spline_mesh` component: a flat ribbon along the spline of the object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineMesh {
    pub visible: bool,
    /// Width in world metres, above zero.
    pub width: f32,
    /// Linear RGBA multiplier. RGB is not negative, alpha is in `0..=1`.
    pub color: [f32; 4],
}

/// Runtime settings of the `trail_renderer` component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trail {
    /// Turning it off ends the current section; existing points keep fading.
    pub emitting: bool,
    /// Width in world metres, above zero. Acts only on trails with the `points` source.
    pub width: f32,
    /// Life of a point in game seconds, above zero.
    pub lifetime: f32,
    /// Fade at the end of the life, in `0..=lifetime` seconds.
    pub fade_time: f32,
    /// Linear RGBA multiplier. RGB is not negative, alpha is in `0..=1`.
    pub color: [f32; 4],
}

/// Reason a ribbon or trail call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RibbonError {
    /// The host did not provide the requested callback.
    Unavailable,
    /// The object is not alive or has no such component, a value is invalid, or the callback is
    /// read-only.
    Rejected,
}

impl std::fmt::Display for RibbonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "ribbons and trails are not available on this host",
            Self::Rejected => "the ribbon or trail call was rejected",
        })
    }
}

impl std::error::Error for RibbonError {}

fn accepted(accepted: bool) -> Result<(), RibbonError> {
    accepted.then_some(()).ok_or(RibbonError::Rejected)
}

/// Maps a read code; `Ok(false)` means the object has no such component.
fn found(code: u32) -> Result<bool, RibbonError> {
    match code {
        RVE_RIBBON_OK => Ok(true),
        RVE_RIBBON_EMPTY => Ok(false),
        _ => Err(RibbonError::Rejected),
    }
}

impl Object {
    /// Reads the spline ribbon, including writes earlier in this callback. `Ok(None)` means the
    /// object has no `spline_mesh`.
    pub fn spline_mesh(&self, ctx: &Context<'_>) -> Result<Option<SplineMesh>, RibbonError> {
        let callback = ctx.host.spline_mesh_get.ok_or(RibbonError::Unavailable)?;
        let mut value = RveSplineMeshValue::default();
        // SAFETY: the output lives for this synchronous call.
        let code = unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) };
        Ok(found(code)?.then_some(SplineMesh {
            visible: value.visible != 0,
            width: value.width,
            color: value.color,
        }))
    }

    /// Stages new settings of an existing `spline_mesh`.
    pub fn set_spline_mesh(
        &self,
        ctx: &mut Context<'_>,
        mesh: &SplineMesh,
    ) -> Result<(), RibbonError> {
        let callback = ctx.host.spline_mesh_set.ok_or(RibbonError::Unavailable)?;
        let value = RveSplineMeshValue {
            visible: u32::from(mesh.visible),
            width: mesh.width,
            color: mesh.color,
        };
        // SAFETY: the value lives for this synchronous call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &value) })
    }

    /// Reads the trail settings, including writes earlier in this callback. `Ok(None)` means the
    /// object has no `trail_renderer`.
    pub fn trail(&self, ctx: &Context<'_>) -> Result<Option<Trail>, RibbonError> {
        let callback = ctx.host.trail_get.ok_or(RibbonError::Unavailable)?;
        let mut value = RveTrailValue::default();
        // SAFETY: the output lives for this synchronous call.
        let code = unsafe { callback(ctx.host.call_ctx(), self.handle, &mut value) };
        Ok(found(code)?.then_some(Trail {
            emitting: value.emitting != 0,
            width: value.width,
            lifetime: value.lifetime,
            fade_time: value.fade_time,
            color: value.color,
        }))
    }

    /// Stages new settings of an existing `trail_renderer`. Existing points stay.
    pub fn set_trail(&self, ctx: &mut Context<'_>, trail: &Trail) -> Result<(), RibbonError> {
        let callback = ctx.host.trail_set.ok_or(RibbonError::Unavailable)?;
        let value = RveTrailValue {
            emitting: u32::from(trail.emitting),
            width: trail.width,
            lifetime: trail.lifetime,
            fade_time: trail.fade_time,
            color: trail.color,
        };
        // SAFETY: the value lives for this synchronous call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &value) })
    }

    /// Stages a contact point in world space with the surface normal. Needs an active object and a
    /// trail with the `points` source. A trail that does not emit ignores the point.
    pub fn add_trail_point(
        &self,
        ctx: &mut Context<'_>,
        position: Vec3,
        normal: Vec3,
    ) -> Result<(), RibbonError> {
        let callback = ctx.host.trail_add_point.ok_or(RibbonError::Unavailable)?;
        let position = [position.x, position.y, position.z];
        let normal = [normal.x, normal.y, normal.z];
        // SAFETY: both vectors live for this synchronous call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &position, &normal) })
    }

    pub fn add_trail_point64(
        &self,
        ctx: &mut Context<'_>,
        position: [f64; 3],
        normal: Vec3,
    ) -> Result<(), RibbonError> {
        let callback = ctx.host.trail_add_point64.ok_or(RibbonError::Unavailable)?;

        let normal = [normal.x, normal.y, normal.z];
        // SAFETY: both vectors live for this synchronous call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &position, &normal) })
    }

    /// Stages the end of the current section: the next point starts a new one without a bridge.
    pub fn break_trail(&self, ctx: &mut Context<'_>) -> Result<(), RibbonError> {
        self.trail_command(ctx, RVE_TRAIL_BREAK)
    }

    /// Stages removal of every point of the trail.
    pub fn clear_trail(&self, ctx: &mut Context<'_>) -> Result<(), RibbonError> {
        self.trail_command(ctx, RVE_TRAIL_CLEAR)
    }

    fn trail_command(&self, ctx: &mut Context<'_>, command: u32) -> Result<(), RibbonError> {
        let callback = ctx.host.trail_command.ok_or(RibbonError::Unavailable)?;
        // SAFETY: callback remains valid during this script call.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, command) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_codes_map_to_results() {
        assert_eq!(found(RVE_RIBBON_OK), Ok(true));
        assert_eq!(found(RVE_RIBBON_EMPTY), Ok(false));
        assert_eq!(found(2), Err(RibbonError::Rejected));
        assert_eq!(found(77), Err(RibbonError::Rejected));
    }
}
