//! Native character requests and snapshots, ABI v43.
use super::{finish_staged, guarded};
use crate::lifecycle::ObjectState;
use crate::npc::{NpcCommand, NpcResult, NpcStatus, PatrolStop};
use crate::perception::{NoiseKind, PerceptionEvent};
use crate::transaction::{
    ScriptTransaction,
    characters::{CharacterCommand, CharacterEvent},
};
use engine_locomotion::{Direction, EventKind, MotionState};
use engine_scene::{ObjectHandle, PlayerCameraMode};
use glam::Vec3;
use rve_sdk::abi::*;
use std::ffi::c_void;

fn handle(raw: u64) -> Result<ObjectHandle, String> {
    ObjectHandle::from_abi(raw).ok_or_else(|| "invalid character object handle".into())
}

/// SAFETY: a non-null patrol with valid count must point to that many readable stops.
unsafe fn decode(c: RveCharacterCommand) -> Result<CharacterCommand, String> {
    use CharacterCommand::*;
    let vector = Vec3::from_array(c.vector);
    Ok(match c.kind {
        RVE_CMD_MOVE => Move(vector),
        RVE_CMD_RUN if c.value <= 1 => Run(c.value != 0),
        RVE_CMD_CROUCH if c.value <= 1 => Crouch(c.value != 0),
        RVE_CMD_JUMP => Jump,
        RVE_CMD_STOP => Stop,
        RVE_CMD_LOOK_AT => LookAt(vector),
        RVE_CMD_LOOK_AT_OBJECT => LookAtObject(handle(c.target)?),
        RVE_CMD_CLEAR_LOOK => ClearLook,
        RVE_CMD_FACE => {
            let [blink, brow, anger, smile, jaw] = c.face;
            Face(engine_locomotion::pose::Face {
                blink,
                brow,
                anger,
                smile,
                jaw,
            })
        }
        RVE_CMD_CAMERA => Camera(match c.value {
            0 => PlayerCameraMode::FirstPerson,
            1 => PlayerCameraMode::ThirdPerson,
            _ => return Err("unknown player camera mode".into()),
        }),
        RVE_CMD_GO_TO => Navigate(NpcCommand::GoTo(vector)),
        RVE_CMD_CHASE => Navigate(NpcCommand::Chase(handle(c.target)?)),
        RVE_CMD_PATROL => {
            if !(1..=RVE_NAV_MAX_POINTS).contains(&c.count)
                || c.stops.is_null()
                || !c.stops.is_aligned()
            {
                return Err("invalid patrol buffer".into());
            }
            // SAFETY: the bounded, aligned input is borrowed only while copying the stops.
            let stops = unsafe { std::slice::from_raw_parts(c.stops, c.count as usize) };
            Navigate(NpcCommand::Patrol(
                stops
                    .iter()
                    .map(|s| PatrolStop {
                        point: s.point.into(),
                        wait: s.wait,
                    })
                    .collect(),
            ))
        }
        RVE_CMD_WATCH => Watch(handle(c.target)?),
        RVE_CMD_UNWATCH => Unwatch(handle(c.target)?),
        _ => return Err("invalid character command or flag".into()),
    })
}

pub(super) unsafe extern "C" fn character_command(
    ctx: *mut c_void,
    object: u64,
    command: *const RveCharacterCommand,
) -> bool {
    guarded(ctx, false, |context| {
        if command.is_null() || !command.is_aligned() {
            return finish_staged(context, Err("invalid character command pointer".into()));
        }
        // SAFETY: the guest keeps the aligned command and any patrol buffer readable for this call.
        let result = handle(object).and_then(|h| {
            context
                .transaction
                .character_command(h, unsafe { decode(*command)? })
        });
        finish_staged(context, result)
    })
}

pub(super) unsafe extern "C" fn emit_noise(
    ctx: *mut c_void,
    source: u64,
    position: *const [f32; 3],
    radius: f32,
) -> bool {
    guarded(ctx, false, |context| {
        let result = if source == 0 && !position.is_null() && position.is_aligned() {
            // SAFETY: positional noise borrows one readable vector for this call.
            context
                .transaction
                .emit_noise(None, unsafe { *position }.into(), radius)
        } else if source != 0 && position.is_null() {
            handle(source).and_then(|h| context.transaction.emit_noise(Some(h), Vec3::ZERO, radius))
        } else {
            Err("expected a noise position or source object".into())
        };
        finish_staged(context, result)
    })
}

