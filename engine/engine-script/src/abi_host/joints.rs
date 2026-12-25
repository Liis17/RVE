//! Соединения физики для Rust-скриптов, ABI v37.

use super::{AbiCallContext, finish_staged, guarded};
use crate::lifecycle::ObjectState;
use engine_scene::{JointComponent, JointType, ObjectHandle};
use rve_sdk::abi::{
    RVE_JOINT_BALL_SOCKET, RVE_JOINT_DISTANCE, RVE_JOINT_FIXED, RVE_JOINT_HINGE, RVE_JOINT_NONE,
    RVE_JOINT_SPRING, RveJointValue,
};
use std::ffi::c_void;

/// Живой или ещё не созданный объект: соединение можно поставить сразу после `spawn`.
fn joint_object(context: &mut AbiCallContext<'_>, object: u64, name: &str) -> Option<ObjectHandle> {
    let Some(handle) = ObjectHandle::from_abi(object) else {
        context.error = Some(format!("{name} received an unknown object handle"));
        return None;
    };
    (context.transaction.object_access(handle) != ObjectState::Dead).then_some(handle)
}

pub(super) unsafe extern "C" fn host_physics_get_joint(
    ctx: *mut c_void,
    object: u64,
    out: *mut RveJointValue,
) -> bool {
    guarded(ctx, false, |context| {
        if out.is_null() {
            context.error = Some("get_joint received a null output pointer".to_owned());
            return false;
        }
        let Some(object) = joint_object(context, object, "get_joint") else {
            return false;
        };
        let value = match context.transaction.joint_component(object) {
            Some((joint, connected)) => {
                let connected = connected.and_then(|other| context.transaction.abi_handle(other));
                joint_abi(&joint, connected)
            }
            None => RveJointValue {
                kind: RVE_JOINT_NONE,
                ..RveJointValue::default()
            },
        };
        // SAFETY: out was checked non-null and is writable for this synchronous callback.
        unsafe { *out = value };
        true
    })
}

pub(super) unsafe extern "C" fn host_physics_set_joint(
    ctx: *mut c_void,
    object: u64,
    value: *const RveJointValue,
) -> bool {
    guarded(ctx, false, |context| {
        if value.is_null() {
            context.error = Some("set_joint received a null value pointer".to_owned());
            return false;
        }
        // SAFETY: value was checked non-null and is readable for this synchronous callback.
        let value = unsafe { *value };
        let Some(object) = joint_object(context, object, "set_joint") else {
            return false;
        };
        let connected = match value.connected {
            0 => None,
            other => match joint_object(context, other, "set_joint") {
                Some(other) => Some(other),
                None => return false,
            },
        };
        let result = joint_from_abi(value).and_then(|joint| {
            context
                .transaction
                .set_joint_component(object, connected, joint)
        });
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn host_physics_remove_joint(ctx: *mut c_void, object: u64) -> bool {
    guarded(ctx, false, |context| {
        let Some(object) = joint_object(context, object, "remove_joint") else {
            return false;
        };
        let result = context.transaction.remove_joint_component(object);
        finish_staged(context, result)
    })
}

fn joint_abi(joint: &JointComponent, connected: Option<u64>) -> RveJointValue {
    RveJointValue {
        connected: connected.unwrap_or(0),
        kind: match joint.kind {
            JointType::Fixed => RVE_JOINT_FIXED,
            JointType::BallSocket => RVE_JOINT_BALL_SOCKET,
            JointType::Hinge => RVE_JOINT_HINGE,
            JointType::Distance => RVE_JOINT_DISTANCE,
            JointType::Spring => RVE_JOINT_SPRING,
        },
        anchor: joint.anchor,
        connected_anchor: joint.connected_anchor.unwrap_or_default(),
        axis: joint.axis,
        limits_deg: joint.limits_deg.unwrap_or_default(),
        motor_speed_deg: joint.motor_speed_deg,
        motor_max_torque: joint.motor_max_torque,
        min_distance: joint.min_distance,
        max_distance: joint.max_distance,
        rest_length: joint.rest_length,
        stiffness: joint.stiffness,
        damping: joint.damping,
        break_force: joint.break_force.unwrap_or(0.0),
        break_torque: joint.break_torque.unwrap_or(0.0),
        has_connected_anchor: joint.connected_anchor.is_some(),
        has_limits: joint.limits_deg.is_some(),
        collide_connected: joint.collide_connected,
    }
}

/// Нулевой порог разрыва означает «не рвётся»; остальные числа проверяет транзакция.
fn joint_from_abi(value: RveJointValue) -> Result<JointComponent, String> {
    let kind = match value.kind {
        RVE_JOINT_FIXED => JointType::Fixed,
        RVE_JOINT_BALL_SOCKET => JointType::BallSocket,
        RVE_JOINT_HINGE => JointType::Hinge,
        RVE_JOINT_DISTANCE => JointType::Distance,
        RVE_JOINT_SPRING => JointType::Spring,
        _ => return Err("joint kind is unknown".to_owned()),
    };
    let threshold = |value: f32| (value != 0.0).then_some(value);
    Ok(JointComponent {
        kind,
        connected: None,
        anchor: value.anchor,
        connected_anchor: value.has_connected_anchor.then_some(value.connected_anchor),
        axis: value.axis,
        limits_deg: value.has_limits.then_some(value.limits_deg),
        motor_speed_deg: value.motor_speed_deg,
        motor_max_torque: value.motor_max_torque,
        min_distance: value.min_distance,
        max_distance: value.max_distance,
        rest_length: value.rest_length,
        stiffness: value.stiffness,
        damping: value.damping,
        collide_connected: value.collide_connected,
        break_force: threshold(value.break_force),
        break_torque: threshold(value.break_torque),
    })
}
