//! Native character commands and snapshots for Lua objects.
use super::physics_api::{number_field, reject_unknown_fields};
use super::{
    ActiveCall, live_object_table, method_arguments, object_handle_of, vector_table,
    with_active_call,
};
use crate::lifecycle::ObjectState;
use crate::npc::{NpcCommand, NpcResult, NpcStatus, PatrolStop};
use crate::perception::{NoiseKind, PerceptionEvent};
use crate::transaction::characters::{CharacterCommand, CharacterEvent};
use engine_locomotion::{Direction, EventKind, Frame, MotionState, pose::Face};
use engine_scene::{ObjectHandle, PlayerCameraMode};
use glam::Vec3;
use mlua::{Error as LuaError, Function, Lua, MultiValue, Table, Value};

fn number(value: &Value) -> mlua::Result<f32> {
    let n = match value {
        Value::Integer(n) => *n as f32,
        Value::Number(n) => *n as f32,
        _ => return Err(LuaError::runtime("expected a number")),
    };
    n.is_finite()
        .then_some(n)
        .ok_or_else(|| LuaError::runtime("expected a finite number"))
}

fn vector(x: &Value, y: &Value, z: &Value) -> mlua::Result<Vec3> {
    Ok(Vec3::new(number(x)?, number(y)?, number(z)?))
}

fn target(lua: &Lua, table: &Table) -> mlua::Result<ObjectHandle> {
    object_handle_of(lua, table)?.ok_or_else(|| LuaError::runtime("expected an object handle"))
}

fn face(table: &Table) -> mlua::Result<Face> {
    reject_unknown_fields(table, &["blink", "brow", "anger", "smile", "jaw"], "face")?;
    Ok(Face {
        blink: number_field(table, "blink")?.unwrap_or_default(),
        brow: number_field(table, "brow")?.unwrap_or_default(),
        anger: number_field(table, "anger")?.unwrap_or_default(),
        smile: number_field(table, "smile")?.unwrap_or_default(),
        jaw: number_field(table, "jaw")?.unwrap_or_default(),
    })
}

fn patrol(route: &Table) -> mlua::Result<Vec<PatrolStop>> {
    let len = route.raw_len();
    if !(1..=engine_nav::MAX_PATH_POINTS).contains(&len) {
        return Err(LuaError::runtime("invalid patrol length"));
    }
    for pair in route.clone().pairs::<Value, Value>() {
        if !matches!(pair?.0,Value::Integer(i) if i >= 1 && i <= len as i64) {
            return Err(LuaError::runtime("patrol expects a dense array"));
        }
    }
    (1..=len)
        .map(|i| {
            let stop: Table = route.raw_get(i)?;
            reject_unknown_fields(&stop, &["x", "y", "z", "wait"], "patrol stop")?;
            let axis = |key| {
                number_field(&stop, key)?
                    .ok_or_else(|| LuaError::runtime("patrol needs x, y and z"))
            };
            Ok(PatrolStop {
                point: Vec3::new(axis("x")?, axis("y")?, axis("z")?),
                wait: number_field(&stop, "wait")?.unwrap_or_default(),
            })
        })
        .collect()
}

pub(super) fn emit_noise(lua: &Lua, active: ActiveCall) -> mlua::Result<Function> {
    lua.create_function(move |_, args: MultiValue| {
        let args = args.into_vec();
        let [x, y, z, radius] = args.as_slice() else {
            return Err(LuaError::runtime("rve.emit_noise expects x, y, z, radius"));
        };
        let position = vector(x, y, z)?;
        let radius = number(radius)?;
        with_active_call(&active, |tx| {
            tx.emit_noise(None, position, radius)
                .map_err(LuaError::runtime)
        })?;
        Ok(true)
    })
}

