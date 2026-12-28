# Ribbons and trails

Change the ribbon of a spline and draw trails from scripts.

## Concepts

See [ribbons and trails](../../scenes/ribbons.md) for the components and their limits. Scripts change the settings listed below. The material, source and distances come from the scene. The component must already be on the object: a script cannot add or remove it.

Settings are visible to later calls in the same callback. Points and commands are applied in the order of the calls when the callback ends, after the settings. An error discards all of them together with the other changes of the callback. Up to 256 trail commands fit in one callback.

Wrong types, unknown fields, nonfinite numbers, values outside the limits and a missing component raise an error. An object that no longer exists gives false or nil. The calls work on a dedicated server, where nothing is drawn.

A color is a table with all four fields `r`, `g`, `b` and `a`.

## Precise trail points

Use `object:trail_add_point64(position, normal)` with an XYZ table in metres and a single-precision normal. This uses the same active-object and `points` source requirements as the original method.

## Reference

### `object:get_spline_mesh`

`object:get_spline_mesh()`

No parameters.

Returns a table with `visible`, `width` and `color`, or nil without the component.

### `object:set_spline_mesh`

`object:set_spline_mesh(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `fields.visible` | boolean | current | true draws the ribbon |
| `fields.width` | number | current | Above 0, metres |
| `fields.color` | table | current | RGB nonnegative, alpha 0–1 |

Changes only the passed fields. Returns true.

### `object:get_trail`

`object:get_trail()`

No parameters.

Returns a table with `emitting`, `width`, `lifetime`, `fade_time` and `color`, or nil without the component.

### `object:set_trail`

`object:set_trail(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `fields.emitting` | boolean | current | false ends the section |
| `fields.width` | number | current | Above 0, metres |
| `fields.lifetime` | number | current | Above 0, seconds |
| `fields.fade_time` | number | current | 0 to `lifetime`, seconds |
| `fields.color` | table | current | RGB nonnegative, alpha 0–1 |

Changes only the passed fields and keeps the points. Returns true.

### `object:trail_add_point`

`object:trail_add_point(position, normal)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `position` | vector | required | Finite world position |
| `normal` | vector | required | Finite, nonzero surface normal |

Adds a contact point to a trail with the `points` source. The object must be active. Returns true. A trail that does not emit ignores the point.

### `object:trail_break`

`object:trail_break()`

No parameters.

Ends the section. The next point starts a new one without a bridge. Returns true.

### `object:trail_clear`

`object:trail_clear()`

No parameters.

Removes all points at once. Returns true.

## Examples

### Cut a groove in the ground

Save as `Assets/scripts/groove.lua` and attach it to the `sword` object of the [scene example](../../scenes/ribbons.md#sword-with-a-groove-and-an-arc). The script follows the tip and casts a short ray down every 5 centimetres, so a fast motion also follows the relief.

```lua
local Groove = {}
local STEP, MAX_RAYS, REACH = 0.05, 32, 0.15

function Groove:on_update()
  local groove, tip = rve.find("groove"), rve.find("sword_tip")
  if not groove or not tip then return end
  local to = tip:get_world_position()
  local from = self.previous or to
  self.previous = to
  local dx, dy, dz = to.x - from.x, to.y - from.y, to.z - from.z
  local length = math.sqrt(dx * dx + dy * dy + dz * dz)
  local rays = math.min(MAX_RAYS, math.max(1, math.ceil(length / STEP)))
  for i = 1, rays do
    local k = i / rays
    local origin = { x = from.x + dx * k, y = from.y + dy * k + REACH, z = from.z + dz * k }
    local hit = rve.physics.raycast(origin, { x = 0, y = -1, z = 0 }, 2 * REACH)
    if hit then
      groove:trail_add_point(hit.point, hit.normal)
    else
      groove:trail_break()
    end
  end
end

return Groove
```

### Show the arc only during a swing

```lua
local Swing = {}

function Swing:on_start()
  self.time = 0
end

function Swing:on_update(dt)
  self.time = (self.time + dt) % 1.5
  local swinging = self.time < 0.13
  if swinging ~= self.object:get_trail().emitting then
    self.object:set_trail({ emitting = swinging })
  end
  local angle = -120 * math.min(self.time / 0.13, 1)
  self.object:set_world_rotation({ x = 0, y = 0, z = 60 + angle })
end

return Swing
```

The same calls in [Rust](../rust/ribbons.md).

## Pitfalls

- Lowering `lifetime` below the current `fade_time` is an error. Pass both in one call.
- Without `trail_break` a lost contact is joined to the next one when they are closer than `break_distance`.
- A sword with a collider can be hit by its own rays. Pass `{ ignore = self.object }` as the last argument of `raycast`. Without a collider this option is an error.
- Keep the groove on its own object. Removing an object removes its trail at once.

## See also

[Ribbons in scenes](../../scenes/ribbons.md) · [Physics](physics.md) · [Splines](splines.md)