/// SAFETY: out must be writable for one value if non-null and aligned.
unsafe fn read<T>(
    ctx: *mut c_void,
    object: u64,
    target: Option<ObjectHandle>,
    out: *mut T,
    get: impl FnOnce(&ScriptTransaction, ObjectHandle) -> Option<T>,
) -> u32 {
    guarded(ctx, RVE_CHARACTER_REJECTED, |context| {
        if out.is_null() || !out.is_aligned() {
            return RVE_CHARACTER_REJECTED;
        }
        let Some(h) = ObjectHandle::from_abi(object) else {
            return RVE_CHARACTER_REJECTED;
        };
        if context.transaction.object_state(h) == ObjectState::Dead
            || target
                .is_some_and(|t| t == h || context.transaction.object_state(t) == ObjectState::Dead)
        {
            return RVE_CHARACTER_REJECTED;
        }
        let Some(value) = get(context.transaction, h) else {
            return RVE_CHARACTER_EMPTY;
        };
        // SAFETY: the caller supplied a writable output. Failed reads never touch it.
        unsafe { out.write(value) };
        RVE_CHARACTER_OK
    })
}

pub(super) unsafe extern "C" fn character_frame(
    ctx: *mut c_void,
    object: u64,
    out: *mut RveCharacterFrame,
) -> u32 {
    // SAFETY: the guest supplies one writable frame.
    unsafe {
        read(ctx, object, None, out, |tx, h| {
            let frame = tx.character_frame(h)?;
            Some(RveCharacterFrame {
                state: match frame.state {
                    MotionState::Grounded => rve_sdk::MotionState::Grounded as u32,
                    MotionState::Windup => rve_sdk::MotionState::Windup as u32,
                    MotionState::Rising => rve_sdk::MotionState::Rising as u32,
                    MotionState::Falling => rve_sdk::MotionState::Falling as u32,
                    MotionState::LightLanding => rve_sdk::MotionState::LightLanding as u32,
                    MotionState::HeavyLanding => rve_sdk::MotionState::HeavyLanding as u32,
                },
                grounded: frame.grounded.into(),
                yaw_deg: frame.yaw_deg,
                crouch: frame.crouch,
                compression: frame.compression,
                velocity: frame.velocity.to_array(),
                local_displacement: frame.local_displacement.to_array(),
                local_velocity: frame.local_velocity.to_array(),
                direction: frame.direction.map_or(0, |d| match d {
                    Direction::Forward => rve_sdk::Direction::Forward as u32,
                    Direction::ForwardRight => rve_sdk::Direction::ForwardRight as u32,
                    Direction::Right => rve_sdk::Direction::Right as u32,
                    Direction::BackRight => rve_sdk::Direction::BackRight as u32,
                    Direction::Back => rve_sdk::Direction::Back as u32,
                    Direction::BackLeft => rve_sdk::Direction::BackLeft as u32,
                    Direction::Left => rve_sdk::Direction::Left as u32,
                    Direction::ForwardLeft => rve_sdk::Direction::ForwardLeft as u32,
                }),
                phase: frame.phase,
                rate: frame.rate,
            })
        })
    }
}

fn result(value: NpcResult) -> RveNpcResult {
    let (kind, detail) = match value {
        NpcResult::Arrived => (RVE_RESULT_ARRIVED, 0),
        NpcResult::PatrolStop(index) => (RVE_RESULT_PATROL_STOP, index as u32),
        NpcResult::Partial => (RVE_RESULT_PARTIAL, 0),
        NpcResult::Failed(error) => (RVE_RESULT_FAILED, error.code()),
        NpcResult::TargetLost => (RVE_RESULT_TARGET_LOST, 0),
        NpcResult::Stopped => (RVE_RESULT_STOPPED, 0),
        NpcResult::Replaced => (RVE_RESULT_REPLACED, 0),
    };
    RveNpcResult { kind, detail }
}