pub(super) fn add_methods(
    lua: &Lua,
    object: &Table,
    handle: ObjectHandle,
    active_call: &ActiveCall,
) -> mlua::Result<()> {
    for name in [
        "character_move",
        "run",
        "crouch",
        "character_jump",
        "character_stop",
        "look_at",
        "look_at_object",
        "clear_look",
        "set_face",
        "set_camera_mode",
        "go_to",
        "chase",
        "watch",
        "unwatch",
        "patrol",
        "emit_noise",
    ] {
        let active = active_call.clone();
        object.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                let args = method_arguments(lua, args, handle)?;
                use CharacterCommand as C;
                let command = match (name, args.as_slice()) {
                    ("character_move", [x, y, z]) => C::Move(vector(x, y, z)?),
                    ("run", [Value::Boolean(v)]) => C::Run(*v),
                    ("crouch", [Value::Boolean(v)]) => C::Crouch(*v),
                    ("character_jump", []) => C::Jump,
                    ("character_stop", []) => C::Stop,
                    ("look_at", [x, y, z]) => C::LookAt(vector(x, y, z)?),
                    ("look_at_object", [Value::Table(t)]) => C::LookAtObject(target(lua, t)?),
                    ("clear_look", []) => C::ClearLook,
                    ("set_face", [Value::Table(t)]) => C::Face(face(t)?),
                    ("set_camera_mode", [Value::String(mode)]) => {
                        C::Camera(match mode.to_str()?.as_ref() {
                            "first_person" => PlayerCameraMode::FirstPerson,
                            "third_person" => PlayerCameraMode::ThirdPerson,
                            _ => return Err(LuaError::runtime("unknown player camera mode")),
                        })
                    }
                    ("go_to", [x, y, z]) => C::Navigate(NpcCommand::GoTo(vector(x, y, z)?)),
                    ("patrol", [Value::Table(t)]) => C::Navigate(NpcCommand::Patrol(patrol(t)?)),
                    ("chase", [Value::Table(t)]) => C::Navigate(NpcCommand::Chase(target(lua, t)?)),
                    ("watch", [Value::Table(t)]) => C::Watch(target(lua, t)?),
                    ("unwatch", [Value::Table(t)]) => C::Unwatch(target(lua, t)?),
                    ("emit_noise", [radius]) => {
                        let radius = number(radius)?;
                        with_active_call(&active, |tx| {
                            tx.emit_noise(Some(handle), Vec3::ZERO, radius)
                                .map_err(LuaError::runtime)
                        })?;
                        return Ok(true);
                    }
                    _ => {
                        return Err(LuaError::runtime(format!(
                            "invalid arguments to object.{name}"
                        )));
                    }
                };
                with_active_call(&active, |tx| {
                    tx.character_command(handle, command)
                        .map_err(LuaError::runtime)
                })?;
                Ok(true)
            })?,
        )?;
    }

    for name in [
        "character_frame",
        "npc_status",
        "observation",
        "character_events",
    ] {
        let active = active_call.clone();
        object.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                let args = method_arguments(lua, args, handle)?;
                let other = match (name, args.as_slice()) {
                    ("observation", [Value::Table(t)]) => Some(target(lua, t)?),
                    ("observation", _) => {
                        return Err(LuaError::runtime("observation expects a target"));
                    }
                    (_, []) => None,
                    _ => {
                        return Err(LuaError::runtime(format!(
                            "object.{name} expects no arguments"
                        )));
                    }
                };
                with_active_call(&active, |tx| {
                    if tx.object_state(handle) == ObjectState::Dead
                        || other
                            .is_some_and(|t| t == handle || tx.object_state(t) == ObjectState::Dead)
                    {
                        return Err(LuaError::runtime("invalid character object or target"));
                    }
                    Ok(())
                })?;
                if let Some(t) = other {
                    let sample = with_active_call(&active, |tx| Ok(tx.observation(handle, t)))?;
                    let Some(sample) = sample else {
                        return Ok(None);
                    };
                    let table = lua.create_table()?;
                    table.set("visible", sample.visible)?;
                    table.set("distance", sample.distance)?;
                    table.set("light", sample.light)?;
                    table.set("effective_range", sample.effective_range)?;
                    return Ok(Some(table));
                }
                match name {
                    "character_frame" => {
                        with_active_call(&active, |tx| Ok(tx.character_frame(handle).cloned()))?
                            .as_ref()
                            .map(|frame| frame_table(lua, frame))
                            .transpose()
                    }
                    "npc_status" => with_active_call(&active, |tx| Ok(tx.npc_status(handle)))?
                        .map(|s| status_table(lua, s))
                        .transpose(),
                    _ => {
                        // Release the transaction borrow before resolving event object tables.
                        let events = with_active_call(&active, |tx| {
                            Ok(tx.character_events(handle).to_vec())
                        })?;
                        let table = lua.create_table()?;
                        for (i, event) in events.into_iter().enumerate() {
                            table.raw_set(i + 1, event_table(lua, &active, event)?)?;
                        }
                        Ok(Some(table))
                    }
                }
            })?,
        )?;
    }
    Ok(())
}

