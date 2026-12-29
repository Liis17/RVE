//! Методы сплайна у объекта Lua. Индексы точек с единицы.

use super::physics_api::{
    bool_field, reject_unknown_fields, string_field, table_argument, vector_field,
};
use super::{
    ActiveCall, method_argument, method_arguments, object_alive, vector_table, with_active_call,
};
use crate::transaction::{SplineParameter, SplinePointEdit};
use engine_scene::{MAX_SPLINE_POINTS, ObjectHandle, SplineComponent, SplineKind, SplinePoint};
use mlua::{Error as LuaError, Lua, MultiValue, Table, Value};

pub(super) fn add_methods(
    lua: &Lua,
    object: &Table,
    handle: ObjectHandle,
    active_call: &ActiveCall,
) -> mlua::Result<()> {
    let active = active_call.clone();
    object.set(
        "get_spline",
        lua.create_function(move |lua, _arguments: MultiValue| {
            if !object_alive(&active, handle)? {
                return Ok(None);
            }
            with_active_call(&active, |transaction| {
                transaction
                    .spline(handle)
                    .map(|spline| spline_table(lua, spline))
                    .transpose()
            })
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "set_spline",
        lua.create_function(move |_, arguments: MultiValue| {
            let spline = spline_from_table(&table_argument(arguments, "object.set_spline")?)?;
            if !object_alive(&active, handle)? {
                return Ok(false);
            }
            with_active_call(&active, |transaction| {
                transaction
                    .stage_spline(handle, Some(spline))
                    .map_err(LuaError::runtime)?;
                Ok(true)
            })
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "remove_spline",
        lua.create_function(move |_, _arguments: MultiValue| {
            if !object_alive(&active, handle)? {
                return Ok(false);
            }
            with_active_call(&active, |transaction| {
                transaction
                    .stage_spline(handle, None)
                    .map_err(LuaError::runtime)?;
                Ok(true)
            })
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "spline_insert_point",
        lua.create_function(move |lua, arguments: MultiValue| {
            let mut arguments = method_arguments(lua, arguments, handle)?.into_iter();
            let point = point_argument(arguments.next(), "object.spline_insert_point")?;
            let index = match arguments.next() {
                None | Some(Value::Nil) => None,
                index => Some(index_argument(index, "object.spline_insert_point")?),
            };
            edit_point(&active, handle, |count| {
                SplinePointEdit::Insert(index.unwrap_or(count), point)
            })
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "spline_set_point",
        lua.create_function(move |lua, arguments: MultiValue| {
            let mut arguments = method_arguments(lua, arguments, handle)?.into_iter();
            let index = index_argument(arguments.next(), "object.spline_set_point")?;
            let point = point_argument(arguments.next(), "object.spline_set_point")?;
            edit_point(&active, handle, |_| SplinePointEdit::Set(index, point))
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "spline_remove_point",
        lua.create_function(move |lua, arguments: MultiValue| {
            let mut arguments = method_arguments(lua, arguments, handle)?.into_iter();
            let index = index_argument(arguments.next(), "object.spline_remove_point")?;
            edit_point(&active, handle, |_| SplinePointEdit::Remove(index))
        })?,
    )?;

    let active = active_call.clone();
    object.set(
        "spline_length",
        lua.create_function(move |_, _arguments: MultiValue| {
            if !object_alive(&active, handle)? {
                return Ok(None);
            }
            with_active_call(&active, |transaction| {
                let length = transaction
                    .spline_length(handle)
                    .map_err(LuaError::runtime)?;
                Ok(length.map(f64::from))
            })
        })?,
    )?;

    for (name, parameter) in [
        (
            "spline_sample",
            SplineParameter::T as fn(f32) -> SplineParameter,
        ),
        ("spline_sample_distance", SplineParameter::Distance),
        ("spline_sample64", SplineParameter::T),
        ("spline_sample_distance64", SplineParameter::Distance),
    ] {
        let active = active_call.clone();
        object.set(
            name,
            lua.create_function(move |lua, arguments: MultiValue| {
                let value = match method_argument(arguments, name)? {
                    Value::Integer(value) => value as f32,
                    Value::Number(value) => value as f32,
                    _ => {
                        return Err(LuaError::runtime(format!("object.{name} expects a number")));
                    }
                };
                if !object_alive(&active, handle)? {
                    return Ok(None);
                }
                if name.ends_with("64") {
                    let sample = with_active_call(&active, |tx| {
                        tx.sample_spline64(handle, parameter(value))
                            .map_err(LuaError::runtime)
                    })?;
                    return sample
                        .map(|s| {
                            sample_table(lua, s.position.to_array(), s.tangent, s.t, s.distance)
                        })
                        .transpose();
                }
                let sample = with_active_call(&active, |transaction| {
                    transaction
                        .sample_spline(handle, parameter(value))
                        .map_err(LuaError::runtime)
                })?;
                sample
                    .map(|s| sample_table(lua, s.position.to_array(), s.tangent, s.t, s.distance))
                    .transpose()
            })?,
        )?;
    }
    Ok(())
}

fn edit_point(
    active_call: &ActiveCall,
    handle: ObjectHandle,
    edit: impl FnOnce(usize) -> SplinePointEdit,
) -> mlua::Result<bool> {
    if !object_alive(active_call, handle)? {
        return Ok(false);
    }
    with_active_call(active_call, |transaction| {
        let count = transaction
            .spline(handle)
            .map_or(0, |spline| spline.points.len());
        transaction
            .stage_spline_point(handle, edit(count))
            .map_err(LuaError::runtime)?;
        Ok(true)
    })
}

/// Индекс Lua с единицы, переведённый в индекс с нуля.
fn index_argument(value: Option<Value>, name: &str) -> mlua::Result<usize> {
    let index = match value {
        Some(Value::Integer(index)) => Some(index),
        Some(Value::Number(index)) if index.fract() == 0.0 => Some(index as i64),
        _ => None,
    };
    index
        .and_then(|index| usize::try_from(index).ok()?.checked_sub(1))
        .ok_or_else(|| LuaError::runtime(format!("{name} expects an integer index from 1")))
}

fn point_argument(value: Option<Value>, name: &str) -> mlua::Result<SplinePoint> {
    match value {
        Some(Value::Table(table)) => point_from_table(&table),
        _ => Err(LuaError::runtime(format!("{name} expects a point table"))),
    }
}

fn point_from_table(table: &Table) -> mlua::Result<SplinePoint> {
    reject_unknown_fields(
        table,
        &["position", "in_tangent", "out_tangent"],
        "spline point",
    )?;
    Ok(SplinePoint {
        position: vector_field(table, "position")?
            .ok_or_else(|| LuaError::runtime("spline point needs a position"))?,
        in_tangent: vector_field(table, "in_tangent")?.unwrap_or_default(),
        out_tangent: vector_field(table, "out_tangent")?.unwrap_or_default(),
    })
}

/// Полное описание сплайна: пропущенные поля получают значения по умолчанию.
fn spline_from_table(table: &Table) -> mlua::Result<SplineComponent> {
    reject_unknown_fields(table, &["kind", "closed", "points"], "spline")?;
    let mut spline = SplineComponent::default();
    if let Some(kind) = string_field(table, "kind")? {
        spline.kind = SplineKind::parse(&kind).ok_or_else(|| {
            LuaError::runtime("spline kind must be linear, catmull_rom or bezier")
        })?;
    }
    spline.closed = bool_field(table, "closed")?.unwrap_or(false);
    let points = match table.get::<Value>("points")? {
        Value::Nil => return Ok(spline),
        Value::Table(points) => points,
        _ => return Err(LuaError::runtime("spline points must be a list")),
    };
    let count = points.raw_len();
    if count > MAX_SPLINE_POINTS {
        return Err(LuaError::runtime(format!(
            "spline cannot have more than {MAX_SPLINE_POINTS} points"
        )));
    }
    for index in 1..=count {
        let Value::Table(point) = points.get::<Value>(index)? else {
            return Err(LuaError::runtime(format!(
                "spline points[{index}] must be a point table"
            )));
        };
        spline.points.push(
            point_from_table(&point)
                .map_err(|error| LuaError::runtime(format!("spline points[{index}]: {error}")))?,
        );
    }
    Ok(spline)
}

fn spline_table(lua: &Lua, spline: &SplineComponent) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("kind", spline.kind.name())?;
    table.set("closed", spline.closed)?;
    let points = lua.create_table_with_capacity(spline.points.len(), 0)?;
    for point in &spline.points {
        let value = lua.create_table()?;
        value.set("position", vector_table(lua, point.position)?)?;
        value.set("in_tangent", vector_table(lua, point.in_tangent)?)?;
        value.set("out_tangent", vector_table(lua, point.out_tangent)?)?;
        points.push(value)?;
    }
    table.set("points", points)?;
    Ok(table)
}

fn sample_table<T: Copy + Into<f64>>(
    lua: &Lua,
    position: [T; 3],
    tangent: glam::Vec3,
    t: f32,
    distance: f32,
) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("position", vector_table(lua, position)?)?;
    table.set("tangent", vector_table(lua, tangent.to_array())?)?;
    table.set("t", f64::from(t))?;
    table.set("distance", f64::from(distance))?;
    Ok(table)
}
