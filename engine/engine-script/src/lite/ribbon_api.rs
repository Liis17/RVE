//! Методы ленты сплайна и следа у объекта Lua.

use super::physics_api::{bool_field, number_field, reject_unknown_fields, table_argument};
use super::{ActiveCall, method_arguments, object_alive, read_vector, with_active_call};
use crate::transaction::{SplineMeshValues, TrailValues};
use engine_scene::{ObjectHandle, TrailCommand};
use glam::Vec3;
use mlua::{Error as LuaError, Lua, MultiValue, Table, Value};

pub(super) fn add_methods(
    lua: &Lua,
    object: &Table,
    handle: ObjectHandle,
    active_call: &ActiveCall,
) -> mlua::Result<()> {
    let active = active_call.clone();
    object.set(
        "get_spline_mesh",
        lua.create_function(move |lua, _arguments: MultiValue| {
            if !object_alive(&active, handle)? {
                return Ok(None);
            }
            with_active_call(&active, |transaction| Ok(transaction.spline_mesh(handle)))?
                .map(|values| spline_mesh_table(lua, values))
                .transpose()
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "set_spline_mesh",
        lua.create_function(move |_, arguments: MultiValue| {
            let table = table_argument(arguments, "object.set_spline_mesh")?;
            if !object_alive(&active, handle)? {
                return Ok(false);
            }
            with_active_call(&active, |transaction| {
                let current = transaction
                    .spline_mesh(handle)
                    .ok_or_else(|| LuaError::runtime("object has no spline_mesh"))?;
                transaction
                    .stage_spline_mesh(handle, spline_mesh_from_table(&table, current)?)
                    .map_err(LuaError::runtime)?;
                Ok(true)
            })
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "get_trail",
        lua.create_function(move |lua, _arguments: MultiValue| {
            if !object_alive(&active, handle)? {
                return Ok(None);
            }
            with_active_call(&active, |transaction| Ok(transaction.trail(handle)))?
                .map(|values| trail_table(lua, values))
                .transpose()
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "set_trail",
        lua.create_function(move |_, arguments: MultiValue| {
            let table = table_argument(arguments, "object.set_trail")?;
            if !object_alive(&active, handle)? {
                return Ok(false);
            }
            with_active_call(&active, |transaction| {
                let current = transaction
                    .trail(handle)
                    .ok_or_else(|| LuaError::runtime("object has no trail_renderer"))?;
                transaction
                    .stage_trail(handle, trail_from_table(&table, current)?)
                    .map_err(LuaError::runtime)?;
                Ok(true)
            })
        })?,
    )?;

    for (name, precise) in [("trail_add_point", false), ("trail_add_point64", true)] {
        let active = active_call.clone();
        object.set(
            name,
            lua.create_function(move |lua, arguments: MultiValue| {
                let mut arguments = method_arguments(lua, arguments, handle)?.into_iter();
                let mut vector = |name| match arguments.next() {
                    Some(Value::Table(table)) => Ok(table),
                    _ => Err(LuaError::runtime(format!(
                        "object.trail_add_point expects a {name} vector"
                    ))),
                };
                let (position, normal) = (vector("position")?, vector("normal")?);
                let normal = Vec3::from_array(read_vector(&normal, "normal")?);
                let command = if precise {
                    let point = super::read_point64(&position)?;
                    TrailCommand::add_world_point(engine_scene::WorldPoint::Exact(point), normal)
                } else {
                    TrailCommand::add_point(
                        Vec3::from_array(read_vector(&position, "position")?),
                        normal,
                    )
                }
                .map_err(LuaError::runtime)?;
                stage_command(&active, handle, command)
            })?,
        )?;
    }
    for (name, command) in [
        ("trail_break", TrailCommand::Break),
        ("trail_clear", TrailCommand::Clear),
    ] {
        let active = active_call.clone();
        object.set(
            name,
            lua.create_function(move |_, _arguments: MultiValue| {
                stage_command(&active, handle, command)
            })?,
        )?;
    }
    Ok(())
}

fn stage_command(
    active_call: &ActiveCall,
    handle: ObjectHandle,
    command: TrailCommand,
) -> mlua::Result<bool> {
    if !object_alive(active_call, handle)? {
        return Ok(false);
    }
    with_active_call(active_call, |transaction| {
        transaction
            .stage_trail_command(handle, command)
            .map_err(LuaError::runtime)?;
        Ok(true)
    })
}

fn spline_mesh_from_table(
    table: &Table,
    mut values: SplineMeshValues,
) -> mlua::Result<SplineMeshValues> {
    reject_unknown_fields(table, &["visible", "width", "color"], "spline_mesh")?;
    values.visible = bool_field(table, "visible")?.unwrap_or(values.visible);
    values.width = number_field(table, "width")?.unwrap_or(values.width);
    values.color = color_field(table)?.unwrap_or(values.color);
    Ok(values)
}

fn trail_from_table(table: &Table, mut values: TrailValues) -> mlua::Result<TrailValues> {
    reject_unknown_fields(
        table,
        &["emitting", "width", "lifetime", "fade_time", "color"],
        "trail",
    )?;
    values.emitting = bool_field(table, "emitting")?.unwrap_or(values.emitting);
    values.width = number_field(table, "width")?.unwrap_or(values.width);
    values.lifetime = number_field(table, "lifetime")?.unwrap_or(values.lifetime);
    values.fade_time = number_field(table, "fade_time")?.unwrap_or(values.fade_time);
    values.color = color_field(table)?.unwrap_or(values.color);
    Ok(values)
}

/// Линейный цвет `{r=, g=, b=, a=}`: нужны все четыре канала.
fn color_field(table: &Table) -> mlua::Result<Option<[f32; 4]>> {
    let color = match table.get::<Value>("color")? {
        Value::Nil => return Ok(None),
        Value::Table(color) => color,
        _ => return Err(LuaError::runtime("color must be a table")),
    };
    reject_unknown_fields(&color, &["r", "g", "b", "a"], "color")?;
    let mut result = [0.0; 4];
    for (value, channel) in result.iter_mut().zip(["r", "g", "b", "a"]) {
        *value = number_field(&color, channel)?
            .ok_or_else(|| LuaError::runtime("color needs r, g, b and a"))?;
    }
    Ok(Some(result))
}

fn color_table(lua: &Lua, color: [f32; 4]) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (value, channel) in color.into_iter().zip(["r", "g", "b", "a"]) {
        table.set(channel, value)?;
    }
    Ok(table)
}

fn spline_mesh_table(lua: &Lua, values: SplineMeshValues) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("visible", values.visible)?;
    table.set("width", values.width)?;
    table.set("color", color_table(lua, values.color)?)?;
    Ok(table)
}

fn trail_table(lua: &Lua, values: TrailValues) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("emitting", values.emitting)?;
    table.set("width", values.width)?;
    table.set("lifetime", values.lifetime)?;
    table.set("fade_time", values.fade_time)?;
    table.set("color", color_table(lua, values.color)?)?;
    Ok(table)
}
