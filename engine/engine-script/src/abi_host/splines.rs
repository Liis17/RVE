//! Сплайны для Rust-скриптов, ABI v39. От физики не зависят.

use super::{AbiCallContext, finish_staged, guarded, live_object};
use crate::transaction::{SplineParameter, SplinePointEdit};
use engine_scene::{MAX_SPLINE_POINTS, SplineComponent, SplineKind, SplinePoint};
use rve_sdk::abi::{
    RVE_SPLINE_BEZIER, RVE_SPLINE_BY_DISTANCE, RVE_SPLINE_BY_T, RVE_SPLINE_CATMULL_ROM,
    RVE_SPLINE_EMPTY, RVE_SPLINE_LINEAR, RVE_SPLINE_OK, RVE_SPLINE_POINT_INSERT,
    RVE_SPLINE_POINT_REMOVE, RVE_SPLINE_POINT_SET, RVE_SPLINE_REJECTED, RveSplineInfo,
    RveSplinePoint, RveSplineSample,
};
use std::ffi::c_void;

fn reject(context: &mut AbiCallContext<'_>, message: &str) -> u32 {
    context.error = Some(message.to_owned());
    RVE_SPLINE_REJECTED
}

pub(super) unsafe extern "C" fn host_spline_get(
    ctx: *mut c_void,
    object: u64,
    info: *mut RveSplineInfo,
    points: *mut RveSplinePoint,
    capacity: u32,
) -> u32 {
    guarded(ctx, RVE_SPLINE_REJECTED, |context| {
        if info.is_null() || (points.is_null() && capacity > 0) {
            return reject(context, "spline_get received a null output pointer");
        }
        let Some(object) = live_object(context, object, "spline_get") else {
            return RVE_SPLINE_REJECTED;
        };
        let Some(spline) = context.transaction.spline(object) else {
            return RVE_SPLINE_EMPTY;
        };
        let value = RveSplineInfo {
            kind: match spline.kind {
                SplineKind::Linear => RVE_SPLINE_LINEAR,
                SplineKind::CatmullRom => RVE_SPLINE_CATMULL_ROM,
                SplineKind::Bezier => RVE_SPLINE_BEZIER,
            },
            closed: u32::from(spline.closed),
            count: spline.points.len() as u32,
        };
        // SAFETY: info was checked non-null and is writable for this synchronous callback.
        unsafe { *info = value };
        if value.count <= capacity {
            for (index, point) in spline.points.iter().enumerate() {
                let point = RveSplinePoint {
                    position: point.position,
                    in_tangent: point.in_tangent,
                    out_tangent: point.out_tangent,
                };
                // SAFETY: the guest buffer holds `capacity` points, checked above.
                unsafe { points.add(index).write(point) };
            }
        }
        RVE_SPLINE_OK
    })
}