fn frame_table(lua: &Lua, f: &Frame) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set(
        "state",
        match f.state {
            MotionState::Grounded => "grounded",
            MotionState::Windup => "windup",
            MotionState::Rising => "rising",
            MotionState::Falling => "falling",
            MotionState::LightLanding => "light_landing",
            MotionState::HeavyLanding => "heavy_landing",
        },
    )?;
    t.set("grounded", f.grounded)?;
    t.set("yaw_deg", f.yaw_deg)?;
    t.set("crouch", f.crouch)?;
    t.set("compression", f.compression)?;
    t.set("velocity", vector_table(lua, f.velocity.to_array())?)?;
    t.set(
        "local_displacement",
        vector_table(lua, f.local_displacement.to_array())?,
    )?;
    t.set(
        "local_velocity",
        vector_table(lua, f.local_velocity.to_array())?,
    )?;
    t.set(
        "direction",
        f.direction.map(|d| match d {
            Direction::Forward => "forward",
            Direction::ForwardRight => "forward_right",
            Direction::Right => "right",
            Direction::BackRight => "back_right",
            Direction::Back => "back",
            Direction::BackLeft => "back_left",
            Direction::Left => "left",
            Direction::ForwardLeft => "forward_left",
        }),
    )?;
    t.set("phase", f.phase)?;
    t.set("rate", f.rate)?;
    Ok(t)
}

fn result(t: &Table, key: &str, value: NpcResult) -> mlua::Result<()> {
    t.set(
        key,
        match value {
            NpcResult::Arrived => "arrived",
            NpcResult::PatrolStop(i) => {
                t.set("index", i + 1)?;
                "patrol_stop"
            }
            NpcResult::Partial => "partial",
            NpcResult::Failed(error) => {
                t.set("reason", error.reason())?;
                "failed"
            }
            NpcResult::TargetLost => "target_lost",
            NpcResult::Stopped => "stopped",
            NpcResult::Replaced => "replaced",
        },
    )
}

fn status_table(lua: &Lua, status: NpcStatus) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set(
        "state",
        match status {
            NpcStatus::Idle => "idle",
            NpcStatus::Moving => "moving",
            NpcStatus::Waiting => "waiting",
            NpcStatus::InReach => "in_reach",
            NpcStatus::Finished(value) => {
                result(&t, "result", value)?;
                "finished"
            }
        },
    )?;
    Ok(t)
}

fn event_table(lua: &Lua, active: &ActiveCall, event: CharacterEvent) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match event {
        CharacterEvent::Motion(motion) => {
            t.set("kind", "motion")?;
            t.set(
                "event",
                match motion.kind {
                    EventKind::LeftStep => "left_step",
                    EventKind::RightStep => "right_step",
                    EventKind::Jump => "jump",
                    EventKind::LightLanding => "light_landing",
                    EventKind::HeavyLanding => "heavy_landing",
                },
            )?;
            t.set("noise", motion.noise)?;
        }
        CharacterEvent::Navigation(value) => {
            t.set("kind", "navigation")?;
            result(&t, "event", value)?;
        }
        CharacterEvent::Perception(value) => {
            t.set("kind", "perception")?;
            match value {
                PerceptionEvent::Appeared { target, .. } | PerceptionEvent::Lost { target, .. } => {
                    t.set(
                        "event",
                        if matches!(value, PerceptionEvent::Appeared { .. }) {
                            "appeared"
                        } else {
                            "lost"
                        },
                    )?;
                    t.set("target", live_object_table(lua, active, target)?)?;
                }
                PerceptionEvent::Heard {
                    noise, strength, ..
                } => {
                    t.set("event", "heard")?;
                    if let Some(source) = noise.source {
                        t.set("source", live_object_table(lua, active, source)?)?;
                    }
                    t.set(
                        "noise_kind",
                        match noise.kind {
                            NoiseKind::Footstep => "footstep",
                            NoiseKind::Jump => "jump",
                            NoiseKind::Landing => "landing",
                            NoiseKind::Custom => "custom",
                        },
                    )?;
                    t.set("position", vector_table(lua, noise.position.to_array())?)?;
                    t.set("radius", noise.radius)?;
                    t.set("strength", strength)?;
                }
            }
        }
    }
    Ok(t)
}
