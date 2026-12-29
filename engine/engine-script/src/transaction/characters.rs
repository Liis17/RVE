//! Команды остаются в журнале callback до commit. Снимок движения общий для всех скриптов.
use super::{ObjectState, ScriptTransaction};
use crate::net::NetScriptState;
use crate::npc::{NpcCommand, NpcResult, NpcStatus};
use crate::perception::{Noise, NoiseKind, Observation, Perception, PerceptionEvent};
use engine_locomotion::{Frame, LocomotionEvent, MotionResult, Motor, MovePlan, pose::Face};
use engine_physics::{BodyHandle, QueryOverrides, character_controller_scaled};
use engine_scene::{NetAuthority, NetMode, ObjectHandle, PlayerCameraMode, World, WorldObject};
use glam::Vec3;
use std::collections::HashMap;

const MAX_REQUESTS: usize = 1024;

#[derive(Clone, Debug)]
pub(crate) enum CharacterCommand {
    Move(Vec3),
    Run(bool),
    Crouch(bool),
    Jump,
    Stop,
    LookAt(Vec3),
    LookAtObject(ObjectHandle),
    ClearLook,
    Face(Face),
    Navigate(NpcCommand),
    Camera(PlayerCameraMode),
    Watch(ObjectHandle),
    Unwatch(ObjectHandle),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CharacterEvent {
    Motion(LocomotionEvent),
    Navigation(NpcResult),
    Perception(PerceptionEvent),
}

pub(crate) enum Request {
    Command(ObjectHandle, CharacterCommand),
    Noise(Noise),
}

#[derive(Default)]
pub(crate) struct CharacterData {
    pub(crate) queue: Vec<Request>,
    pub(crate) frames: HashMap<ObjectHandle, Frame>,
    pub(crate) statuses: HashMap<ObjectHandle, NpcStatus>,
    pub(crate) events: HashMap<ObjectHandle, Vec<CharacterEvent>>,
    pub(crate) perception: Perception,
    pub(crate) repeat_fixed: bool,
}

// На сервере реплику с authority=owner и удалённым владельцем ведёт этот владелец.
pub(crate) fn local_motor(world: &World, net: &NetScriptState, handle: ObjectHandle) -> bool {
    let Some(identity) = world.network_identity(handle) else {
        return true;
    };
    let owner = net.object(handle).and_then(|s| s.owner);
    match net.mode() {
        NetMode::Offline => true,
        NetMode::Client => {
            identity.authority == NetAuthority::Owner
                && owner.is_some()
                && owner == net.local_peer()
        }
        NetMode::Host | NetMode::Server => {
            identity.authority != NetAuthority::Owner
                || owner.is_none()
                || owner == net.local_peer()
        }
    }
}

impl CharacterCommand {
    pub(crate) fn target(&self) -> Option<ObjectHandle> {
        match self {
            Self::Watch(t)
            | Self::Unwatch(t)
            | Self::LookAtObject(t)
            | Self::Navigate(NpcCommand::Chase(t)) => Some(*t),
            _ => None,
        }
    }

    pub(crate) fn accepts(&self, object: &WorldObject) -> bool {
        match self {
            Self::Watch(_) | Self::Unwatch(_) => object.vision.is_some(),
            Self::Camera(_) => object.player_controller.is_some(),
            Self::Navigate(_) => object.npc_controller.is_some(),
            _ => object.player_controller.is_some() || object.npc_controller.is_some(),
        }
    }
}

impl ScriptTransaction {
    pub(super) fn require_script_motor(&self, handle: ObjectHandle) -> Result<(), String> {
        if self
            .world()
            .and_then(|w| w.object(handle))
            .is_some_and(|o| o.player_controller.is_some() || o.npc_controller.is_some())
        {
            return Err("native character movement requires character commands".into());
        }
        Ok(())
    }

    fn enqueue_character(&mut self, request: Request) -> Result<(), String> {
        self.require_writable("character commands")?;
        if self.pending_characters.len() + self.characters.queue.len() >= MAX_REQUESTS {
            return Err("character command queue is full".into());
        }
        self.pending_characters.push(request);
        Ok(())
    }

