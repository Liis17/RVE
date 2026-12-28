# Splines

Read and edit the spline of an object and find places along it.

## Concepts

See [splines](../../scenes/splines.md) for kinds, `t`, distance and limits. Points are local to the object. Queries return world positions and metres. The same calls work on a dedicated server.

Point indices start at 1. A point is a table with `position` and optional `in_tangent` and `out_tangent`. Edits are visible to later calls in the same callback. A query uses the object's current transform, including changes from callbacks that already finished.

An error in the callback discards its spline edits together with its other changes. Wrong types, unknown fields, nonfinite numbers and indices outside the list raise an error. An object that no longer exists, or was spawned in the same callback, gives false or nil.

## Precise samples

`object:spline_sample64(t)` and `object:spline_sample_distance64(distance)` return the usual sample table with a precise XYZ `position`, or `nil` for an empty curve. Sampling uses pending curve edits and the committed world transform, including parent rotation and scale. The absolute point is in metres. Control points, tangent, length, distance and parameter retain single precision.

## Reference

### `object:get_spline`

`object:get_spline()`

No parameters.

Returns a table with `kind`, `closed` and the list `points`, or nil without a spline. It is a copy. Pass it to `set_spline` to apply changes.

### `object:set_spline`

`object:set_spline(spline)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `spline.kind` | string | `"catmull_rom"` | `"linear"`, `"catmull_rom"`, `"bezier"` |
| `spline.closed` | boolean | false | true joins the ends |
| `spline.points` | list | empty | Up to 1024 points |

Replaces the whole spline or creates it. Omitted fields take the defaults, not the current values. Returns true.

### `object:remove_spline`

`object:remove_spline()`

No parameters.

Removes the spline. Returns true, also when there was none.

### `object:spline_insert_point`

`object:spline_insert_point(point, index)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `point` | table | required | Point with a `position` |
| `index` | integer | after the last point | 1 to the point count + 1 |

Inserts before `index`. Returns true. An object without a spline raises an error.

### `object:spline_set_point`

`object:spline_set_point(index, point)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `index` | integer | required | 1 to the point count |
| `point` | table | required | Point with a `position` |

Replaces the point. Omitted handles become zero. Returns true.

### `object:spline_remove_point`

`object:spline_remove_point(index)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `index` | integer | required | 1 to the point count |

Returns true.

### `object:spline_length`

`object:spline_length()`

No parameters.

Returns the world length in metres, or nil without a spline or points.

### `object:spline_sample`

`object:spline_sample(t)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `t` | number | required | Finite. 0–1, clamped or wrapped |

Returns a table, or nil without a spline or points:

| Field | Meaning |
|---|---|
| `position` | World position |
| `tangent` | Unit world direction, zero when there is none |
| `t` | Parameter after clamping or wrapping |
| `distance` | Metres from the first point |

### `object:spline_sample_distance`

`object:spline_sample_distance(distance)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `distance` | number | required | Finite metres, clamped or wrapped |

Returns the same table as `spline_sample`.

## Examples

### Move along a spline

Save as `Assets/scripts/follow.lua` and attach it to a cube in a scene with the object `loop` from the [scene example](../../scenes/splines.md#closed-bézier-loop). The cube runs around the loop at two metres per second and turns its +Z side forward.

```lua
local Follow = {}

function Follow:on_start()
  self.distance = 0
end

function Follow:on_update(dt)
  local path = rve.find("loop")
  if not path then return end
  self.distance = self.distance + 2 * dt
  local sample = path:spline_sample_distance(self.distance)
  if not sample then return end
  self.distance = sample.distance
  self.object:set_world_position(sample.position)
  local forward = rve.vec3(sample.tangent.x, sample.tangent.y, sample.tangent.z)
  local angles = rve.quat_to_euler(rve.look_rotation(forward, rve.vec3(0, 1, 0)))
  self.object:set_world_rotation({ x = angles.x, y = angles.y, z = angles.z })
end

return Follow
```

### Build a route at run time

```lua
local Route = {}

function Route:on_start()
  self.object:set_spline({
    kind = "linear",
    points = {
      { position = { x = 0, y = 0, z = 0 } },
      { position = { x = 4, y = 0, z = 0 } },
    },
  })
  self.object:spline_insert_point({ position = { x = 4, y = 0, z = 3 } })
  rve.log("Route length: " .. self.object:spline_length())
end

return Route
```

The same calls in [Rust](../rust/splines.md).

## Pitfalls

- `spline_sample` moves at an uneven speed when `t` grows evenly. Use the distance for constant speed.
- `get_spline` copies all points. Do not call it every frame only to read a position.
- A distance query measures the whole curve. Many objects on splines with hundreds of points cost noticeable time.

## See also

[Splines in scenes](../../scenes/splines.md) · [World and objects](world-and-objects.md) · [Math](math.md)
