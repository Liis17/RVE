//! Native Player and NPC control and object sensors (script ABI 42).
use crate::abi::*;
use crate::{Context, Object, Vec3, navigation::NavError};

/// A missing host callback or a rejected request (invalid value, object, role or phase).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharacterError {
    Unavailable,
    Rejected,
}

impl std::fmt::Display for CharacterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "the character callback is unavailable",
            Self::Rejected => "the character request was rejected",
        })
    }
}
impl std::error::Error for CharacterError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerCameraMode {
    FirstPerson = 0,
    ThirdPerson = 1,
}

/// Blink and jaw range from 0 to 1. The remaining weights range from -1 to 1.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Face {
    pub blink: f32,
    pub brow: f32,
    pub anger: f32,
    pub smile: f32,
    pub jaw: f32,
}

/// World-space foot position and wait time in game seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatrolStop {
    pub point: Vec3,
    pub wait: f32,
}

// Only numeric codes cross the ABI. Decode each explicitly, including future unknown values.
macro_rules! character_codes {
    ($name:ident { $($variant:ident = $value:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant = $value),+ }
        impl $name {
            fn decode(code: u32) -> Result<Self, CharacterError> {
                match code {
                    $($value => Ok(Self::$variant),)+
                    _ => Err(CharacterError::Rejected)
                }
            }
        }
    }
}

character_codes! { MotionState {
    Grounded = 1,
    Windup = 2,
    Rising = 3,
    Falling = 4,
    LightLanding = 5,
    HeavyLanding = 6,
} }
character_codes! { Direction {
    Forward = 1,
    ForwardRight = 2,
    Right = 3,
    BackRight = 4,
    Back = 5,
    BackLeft = 6,
    Left = 7,
    ForwardLeft = 8,
} }
character_codes! { MotionEvent {
    LeftStep = 1,
    RightStep = 2,
    Jump = 3,
    LightLanding = 4,
    HeavyLanding = 5,
} }
character_codes! { NoiseKind {
    Footstep = 1,
    Jump = 2,
    Landing = 3,
    Custom = 4,
} }