pub(super) unsafe extern "C" fn npc_status(
    ctx: *mut c_void,
    object: u64,
    out: *mut RveNpcStatus,
) -> u32 {
    // SAFETY: the guest supplies one writable status.
    unsafe {
        read(ctx, object, None, out, |tx, h| {
            let mut status = RveNpcStatus::default();
            status.state = match tx.npc_status(h)? {
                NpcStatus::Idle => RVE_NPC_IDLE,
                NpcStatus::Moving => RVE_NPC_MOVING,
                NpcStatus::Waiting => RVE_NPC_WAITING,
                NpcStatus::InReach => RVE_NPC_IN_REACH,
                NpcStatus::Finished(value) => {
                    status.result = result(value);
                    RVE_NPC_FINISHED
                }
            };
            Some(status)
        })
    }
}

pub(super) unsafe extern "C" fn observation(
    ctx: *mut c_void,
    object: u64,
    target: u64,
    out: *mut RveObservation,
) -> u32 {
    let Some(target) = ObjectHandle::from_abi(target) else {
        return RVE_CHARACTER_REJECTED;
    };
    // SAFETY: the guest supplies one writable observation.
    unsafe {
        read(ctx, object, Some(target), out, |tx, h| {
            let sample = tx.observation(h, target)?;
            Some(RveObservation {
                visible: sample.visible.into(),
                distance: sample.distance,
                light: sample.light,
                effective_range: sample.effective_range,
            })
        })
    }
}

fn event(value: CharacterEvent) -> RveCharacterEvent {
    let mut raw = RveCharacterEvent::default();
    match value {
        CharacterEvent::Motion(motion) => {
            raw.kind = RVE_EVENT_MOTION;
            raw.detail = match motion.kind {
                EventKind::LeftStep => rve_sdk::MotionEvent::LeftStep as u32,
                EventKind::RightStep => rve_sdk::MotionEvent::RightStep as u32,
                EventKind::Jump => rve_sdk::MotionEvent::Jump as u32,
                EventKind::LightLanding => rve_sdk::MotionEvent::LightLanding as u32,
                EventKind::HeavyLanding => rve_sdk::MotionEvent::HeavyLanding as u32,
            };
            raw.radius = motion.noise;
        }
        CharacterEvent::Navigation(value) => {
            raw.kind = RVE_EVENT_NAVIGATION;
            raw.result = result(value);
        }
        CharacterEvent::Perception(PerceptionEvent::Appeared { target, .. }) => {
            raw.kind = RVE_EVENT_APPEARED;
            raw.object = target.to_abi().unwrap();
        }
        CharacterEvent::Perception(PerceptionEvent::Lost { target, .. }) => {
            raw.kind = RVE_EVENT_LOST;
            raw.object = target.to_abi().unwrap();
        }
        CharacterEvent::Perception(PerceptionEvent::Heard {
            noise, strength, ..
        }) => {
            raw.kind = RVE_EVENT_HEARD;
            raw.object = noise
                .source
                .and_then(ObjectHandle::to_abi)
                .unwrap_or_default();
            raw.detail = match noise.kind {
                NoiseKind::Footstep => rve_sdk::NoiseKind::Footstep as u32,
                NoiseKind::Jump => rve_sdk::NoiseKind::Jump as u32,
                NoiseKind::Landing => rve_sdk::NoiseKind::Landing as u32,
                NoiseKind::Custom => rve_sdk::NoiseKind::Custom as u32,
            };
            raw.position = noise.position.as_vec3().to_array();
            raw.radius = noise.radius;
            raw.strength = strength;
        }
    }
    raw
}

pub(super) unsafe extern "C" fn character_event(
    ctx: *mut c_void,
    object: u64,
    index: u32,
    out: *mut RveCharacterEvent,
) -> u32 {
    // SAFETY: the guest supplies one writable event.
    unsafe {
        read(ctx, object, None, out, |tx, h| {
            tx.character_events(h)
                .get(index as usize)
                .copied()
                .map(event)
        })
    }
}

#[cfg(test)]
mod tests;
