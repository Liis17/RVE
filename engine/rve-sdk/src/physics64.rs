//! Physics queries with absolute points in metres. Displacements, directions and sizes stay f32.

use super::*;
use abi::RveRaycastHit64;

/// A hit with a precise world point in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsRaycastHit64 {
    pub object: Object,
    pub point: [f64; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

fn valid_point(value: [f64; 3]) -> bool {
    value.into_iter().all(f64::is_finite)
}

fn hit64(result: RveRaycastHit64) -> Result<PhysicsRaycastHit64, PhysicsError> {
    if !valid_point(result.point) || !finite_vector(result.normal) || !result.distance.is_finite() {
        return Err(PhysicsError::InvalidInput);
    }
    Ok(PhysicsRaycastHit64 {
        object: Object {
            handle: result.object,
        },
        point: result.point,
        normal: result.normal,
        distance: result.distance,
    })
}

impl Physics<'_> {
    /// Like [`Self::raycast`] with absolute points in metres as f64.
    pub fn raycast64(
        &self,
        origin: [f64; 3],
        direction: [f32; 3],
        max_distance: f32,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        self.raycast_with_options64(origin, direction, max_distance, false, None)
    }
    /// Like [`Self::raycast_with_options`] with absolute points in metres as f64.
    pub fn raycast_with_options64(
        &self,
        origin: [f64; 3],
        direction: [f32; 3],
        max_distance: f32,
        include_triggers: bool,
        ignore: Option<Object>,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        if !valid_point(origin)
            || !finite_vector(direction)
            || direction.iter().all(|component| *component == 0.0)
            || !max_distance.is_finite()
            || max_distance < 0.0
        {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = self.host.raycast64.ok_or(PhysicsError::Unavailable)?;
        let mut result = RveRaycastHit64::default();
        // SAFETY: callback and all vector/output storage remain valid through this script call.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &origin,
                &direction,
                max_distance,
                include_triggers,
                ignore.map_or(0, |object| object.handle),
                &mut result,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        if result.object == 0 {
            return Ok(None);
        }
        hit64(result).map(Some)
    }
    /// Like [`Self::overlap`] with absolute points in metres as f64.
    pub fn overlap64(
        &self,
        shape: QueryShape,
        center: [f64; 3],
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        if !valid_point(center) {
            return Err(PhysicsError::InvalidInput);
        }
        let shape = query_shape_to_abi(shape)?;
        let callback = self
            .host
            .physics_overlap64
            .ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        // SAFETY: shape, center, options and the ignore buffer remain valid through this call.
        Ok(query_list(|out, capacity, count| unsafe {
            callback(
                self.host.call_ctx(),
                &shape,
                &center,
                &query,
                out,
                capacity,
                count,
            )
        })?
        .into_iter()
        .filter(|&handle| handle != 0)
        .map(|handle| Object { handle })
        .collect())
    }
    /// Like [`Self::overlap_sphere`] with absolute points in metres as f64.
    pub fn overlap_sphere64(
        &self,
        center: [f64; 3],
        radius: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap64(QueryShape::Sphere { radius }, center, options)
    }
    /// Like [`Self::overlap_box`] with absolute points in metres as f64.
    pub fn overlap_box64(
        &self,
        center: [f64; 3],
        size: [f32; 3],
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap64(QueryShape::Box { size }, center, options)
    }
    /// Like [`Self::overlap_capsule`] with absolute points in metres as f64.
    pub fn overlap_capsule64(
        &self,
        center: [f64; 3],
        radius: f32,
        height: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<Object>, PhysicsError> {
        self.overlap64(QueryShape::Capsule { radius, height }, center, options)
    }
    /// Like [`Self::raycast_all`] with absolute points in metres as f64.
    pub fn raycast_all64(
        &self,
        origin: [f64; 3],
        direction: [f32; 3],
        max_distance: f32,
        options: QueryOptions<'_>,
    ) -> Result<Vec<PhysicsRaycastHit64>, PhysicsError> {
        if !valid_point(origin)
            || !finite_vector(direction)
            || direction.iter().all(|component| *component == 0.0)
            || !max_distance.is_finite()
            || max_distance < 0.0
        {
            return Err(PhysicsError::InvalidInput);
        }
        let callback = self
            .host
            .physics_raycast_all64
            .ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        // SAFETY: all inputs and the two bounded output buffers live through each call.
        let hits = query_list(|out, capacity, count| unsafe {
            callback(
                self.host.call_ctx(),
                &origin,
                &direction,
                max_distance,
                &query,
                out,
                capacity,
                count,
            )
        })?;
        hits.into_iter()
            .filter(|hit| hit.object != 0)
            .map(hit64)
            .collect()
    }
    /// Like [`Self::shape_cast`] with absolute points in metres as f64.
    pub fn shape_cast64(
        &self,
        shape: QueryShape,
        center: [f64; 3],
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        if !valid_point(center) || !finite_vector(displacement) || !skin.is_finite() || skin < 0.0 {
            return Err(PhysicsError::InvalidInput);
        }
        let shape = query_shape_to_abi(shape)?;
        let callback = self
            .host
            .physics_shape_cast64
            .ok_or(PhysicsError::Unavailable)?;
        let ignore = options
            .ignore
            .iter()
            .map(|object| object.handle)
            .collect::<Vec<_>>();
        let query = query_options_to_abi(options, &ignore);
        let mut result = RveRaycastHit64::default();
        // SAFETY: shape, vectors, options and the ignore buffer remain valid through this call.
        if !unsafe {
            callback(
                self.host.call_ctx(),
                &shape,
                &center,
                &displacement,
                skin,
                &query,
                &mut result,
            )
        } {
            return Err(PhysicsError::Rejected);
        }
        if result.object == 0 {
            return Ok(None);
        }
        hit64(result).map(Some)
    }
    /// Like [`Self::sphere_cast`] with absolute points in metres as f64.
    pub fn sphere_cast64(
        &self,
        center: [f64; 3],
        radius: f32,
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        self.shape_cast64(
            QueryShape::Sphere { radius },
            center,
            displacement,
            skin,
            options,
        )
    }
    /// Like [`Self::box_cast`] with absolute points in metres as f64.
    pub fn box_cast64(
        &self,
        center: [f64; 3],
        size: [f32; 3],
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        self.shape_cast64(
            QueryShape::Box { size },
            center,
            displacement,
            skin,
            options,
        )
    }
    /// Like [`Self::capsule_cast`] with absolute points in metres as f64.
    pub fn capsule_cast64(
        &self,
        center: [f64; 3],
        radius: f32,
        height: f32,
        displacement: [f32; 3],
        skin: f32,
        options: QueryOptions<'_>,
    ) -> Result<Option<PhysicsRaycastHit64>, PhysicsError> {
        self.shape_cast64(
            QueryShape::Capsule { radius, height },
            center,
            displacement,
            skin,
            options,
        )
    }
}

fn query_list<T: Default + Clone>(
    mut call: impl FnMut(*mut T, usize, *mut usize) -> bool,
) -> Result<Vec<T>, PhysicsError> {
    let mut count = 0;
    if !call(std::ptr::null_mut(), 0, &mut count) {
        return Err(PhysicsError::Rejected);
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| PhysicsError::Rejected)?;
    values.resize(count, T::default());
    let mut written = 0;
    if !call(values.as_mut_ptr(), count, &mut written) || written > count {
        return Err(PhysicsError::Rejected);
    }
    values.truncate(written);
    Ok(values)
}