pub(super) unsafe extern "C" fn host_spline_set(
    ctx: *mut c_void,
    object: u64,
    info: *const RveSplineInfo,
    points: *const RveSplinePoint,
) -> bool {
    guarded(ctx, false, |context| {
        if info.is_null() {
            context.error = Some("spline_set received a null value pointer".to_owned());
            return false;
        }
        // SAFETY: info was checked non-null and is readable for this synchronous callback.
        let info = unsafe { *info };
        let Some(object) = live_object(context, object, "spline_set") else {
            return false;
        };
        let kind = match info.kind {
            RVE_SPLINE_LINEAR => SplineKind::Linear,
            RVE_SPLINE_CATMULL_ROM => SplineKind::CatmullRom,
            RVE_SPLINE_BEZIER => SplineKind::Bezier,
            _ => return finish_staged(context, Err("spline kind is unknown".to_owned())),
        };
        let count = info.count as usize;
        // Предел проверяется до чтения буфера гостя.
        if count > MAX_SPLINE_POINTS {
            let message = format!("spline cannot have more than {MAX_SPLINE_POINTS} points");
            return finish_staged(context, Err(message));
        }
        if points.is_null() && count > 0 {
            context.error = Some("spline_set received a null point pointer".to_owned());
            return false;
        }
        let points = (0..count)
            // SAFETY: the guest provides `count` readable points for this synchronous call.
            .map(|index| point_from_abi(unsafe { points.add(index).read() }))
            .collect();
        let spline = SplineComponent {
            kind,
            closed: info.closed != 0,
            points,
        };
        let result = context.transaction.stage_spline(object, Some(spline));
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_spline_remove(ctx: *mut c_void, object: u64) -> bool {
    guarded(ctx, false, |context| {
        let Some(object) = live_object(context, object, "spline_remove") else {
            return false;
        };
        let result = context.transaction.stage_spline(object, None);
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_spline_edit_point(
    ctx: *mut c_void,
    object: u64,
    operation: u32,
    index: u32,
    point: *const RveSplinePoint,
) -> bool {
    guarded(ctx, false, |context| {
        let Some(object) = live_object(context, object, "spline_edit_point") else {
            return false;
        };
        let index = index as usize;
        let edit = match operation {
            RVE_SPLINE_POINT_REMOVE => SplinePointEdit::Remove(index),
            RVE_SPLINE_POINT_INSERT | RVE_SPLINE_POINT_SET => {
                if point.is_null() {
                    context.error =
                        Some("spline_edit_point received a null point pointer".to_owned());
                    return false;
                }
                // SAFETY: point was checked non-null and is readable for this synchronous callback.
                let point = point_from_abi(unsafe { *point });
                if operation == RVE_SPLINE_POINT_INSERT {
                    SplinePointEdit::Insert(index, point)
                } else {
                    SplinePointEdit::Set(index, point)
                }
            }
            _ => {
                let message = "spline point operation is unknown".to_owned();
                return finish_staged(context, Err(message));
            }
        };
        let result = context.transaction.stage_spline_point(object, edit);
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_spline_length(
    ctx: *mut c_void,
    object: u64,
    out: *mut f32,
) -> u32 {
    guarded(ctx, RVE_SPLINE_REJECTED, |context| {
        if out.is_null() {
            return reject(context, "spline_length received a null output pointer");
        }
        let Some(object) = live_object(context, object, "spline_length") else {
            return RVE_SPLINE_REJECTED;
        };
        match context.transaction.spline_length(object) {
            Ok(Some(length)) => {
                // SAFETY: out was checked non-null and is writable for this synchronous callback.
                unsafe { *out = length };
                RVE_SPLINE_OK
            }
            Ok(None) => RVE_SPLINE_EMPTY,
            Err(message) => reject(context, &message),
        }
    })
}

pub(super) unsafe extern "C" fn host_spline_sample(
    ctx: *mut c_void,
    object: u64,
    mode: u32,
    value: f32,
    out: *mut RveSplineSample,
) -> u32 {
    guarded(ctx, RVE_SPLINE_REJECTED, |context| {
        if out.is_null() {
            return reject(context, "spline_sample received a null output pointer");
        }
        let Some(object) = live_object(context, object, "spline_sample") else {
            return RVE_SPLINE_REJECTED;
        };
        let parameter = match mode {
            RVE_SPLINE_BY_T => SplineParameter::T(value),
            RVE_SPLINE_BY_DISTANCE => SplineParameter::Distance(value),
            _ => return reject(context, "spline sample mode is unknown"),
        };
        match context.transaction.sample_spline(object, parameter) {
            Ok(Some(sample)) => {
                let sample = RveSplineSample {
                    position: sample.position.to_array(),
                    tangent: sample.tangent.to_array(),
                    t: sample.t,
                    distance: sample.distance,
                };
                // SAFETY: out was checked non-null and is writable for this synchronous callback.
                unsafe { *out = sample };
                RVE_SPLINE_OK
            }
            Ok(None) => RVE_SPLINE_EMPTY,
            Err(message) => reject(context, &message),
        }
    })
}

pub(super) unsafe extern "C" fn host_spline_sample64(
    ctx: *mut c_void,
    object: u64,
    mode: u32,
    value: f32,
    out: *mut rve_sdk::abi::RveSplineSample64,
) -> u32 {
    guarded(ctx, RVE_SPLINE_REJECTED, |context| {
        if out.is_null() {
            return reject(context, "spline_sample received a null output pointer");
        }
        let Some(object) = live_object(context, object, "spline_sample") else {
            return RVE_SPLINE_REJECTED;
        };
        let parameter = match mode {
            RVE_SPLINE_BY_T => SplineParameter::T(value),
            RVE_SPLINE_BY_DISTANCE => SplineParameter::Distance(value),
            _ => return reject(context, "spline sample mode is unknown"),
        };
        match context.transaction.sample_spline64(object, parameter) {
            Ok(Some(sample)) => {
                let sample = rve_sdk::abi::RveSplineSample64 {
                    position: sample.position.to_array(),
                    tangent: sample.tangent.to_array(),
                    t: sample.t,
                    distance: sample.distance,
                };
                // SAFETY: out was checked non-null and is writable for this synchronous callback.
                unsafe { *out = sample };
                RVE_SPLINE_OK
            }
            Ok(None) => RVE_SPLINE_EMPTY,
            Err(message) => reject(context, &message),
        }
    })
}

fn point_from_abi(point: RveSplinePoint) -> SplinePoint {
    SplinePoint {
        position: point.position,
        in_tangent: point.in_tangent,
        out_tangent: point.out_tangent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScriptTime;
    use crate::lite::EventQueue;
    use crate::transaction::ScriptTransaction;
    use std::ptr::{null, null_mut};

    /// Нулевые указатели и неизвестные коды отклоняются до чтения и записи памяти гостя.
    #[test]
    fn null_pointers_and_unknown_codes_are_refused() {
        let scene = "[[objects]]\nid = \"camera\"\n[objects.camera]\n[objects.spline]\n\
                     [[objects.spline.points]]\nposition = [1.0, 2.0, 3.0]\n\
                     [[objects.spline.points]]\nposition = [4.0, 5.0, 6.0]\n";
        let document = engine_scene::SceneDocument::parse("scene.rvescene", scene).unwrap();
        let world = engine_scene::World::from_document(&document).unwrap();
        let object = world.active_camera().to_abi().unwrap();
        let events = EventQueue::default();
        let mut transaction = super::super::component_tests::writable_transaction(&world);
        let mut context = AbiCallContext::new(object, &mut transaction, &events, "scene");
        let host = context.host(ScriptTime::default());
        let (get, set) = (host.spline_get.unwrap(), host.spline_set.unwrap());
        let edit = host.spline_edit_point.unwrap();
        let (length, sample) = (host.spline_length.unwrap(), host.spline_sample.unwrap());
        let mut info = RveSplineInfo::default();
        let untouched = RveSplinePoint {
            position: [9.0; 3],
            ..RveSplinePoint::default()
        };
        let mut points = [untouched; 3];
        let mut out = RveSplineSample::default();
        let ctx = host.ctx;
        // SAFETY: every non-null pointer refers to live storage of the declared capacity.
        unsafe {
            assert_eq!(
                get(ctx, object, null_mut(), null_mut(), 0),
                RVE_SPLINE_REJECTED
            );
            assert_eq!(
                get(ctx, object, &mut info, null_mut(), 1),
                RVE_SPLINE_REJECTED
            );
            assert_eq!(info, RveSplineInfo::default());
            // Малый буфер: приходит только число точек.
            assert_eq!(
                get(ctx, object, &mut info, points.as_mut_ptr(), 1),
                RVE_SPLINE_OK
            );
            assert_eq!((info.count, points), (2, [untouched; 3]));
            assert_eq!(
                get(ctx, object, &mut info, points.as_mut_ptr(), 3),
                RVE_SPLINE_OK
            );
            assert_eq!(points[1].position, [4.0, 5.0, 6.0]);
            assert_eq!(points[2], untouched);

            assert!(!set(ctx, object, null(), points.as_ptr()));
            assert!(!set(ctx, object, &info, null()));
            assert!(!set(
                ctx,
                object,
                &RveSplineInfo { kind: 9, ..info },
                points.as_ptr()
            ));
            // Буфер гостя короче `count`: предел должен сработать до чтения.
            let long = RveSplineInfo {
                count: u32::MAX,
                ..info
            };
            assert!(!set(ctx, object, &long, points.as_ptr()));

            assert!(!edit(ctx, object, RVE_SPLINE_POINT_INSERT, 0, null()));
            assert!(!edit(ctx, object, 9, 0, points.as_ptr()));
            assert!(edit(ctx, object, RVE_SPLINE_POINT_REMOVE, 0, null()));
            assert_eq!(length(ctx, object, null_mut()), RVE_SPLINE_REJECTED);
            assert_eq!(sample(ctx, object, 9, 0.0, &mut out), RVE_SPLINE_REJECTED);
            assert_eq!(
                sample(ctx, object, RVE_SPLINE_BY_T, 0.0, null_mut()),
                RVE_SPLINE_REJECTED
            );
            assert_eq!(
                sample(ctx, u64::MAX, RVE_SPLINE_BY_T, 0.0, &mut out),
                RVE_SPLINE_REJECTED
            );
            assert_eq!(out, RveSplineSample::default());

            assert!(set(ctx, object, &RveSplineInfo::default(), null()));
            assert_eq!(length(ctx, object, &mut out.t), RVE_SPLINE_EMPTY);
            assert_eq!(get(ctx, object, &mut info, null_mut(), 0), RVE_SPLINE_OK);
            assert_eq!(info.count, 0);
        }
    }

    #[test]
    fn a_read_only_call_refuses_spline_writes_and_works_without_physics() {
        let events = EventQueue::default();
        let mut transaction = ScriptTransaction::default();
        assert!(!transaction.physics_attached());
        let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene");
        let host = context.host(ScriptTime::default());
        let info = RveSplineInfo::default();
        // SAFETY: the host context and the input live for this synchronous call.
        assert!(!unsafe { host.spline_set.unwrap()(host.ctx, 1, &info, null()) });
    }
}