    pub(crate) fn character_command(
        &mut self,
        handle: ObjectHandle,
        command: CharacterCommand,
    ) -> Result<(), String> {
        use CharacterCommand::*;
        let world = self.world().ok_or("missing world")?;
        if let Some(object) = world.object(handle) {
            if !command.accepts(object) {
                return Err("object lacks the component required by this character command".into());
            }
            if !matches!(command, Watch(_) | Unwatch(_))
                && !local_motor(world, &self.net.borrow(), handle)
            {
                return Err("cannot control a remote character".into());
            }
        } else if !world.is_reserved(handle) {
            return Err("character object no longer exists".into());
        }
        if let Some(target) = command.target()
            && (target == handle || self.object_state(target) == ObjectState::Dead)
        {
            return Err("invalid character target".into());
        }
        match &command {
            Move(v) | LookAt(v) if !v.is_finite() => {
                return Err("character vector must be finite".into());
            }
            Face(f)
                if ![f.blink, f.jaw].iter().all(|v| (0.0..=1.0).contains(v))
                    || ![f.brow, f.anger, f.smile]
                        .iter()
                        .all(|v| (-1.0..=1.0).contains(v)) =>
            {
                return Err("invalid facial expression".into());
            }
            Navigate(command) => command.validate()?,
            _ => {}
        }
        self.enqueue_character(Request::Command(handle, command))
    }

    pub(crate) fn emit_noise(
        &mut self,
        source: Option<ObjectHandle>,
        position: Vec3,
        radius: f32,
    ) -> Result<(), String> {
        if !radius.is_finite()
            || radius <= 0.0
            || (source.is_none() && !position.is_finite())
            || source.is_some_and(|h| self.object_state(h) == ObjectState::Dead)
        {
            return Err("invalid noise source or radius".into());
        }
        self.enqueue_character(Request::Noise(Noise {
            source,
            position: position.as_dvec3(),
            radius,
            kind: NoiseKind::Custom,
        }))
    }

    pub(crate) fn character_frame(&self, handle: ObjectHandle) -> Option<&Frame> {
        self.characters.frames.get(&handle)
    }

    pub(crate) fn npc_status(&self, handle: ObjectHandle) -> Option<NpcStatus> {
        self.characters.statuses.get(&handle).copied()
    }

    pub(crate) fn observation(
        &self,
        observer: ObjectHandle,
        target: ObjectHandle,
    ) -> Option<Observation> {
        self.characters.perception.observation(observer, target)
    }

    pub(crate) fn character_events(&self, handle: ObjectHandle) -> &[CharacterEvent] {
        if self.characters.repeat_fixed {
            return &[];
        }
        self.characters
            .events
            .get(&handle)
            .map_or(&[], Vec::as_slice)
    }
}

pub(crate) struct CharacterMotor<'a> {
    pub(crate) tx: &'a mut ScriptTransaction,
    pub(crate) object: ObjectHandle,
    pub(crate) body: BodyHandle,
    pub(crate) scale: Vec3,
}

impl Motor for CharacterMotor<'_> {
    type Error = String;

    fn can_stand(&self, standing_height: f32) -> Result<bool, Self::Error> {
        let controller =
            character_controller_scaled(self.tx.controller_component(self.object)?, self.scale)
                .map_err(|e| e.to_string())?;
        let physics = self.tx.physics.borrow();
        let center = self
            .tx
            .pending_pose(self.object)
            .ok_or("missing character")?
            .position()
            .exact()
            .ok_or("character outside world")?;
        controller
            .can_stand(
                physics.snapshot()?,
                self.body,
                center,
                standing_height * self.scale.y.abs(),
                QueryOverrides {
                    enabled: &physics.enabled_overrides(),
                    ..Default::default()
                },
            )
            .map_err(|e| e.to_string())
    }

    fn move_character(&mut self, plan: MovePlan) -> Result<MotionResult, Self::Error> {
        if plan.center_delta != 0.0 {
            self.tx.stage_controller(self.object, plan.capsule)?;
            let pose = self
                .tx
                .pending_pose(self.object)
                .ok_or("missing character")?;
            let delta = f64::from(plan.center_delta * self.scale.y.abs());
            let center = pose
                .position()
                .exact()
                .and_then(|p| p.translated([0.0, delta, 0.0]))
                .ok_or("character outside world")?;
            if !self
                .tx
                .stage_pose(self.object, pose.with_position(center.into()))
            {
                return Err("cannot change character height".into());
            }
        }
        let controller = character_controller_scaled(plan.movement_capsule(), self.scale)
            .map_err(|e| e.to_string())?;
        let result =
            self.tx
                .sweep_character(self.object, self.body, controller, plan.displacement)?;
        self.tx.pending_vertical.insert(
            self.object,
            result.translation.y / self.tx.physics_phase_dt.unwrap(),
        );
        Ok(MotionResult {
            grounded: result.grounded,
            translation: result.translation,
            hit_ceiling: plan.displacement.y > 0.0
                && result.translation.y < plan.displacement.y - 1e-4,
        })
    }
}
