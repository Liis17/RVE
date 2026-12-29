//! ABI v43. All buffers are borrowed for one synchronous call. Discriminants and flags
//! cross the boundary as integers so an unknown code can be rejected before conversion.
use std::ffi::c_void;

pub const RVE_CHARACTER_OK: u32 = 0;
pub const RVE_CHARACTER_EMPTY: u32 = 1;
pub const RVE_CHARACTER_REJECTED: u32 = 2;

pub const RVE_CMD_MOVE: u32 = 0;
pub const RVE_CMD_RUN: u32 = 1;
pub const RVE_CMD_CROUCH: u32 = 2;
pub const RVE_CMD_JUMP: u32 = 3;
pub const RVE_CMD_STOP: u32 = 4;
pub const RVE_CMD_LOOK_AT: u32 = 5;
pub const RVE_CMD_LOOK_AT_OBJECT: u32 = 6;
pub const RVE_CMD_CLEAR_LOOK: u32 = 7;
pub const RVE_CMD_FACE: u32 = 8;
pub const RVE_CMD_CAMERA: u32 = 9;
pub const RVE_CMD_GO_TO: u32 = 10;
pub const RVE_CMD_PATROL: u32 = 11;
pub const RVE_CMD_CHASE: u32 = 12;
pub const RVE_CMD_WATCH: u32 = 13;
pub const RVE_CMD_UNWATCH: u32 = 14;

pub const RVE_NPC_IDLE: u32 = 0;
pub const RVE_NPC_MOVING: u32 = 1;
pub const RVE_NPC_WAITING: u32 = 2;
pub const RVE_NPC_IN_REACH: u32 = 3;
pub const RVE_NPC_FINISHED: u32 = 4;

pub const RVE_RESULT_ARRIVED: u32 = 0;
pub const RVE_RESULT_PATROL_STOP: u32 = 1;
pub const RVE_RESULT_PARTIAL: u32 = 2;
pub const RVE_RESULT_FAILED: u32 = 3;
pub const RVE_RESULT_TARGET_LOST: u32 = 4;
pub const RVE_RESULT_STOPPED: u32 = 5;
pub const RVE_RESULT_REPLACED: u32 = 6;

pub const RVE_EVENT_MOTION: u32 = 0;
pub const RVE_EVENT_NAVIGATION: u32 = 1;
pub const RVE_EVENT_APPEARED: u32 = 2;
pub const RVE_EVENT_LOST: u32 = 3;
pub const RVE_EVENT_HEARD: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RvePatrolStop {
    pub point: [f32; 3],
    pub wait: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveCharacterCommand {
    /// RVE_CMD_* code.
    pub kind: u32,
    /// Boolean for run/crouch, 0 for first-person or 1 for third-person camera.
    pub value: u32,
    pub target: u64,
    pub vector: [f32; 3],
    /// Blink, brow, anger, smile, jaw.
    pub face: [f32; 5],
    /// Only read for patrol. Points to count readable stops, 1..=RVE_NAV_MAX_POINTS.
    pub stops: *const RvePatrolStop,
    pub count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveCharacterFrame {
    /// MotionState code.
    pub state: u32,
    pub grounded: u32,
    pub yaw_deg: f32,
    pub crouch: f32,
    pub compression: f32,
    pub velocity: [f32; 3],
    pub local_displacement: [f32; 3],
    pub local_velocity: [f32; 3],
    /// Direction code, zero when stationary.
    pub direction: u32,
    pub phase: f32,
    pub rate: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveNpcResult {
    /// RVE_RESULT_* code.
    pub kind: u32,
    /// Zero-based patrol index or RVE_NAV_* failure code.
    pub detail: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveNpcStatus {
    /// RVE_NPC_* code.
    pub state: u32,
    pub result: RveNpcResult,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveObservation {
    pub visible: u32,
    pub distance: f32,
    pub light: f32,
    pub effective_range: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RveCharacterEvent {
    /// RVE_EVENT_* code.
    pub kind: u32,
    /// MotionEvent or NoiseKind code.
    pub detail: u32,
    /// Sight target or noise source. Zero for positional noise.
    pub object: u64,
    pub result: RveNpcResult,
    pub position: [f32; 3],
    pub radius: f32,
    pub strength: f32,
}

pub type RveCharacterCommandFn =
    unsafe extern "C" fn(*mut c_void, u64, *const RveCharacterCommand) -> bool;
/// Source 0 requires a position. A nonzero source uses its own position and a null pointer.
pub type RveEmitNoiseFn = unsafe extern "C" fn(*mut c_void, u64, *const [f32; 3], f32) -> bool;
/// Queries return RVE_CHARACTER_OK, EMPTY or REJECTED. Only OK writes the output.
pub type RveCharacterFrameFn =
    unsafe extern "C" fn(*mut c_void, u64, *mut RveCharacterFrame) -> u32;
pub type RveNpcStatusFn = unsafe extern "C" fn(*mut c_void, u64, *mut RveNpcStatus) -> u32;
pub type RveObservationFn = unsafe extern "C" fn(*mut c_void, u64, u64, *mut RveObservation) -> u32;
/// Zero-based index in this callback's snapshot. EMPTY marks the end.
pub type RveCharacterEventFn =
    unsafe extern "C" fn(*mut c_void, u64, u32, *mut RveCharacterEvent) -> u32;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::{RVE_SCRIPT_ABI_MIN_VERSION, RveHost};
    use std::mem::{offset_of, size_of};

    #[test]
    fn abi43_keeps_the_abi42_prefix_and_appends_only_character_callbacks() {
        assert_eq!(RVE_SCRIPT_ABI_MIN_VERSION, 3);
        let pointer = size_of::<usize>();
        let offsets = [
            offset_of!(RveHost, audio_set_voice_position64),
            offset_of!(RveHost, character_command),
            offset_of!(RveHost, emit_noise),
            offset_of!(RveHost, character_frame),
            offset_of!(RveHost, npc_status),
            offset_of!(RveHost, observation),
            offset_of!(RveHost, character_event),
            size_of::<RveHost>(),
        ];
        #[cfg(target_pointer_width = "64")]
        assert_eq!(offsets[1], 1920);
        for pair in offsets.windows(2) {
            assert_eq!(pair[1], pair[0] + pointer);
        }
        assert_eq!(offset_of!(RveCharacterCommand, stops), 48);
        assert_eq!(offset_of!(RveCharacterCommand, count), 48 + pointer);
        assert_eq!(size_of::<RvePatrolStop>(), 16);
        assert_eq!(size_of::<RveCharacterFrame>(), 68);
        assert_eq!(size_of::<RveNpcStatus>(), 12);
        assert_eq!(size_of::<RveObservation>(), 16);
        assert_eq!(offset_of!(RveCharacterEvent, strength), 40);
    }
}
