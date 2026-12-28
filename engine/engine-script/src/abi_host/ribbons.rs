//! Ленты сплайнов и следы для Rust-скриптов, ABI v41.

use super::{AbiCallContext, finish_staged, guarded, live_object};
use crate::transaction::{SplineMeshValues, TrailValues};
use engine_scene::TrailCommand;
use glam::Vec3;
use rve_sdk::abi::{
    RVE_RIBBON_EMPTY, RVE_RIBBON_OK, RVE_RIBBON_REJECTED, RVE_TRAIL_BREAK, RVE_TRAIL_CLEAR,
    RveSplineMeshValue, RveTrailValue,
};
use std::ffi::c_void;

/// Общее чтение компонента: код `RVE_RIBBON_*`, при отказе `out` не меняется.
fn read<T>(
    ctx: *mut c_void,
    object: u64,
    out: *mut T,
    name: &str,
    value: impl FnOnce(&AbiCallContext<'_>, engine_scene::ObjectHandle) -> Option<T>,
) -> u32 {
    guarded(ctx, RVE_RIBBON_REJECTED, |context| {
        if out.is_null() {
            context.error = Some(format!("{name} received a null output pointer"));
            return RVE_RIBBON_REJECTED;
        }
        let Some(object) = live_object(context, object, name) else {
            return RVE_RIBBON_REJECTED;
        };
        let Some(value) = value(context, object) else {
            return RVE_RIBBON_EMPTY;
        };
        // SAFETY: out was checked non-null and is writable for this synchronous callback.
        unsafe { out.write(value) };
        RVE_RIBBON_OK
    })
}

pub(super) unsafe extern "C" fn host_spline_mesh_get(
    ctx: *mut c_void,
    object: u64,
    out: *mut RveSplineMeshValue,
) -> u32 {
    read(ctx, object, out, "spline_mesh_get", |context, object| {
        let values = context.transaction.spline_mesh(object)?;
        Some(RveSplineMeshValue {
            visible: u32::from(values.visible),
            width: values.width,
            color: values.color,
        })
    })
}

pub(super) unsafe extern "C" fn host_spline_mesh_set(
    ctx: *mut c_void,
    object: u64,
    value: *const RveSplineMeshValue,
) -> bool {
    guarded(ctx, false, |context| {
        if value.is_null() {
            context.error = Some("spline_mesh_set received a null value pointer".to_owned());
            return false;
        }
        // SAFETY: value was checked non-null and is readable for this synchronous callback.
        let value = unsafe { *value };
        let Some(object) = live_object(context, object, "spline_mesh_set") else {
            return false;
        };
        let values = SplineMeshValues {
            visible: value.visible != 0,
            width: value.width,
            color: value.color,
        };
        let result = context.transaction.stage_spline_mesh(object, values);
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_trail_get(
    ctx: *mut c_void,
    object: u64,
    out: *mut RveTrailValue,
) -> u32 {
    read(ctx, object, out, "trail_get", |context, object| {
        let values = context.transaction.trail(object)?;
        Some(RveTrailValue {
            emitting: u32::from(values.emitting),
            width: values.width,
            lifetime: values.lifetime,
            fade_time: values.fade_time,
            color: values.color,
        })
    })
}

pub(super) unsafe extern "C" fn host_trail_set(
    ctx: *mut c_void,
    object: u64,
    value: *const RveTrailValue,
) -> bool {
    guarded(ctx, false, |context| {
        if value.is_null() {
            context.error = Some("trail_set received a null value pointer".to_owned());
            return false;
        }
        // SAFETY: value was checked non-null and is readable for this synchronous callback.
        let value = unsafe { *value };
        let Some(object) = live_object(context, object, "trail_set") else {
            return false;
        };
        let values = TrailValues {
            emitting: value.emitting != 0,
            width: value.width,
            lifetime: value.lifetime,
            fade_time: value.fade_time,
            color: value.color,
        };
        let result = context.transaction.stage_trail(object, values);
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_trail_add_point(
    ctx: *mut c_void,
    object: u64,
    position: *const [f32; 3],
    normal: *const [f32; 3],
) -> bool {
    guarded(ctx, false, |context| {
        if position.is_null() || normal.is_null() {
            context.error = Some("trail_add_point received a null vector pointer".to_owned());
            return false;
        }
        // SAFETY: both pointers were checked non-null and are readable for this synchronous callback.
        let (position, normal) = unsafe { (*position, *normal) };
        let Some(object) = live_object(context, object, "trail_add_point") else {
            return false;
        };
        let result = TrailCommand::add_point(Vec3::from_array(position), Vec3::from_array(normal))
            .map_err(str::to_owned)
            .and_then(|command| context.transaction.stage_trail_command(object, command));
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_trail_add_point64(
    ctx: *mut c_void,
    object: u64,
    position: *const [f64; 3],
    normal: *const [f32; 3],
) -> bool {
    guarded(ctx, false, |context| {
        if position.is_null() || normal.is_null() {
            context.error = Some("trail_add_point received a null vector pointer".to_owned());
            return false;
        }
        // SAFETY: both pointers were checked non-null and are readable for this synchronous callback.
        let (position, normal) = unsafe { (*position, *normal) };
        let Some(object) = live_object(context, object, "trail_add_point") else {
            return false;
        };
        let result = engine_scene::WorldPosition::from_meters(position)
            .ok_or("invalid trail point")
            .and_then(|p| {
                TrailCommand::add_world_point(
                    engine_scene::WorldPoint::Exact(p),
                    Vec3::from_array(normal),
                )
            })
            .map_err(str::to_owned)
            .and_then(|command| context.transaction.stage_trail_command(object, command));
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_trail_command(
    ctx: *mut c_void,
    object: u64,
    command: u32,
) -> bool {
    guarded(ctx, false, |context| {
        let Some(object) = live_object(context, object, "trail_command") else {
            return false;
        };
        let command = match command {
            RVE_TRAIL_BREAK => TrailCommand::Break,
            RVE_TRAIL_CLEAR => TrailCommand::Clear,
            _ => return finish_staged(context, Err("trail command is unknown".to_owned())),
        };
        let result = context.transaction.stage_trail_command(object, command);
        finish_staged(context, result)
    })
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
        let scene = "[[objects]]\nid = \"camera\"\n[objects.camera]\n[objects.trail_renderer]\n";
        let document = engine_scene::SceneDocument::parse("scene.rvescene", scene).unwrap();
        let world = engine_scene::World::from_document(&document).unwrap();
        let object = world.active_camera().to_abi().unwrap();
        let events = EventQueue::default();
        let mut transaction = super::super::component_tests::writable_transaction(&world);
        let mut context = AbiCallContext::new(object, &mut transaction, &events, "scene");
        let host = context.host(ScriptTime::default());
        let ctx = host.ctx;
        let add = host.trail_add_point.unwrap();
        let command = host.trail_command.unwrap();
        let up = [0.0, 1.0, 0.0];
        let mut trail = RveTrailValue::default();
        let mut mesh = RveSplineMeshValue::default();
        // SAFETY: every non-null pointer refers to live storage.
        unsafe {
            let (get, set) = (host.trail_get.unwrap(), host.trail_set.unwrap());
            assert_eq!(get(ctx, object, null_mut()), RVE_RIBBON_REJECTED);
            assert_eq!(get(ctx, u64::MAX, &mut trail), RVE_RIBBON_REJECTED);
            assert_eq!(trail, RveTrailValue::default());
            assert_eq!(get(ctx, object, &mut trail), RVE_RIBBON_OK);
            assert_eq!((trail.emitting, trail.lifetime), (1, 8.0));
            assert!(!set(ctx, object, null()));
            assert!(set(ctx, object, &trail));

            let (get, set) = (host.spline_mesh_get.unwrap(), host.spline_mesh_set.unwrap());
            assert_eq!(get(ctx, object, null_mut()), RVE_RIBBON_REJECTED);
            assert_eq!(get(ctx, object, &mut mesh), RVE_RIBBON_EMPTY);
            assert_eq!(mesh, RveSplineMeshValue::default());
            assert!(!set(ctx, object, null()));
            mesh.width = 1.0;
            assert!(!set(ctx, object, &mesh), "the object has no spline_mesh");

            assert!(!add(ctx, object, null(), &up));
            assert!(!add(ctx, object, &up, null()));
            assert!(!add(ctx, object, &up, &[0.0; 3]));
            assert!(!add(ctx, object, &[f32::NAN; 3], &up));
            assert!(add(ctx, object, &up, &up));
            assert!(!command(ctx, object, 2));
            assert!(command(ctx, object, RVE_TRAIL_BREAK));
            assert!(command(ctx, object, RVE_TRAIL_CLEAR));
        }
    }

    #[test]
    fn a_read_only_call_refuses_trail_commands_and_works_without_physics() {
        let events = EventQueue::default();
        let mut transaction = ScriptTransaction::default();
        assert!(!transaction.physics_attached());
        let mut context = AbiCallContext::new(1, &mut transaction, &events, "scene");
        let host = context.host(ScriptTime::default());
        // SAFETY: the host context lives for this synchronous call.
        assert!(!unsafe { host.trail_command.unwrap()(host.ctx, 1, RVE_TRAIL_CLEAR) });
    }
}