/// Snapshot of the last motor step. Local axes are +X right and -Z forward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterFrame {
    pub state: MotionState,
    pub grounded: bool,
    pub yaw_deg: f32,
    pub crouch: f32,
    pub compression: f32,
    pub velocity: Vec3,
    pub local_displacement: Vec3,
    pub local_velocity: Vec3,
    pub direction: Option<Direction>,
    pub phase: f32,
    pub rate: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpcResult {
    Arrived,
    /// Zero-based index in the route.
    PatrolStop(usize),
    Partial,
    Failed(NavError),
    TargetLost,
    Stopped,
    Replaced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpcStatus {
    Idle,
    Moving,
    Waiting,
    InReach,
    Finished(NpcResult),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observation {
    pub visible: bool,
    pub distance: f32,
    pub light: f32,
    pub effective_range: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PerceptionEvent {
    Appeared {
        target: Object,
    },
    Lost {
        target: Object,
    },
    Heard {
        source: Option<Object>,
        position: Vec3,
        radius: f32,
        kind: NoiseKind,
        strength: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CharacterEvent {
    Motion { event: MotionEvent, noise: f32 },
    Navigation(NpcResult),
    Perception(PerceptionEvent),
}

fn array(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}
fn vector([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(x, y, z)
}

fn flag(value: u32) -> Result<bool, CharacterError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(CharacterError::Rejected),
    }
}

fn npc_result(value: RveNpcResult) -> Result<NpcResult, CharacterError> {
    Ok(match value.kind {
        RVE_RESULT_ARRIVED => NpcResult::Arrived,
        RVE_RESULT_PATROL_STOP if value.detail < RVE_NAV_MAX_POINTS => {
            NpcResult::PatrolStop(value.detail as usize)
        }
        RVE_RESULT_PARTIAL => NpcResult::Partial,
        RVE_RESULT_FAILED => NpcResult::Failed(match value.detail {
            RVE_NAV_UNAVAILABLE => NavError::Unavailable,
            RVE_NAV_START_OFF_MESH => NavError::StartOffMesh,
            RVE_NAV_PATH_TOO_LONG => NavError::PathTooLong,
            RVE_NAV_SEARCH_LIMIT => NavError::SearchLimit,
            RVE_NAV_INVALID_POINT => NavError::InvalidPoint,
            _ => return Err(CharacterError::Rejected),
        }),
        RVE_RESULT_TARGET_LOST => NpcResult::TargetLost,
        RVE_RESULT_STOPPED => NpcResult::Stopped,
        RVE_RESULT_REPLACED => NpcResult::Replaced,
        _ => return Err(CharacterError::Rejected),
    })
}

fn event_object(handle: u64) -> Result<Object, CharacterError> {
    if handle as u32 == 0 || handle > i64::MAX as u64 {
        return Err(CharacterError::Rejected);
    }
    Ok(Object { handle })
}

fn decode_event(value: RveCharacterEvent) -> Result<CharacterEvent, CharacterError> {
    Ok(match value.kind {
        RVE_EVENT_MOTION => CharacterEvent::Motion {
            event: MotionEvent::decode(value.detail)?,
            noise: value.radius,
        },
        RVE_EVENT_NAVIGATION => CharacterEvent::Navigation(npc_result(value.result)?),
        RVE_EVENT_APPEARED => CharacterEvent::Perception(PerceptionEvent::Appeared {
            target: event_object(value.object)?,
        }),
        RVE_EVENT_LOST => CharacterEvent::Perception(PerceptionEvent::Lost {
            target: event_object(value.object)?,
        }),
        RVE_EVENT_HEARD => CharacterEvent::Perception(PerceptionEvent::Heard {
            source: (value.object != 0)
                .then(|| event_object(value.object))
                .transpose()?,
            position: vector(value.position),
            radius: value.radius,
            kind: NoiseKind::decode(value.detail)?,
            strength: value.strength,
        }),
        _ => return Err(CharacterError::Rejected),
    })
}

fn accepted(value: bool) -> Result<(), CharacterError> {
    value.then_some(()).ok_or(CharacterError::Rejected)
}

fn read<T: Default>(query: impl FnOnce(&mut T) -> u32) -> Result<Option<T>, CharacterError> {
    let mut value = T::default();
    match query(&mut value) {
        RVE_CHARACTER_OK => Ok(Some(value)),
        RVE_CHARACTER_EMPTY => Ok(None),
        _ => Err(CharacterError::Rejected),
    }
}

impl Context<'_> {
    /// Emits a sound for hearing sensors at a world position. Does not play audio.
    pub fn emit_noise(&mut self, position: Vec3, radius: f32) -> Result<(), CharacterError> {
        let callback = self.host.emit_noise.ok_or(CharacterError::Unavailable)?;
        // SAFETY: the position lives for this synchronous call.
        accepted(unsafe { callback(self.host.call_ctx(), 0, &array(position), radius) })
    }
}

impl Object {
    fn command(
        &self,
        ctx: &mut Context<'_>,
        command: RveCharacterCommand,
    ) -> Result<(), CharacterError> {
        let callback = ctx
            .host
            .character_command
            .ok_or(CharacterError::Unavailable)?;
        // SAFETY: command and any patrol buffer remain alive until the callback returns.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, &command) })
    }

    pub fn character_move(
        &self,
        ctx: &mut Context<'_>,
        direction: Vec3,
    ) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_MOVE,
                vector: array(direction),
                ..Default::default()
            },
        )
    }

    pub fn run(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_RUN,
                value: enabled.into(),
                ..Default::default()
            },
        )
    }

    pub fn crouch(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_CROUCH,
                value: enabled.into(),
                ..Default::default()
            },
        )
    }

    pub fn character_jump(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_JUMP,
                ..Default::default()
            },
        )
    }

    pub fn character_stop(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_STOP,
                ..Default::default()
            },
        )
    }

    pub fn look_at(&self, ctx: &mut Context<'_>, point: Vec3) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_LOOK_AT,
                vector: array(point),
                ..Default::default()
            },
        )
    }

    pub fn look_at_object(
        &self,
        ctx: &mut Context<'_>,
        target: Object,
    ) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_LOOK_AT_OBJECT,
                target: target.handle,
                ..Default::default()
            },
        )
    }

    pub fn clear_look(&self, ctx: &mut Context<'_>) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_CLEAR_LOOK,
                ..Default::default()
            },
        )
    }

    pub fn set_face(&self, ctx: &mut Context<'_>, face: Face) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_FACE,
                face: [face.blink, face.brow, face.anger, face.smile, face.jaw],
                ..Default::default()
            },
        )
    }

    pub fn set_camera_mode(
        &self,
        ctx: &mut Context<'_>,
        mode: PlayerCameraMode,
    ) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_CAMERA,
                value: mode as u32,
                ..Default::default()
            },
        )
    }

    pub fn go_to(&self, ctx: &mut Context<'_>, point: Vec3) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_GO_TO,
                vector: array(point),
                ..Default::default()
            },
        )
    }

    pub fn chase(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_CHASE,
                target: target.handle,
                ..Default::default()
            },
        )
    }

    pub fn watch(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_WATCH,
                target: target.handle,
                ..Default::default()
            },
        )
    }

    pub fn unwatch(&self, ctx: &mut Context<'_>, target: Object) -> Result<(), CharacterError> {
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_UNWATCH,
                target: target.handle,
                ..Default::default()
            },
        )
    }

    /// Starts a repeating route. The host copies the stops before returning.
    pub fn patrol(
        &self,
        ctx: &mut Context<'_>,
        route: &[PatrolStop],
    ) -> Result<(), CharacterError> {
        if !(1..=RVE_NAV_MAX_POINTS as usize).contains(&route.len()) {
            return Err(CharacterError::Rejected);
        }
        let stops: Vec<_> = route
            .iter()
            .map(|s| RvePatrolStop {
                point: array(s.point),
                wait: s.wait,
            })
            .collect();
        self.command(
            ctx,
            RveCharacterCommand {
                kind: RVE_CMD_PATROL,
                stops: stops.as_ptr(),
                count: stops.len() as u32,
                ..Default::default()
            },
        )
    }

    /// Emits a sound for hearing sensors from this object.
    pub fn emit_noise(&self, ctx: &mut Context<'_>, radius: f32) -> Result<(), CharacterError> {
        let callback = ctx.host.emit_noise.ok_or(CharacterError::Unavailable)?;
        // SAFETY: a nonzero source selects object noise, which takes no position pointer.
        accepted(unsafe { callback(ctx.host.call_ctx(), self.handle, std::ptr::null(), radius) })
    }

    pub fn character_frame(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<CharacterFrame>, CharacterError> {
        let callback = ctx
            .host
            .character_frame
            .ok_or(CharacterError::Unavailable)?;
        // SAFETY: read provides writable storage for this synchronous call.
        read(|out| unsafe { callback(ctx.host.call_ctx(), self.handle, out) })?
            .map(|v| {
                Ok(CharacterFrame {
                    state: MotionState::decode(v.state)?,
                    grounded: flag(v.grounded)?,
                    yaw_deg: v.yaw_deg,
                    crouch: v.crouch,
                    compression: v.compression,
                    velocity: vector(v.velocity),
                    local_displacement: vector(v.local_displacement),
                    local_velocity: vector(v.local_velocity),
                    direction: (v.direction != 0)
                        .then(|| Direction::decode(v.direction))
                        .transpose()?,
                    phase: v.phase,
                    rate: v.rate,
                })
            })
            .transpose()
    }

    pub fn npc_status(&self, ctx: &Context<'_>) -> Result<Option<NpcStatus>, CharacterError> {
        let callback = ctx.host.npc_status.ok_or(CharacterError::Unavailable)?;
        // SAFETY: read provides writable storage for this synchronous call.
        read(|out| unsafe { callback(ctx.host.call_ctx(), self.handle, out) })?
            .map(|v| {
                Ok(match v.state {
                    RVE_NPC_IDLE => NpcStatus::Idle,
                    RVE_NPC_MOVING => NpcStatus::Moving,
                    RVE_NPC_WAITING => NpcStatus::Waiting,
                    RVE_NPC_IN_REACH => NpcStatus::InReach,
                    RVE_NPC_FINISHED => NpcStatus::Finished(npc_result(v.result)?),
                    _ => return Err(CharacterError::Rejected),
                })
            })
            .transpose()
    }

    pub fn observation(
        &self,
        ctx: &Context<'_>,
        target: Object,
    ) -> Result<Option<Observation>, CharacterError> {
        let callback = ctx.host.observation.ok_or(CharacterError::Unavailable)?;
        // SAFETY: read provides writable storage for this synchronous call.
        read(|out| unsafe { callback(ctx.host.call_ctx(), self.handle, target.handle, out) })?
            .map(|v| {
                Ok(Observation {
                    visible: flag(v.visible)?,
                    distance: v.distance,
                    light: v.light,
                    effective_range: v.effective_range,
                })
            })
            .transpose()
    }

    /// Reads without consuming. Use one callback phase to avoid processing an event twice.
    pub fn character_events(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Vec<CharacterEvent>, CharacterError> {
        let callback = ctx
            .host
            .character_event
            .ok_or(CharacterError::Unavailable)?;
        let mut events = Vec::new();
        for index in 0..=u32::MAX {
            // SAFETY: read provides writable storage for this synchronous call.
            let Some(event) =
                read(|out| unsafe { callback(ctx.host.call_ctx(), self.handle, index, out) })?
            else {
                return Ok(events);
            };
            events.push(decode_event(event)?);
        }
        Err(CharacterError::Rejected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_codes_reject_unknown_tags_and_malformed_payloads() {
        for code in [0, u32::MAX] {
            assert!(MotionState::decode(code).is_err());
            assert!(MotionEvent::decode(code).is_err());
            assert!(Direction::decode(code).is_err());
            assert!(NoiseKind::decode(code).is_err());
        }
        assert_eq!(Direction::decode(8), Ok(Direction::ForwardLeft));
        assert_eq!(MotionState::decode(6), Ok(MotionState::HeavyLanding));
        assert_eq!(NoiseKind::decode(4), Ok(NoiseKind::Custom));
        for (kind, detail) in [
            (RVE_RESULT_FAILED, RVE_NAV_COMPLETE),
            (RVE_RESULT_PATROL_STOP, RVE_NAV_MAX_POINTS),
            (u32::MAX, 0),
        ] {
            assert_eq!(
                npc_result(RveNpcResult { kind, detail }),
                Err(CharacterError::Rejected)
            );
        }
        for object in [0, 1 << 32, u64::MAX] {
            assert!(
                decode_event(RveCharacterEvent {
                    kind: RVE_EVENT_APPEARED,
                    object,
                    ..Default::default()
                })
                .is_err()
            );
        }
    }
}
