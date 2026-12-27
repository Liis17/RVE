# World and objects

Find objects, edit hierarchy and transforms, and request scene transitions.

## Concepts

Object tables have a string `name` and optional string `id`. Keep the original table. Copying its fields loses identity. Transform fields `position`, `rotation` (Euler degrees) and `scale` are local. Assign whole `{x=0,y=0,z=0}` vectors after editing. World queries include the parent transform.

## Precise positions in metres

Use `object:get_local_position64()` and `object:get_world_position64()` for XYZ tables of Lua numbers. They return `nil` when the precise position is unavailable. `object:set_local_position64(point)` and `object:set_world_position64(point)` return a boolean. Non-finite coordinates and values outside the world range raise an error before staging. Static objects reject motion. A pending object has no readable pose. The translation in `object:world_matrix()` remains single precision. Use `get_world_position64` to measure small movements far from the origin.

```lua
local p = self.object:get_world_position64()
if p then
    p.x = p.x + 0.01
    assert(self.object:set_world_position64(p))
end
```

Local getters see earlier local writes in this call. World getters read committed transforms, including the current parent chain. The engine commits all local poses first, then applies hierarchy and world edits in request order. A world write therefore wins over a local write even when the local call came later. A failed conversion through a singular parent rolls back the whole callback, including queued spawns and physics commands. A valid local offset can still be stored when the absolute position cannot be computed.

Legacy transform writes preserve each axis that matches the pending local float value bit for bit. Legacy world writes first compare each axis with the matrix translation shown when the request was staged. A match restores that committed precise axis, even after a parent moved or a precise world write was queued. Otherwise a match with the current matrix translation keeps the current precise axis. A different float explicitly replaces it. An exact setter always replaces all three axes.

## Reference

### Component keys

Unknown keys return false. Use `script:<path>` or `transform`, `camera`, `mesh_renderer`, `lod_group`, `directional_light`, `point_light`, `spot_light`, `environment`, `collider`, `rigid_body`, `character_controller`, `audio_source`, `animator`, `particle_emitter`, `volumetric_fog`, `network_identity`, `network_transform`, `ui_canvas`, `audio_zone`, `acoustic_shape`, `acoustic_probes`, `joint`, `spline`, `spline_mesh`, `trail_renderer`.

### Spawn overrides

| Field | Type | Default | Meaning and limits |
|---|---|---|---|
| `position64` | XYZ table | prefab | Precise local root position in metres, including under a parent. Supplying `position` as well raises an error. |
| position, rotation, scale | vector tables | prefab | Finite local coordinates, Euler degrees and scale |
| velocity | vector table | no override | Initial velocity for a dynamic body |
| name, id | strings | no override | Root name and unique ID |
| parent | object or ID | no override | Existing parent |

### `rve.find`

`rve.find(id)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `id` | string | required | UTF-8 |

Returns one object matching the id or nil if absent. Requires an active callback.

### `rve.find_by_name`

`rve.find_by_name(name)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | UTF-8 |

Returns one object matching the name or nil if absent. Requires an active callback.

### `rve.find_with_tag`

`rve.find_with_tag(tag)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `tag` | string | required | UTF-8 |

Returns one object matching the tag or nil if absent. Requires an active callback.

### `rve.find_all`

`rve.find_all(name)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | UTF-8 |

Returns an array of all objects matching the name, empty if none match. Requires an active callback.

### `rve.find_all_with_tag`

`rve.find_all_with_tag(tag)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `tag` | string | required | UTF-8 |

Returns an array of all objects matching the tag, empty if none match. Requires an active callback.

### `rve.active_camera`

`rve.active_camera()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the selected camera object or nil. Requires an active callback.

### `object:is_alive`

`object:is_alive()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns true if the object is live. Returns false otherwise, including for unavailable state.

### `object:is_pending`

`object:is_pending()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns true if creation is pending. Returns false otherwise, including for unavailable state.

### `object:is_active`

`object:is_active()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns true if the local active flag is set. Returns false otherwise, including for unavailable state.

### `object:active_in_hierarchy`

`object:active_in_hierarchy()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns true if the object and its ancestors are active. Returns false otherwise, including for unavailable state.

### `object:keep_on_load`

`object:keep_on_load()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns true if the object is marked to survive scene replacement. Returns false otherwise, including for unavailable state.

### `object:has_component`

`object:has_component(name)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | component key |

Returns true if the component exists. Returns false otherwise, including for unavailable state.

### `object:parent`

`object:parent()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the parent object or nil for a root. Unavailable state gives nil.

### `object:children`

`object:children()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns an array of direct child objects. An empty result is an empty array.

### `object:components`

`object:components()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns an array of component keys. An empty result is an empty array.

### `object:tag`

`object:tag()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the tag string. Unavailable state gives nil.

### `object:layer`

`object:layer()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the layer index (0–31). Unavailable state gives nil.

### `object:get_transform`

`object:get_transform()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a local Transform userdata snapshot. Unavailable state gives nil.

### `object:world_matrix`

`object:world_matrix()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a 16-number phase snapshot with single-precision translation at indices 13–15. For precise translation use [`object:get_world_position64()`](#precise-positions-in-metres). Unavailable state gives nil.

### `object:get_world_position`

`object:get_world_position()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a world position table. Unavailable state gives nil.

### `object:get_world_rotation`

`object:get_world_rotation()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a world Euler angle table in degrees. Unavailable state gives nil.

### `object:set_active`

`object:set_active(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `enabled` | boolean | required | true or false |

Changes local activity. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_keep_on_load`

`object:set_keep_on_load(keep)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `keep` | boolean | required | true or false |

Changes scene persistence. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_tag`

`object:set_tag(tag)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `tag` | string | required | 0–64 ASCII letters, digits, hyphens or underscores |

Sets classification. Empty text clears it. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_layer`

`object:set_layer(index)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `index` | integer | required | 0–31 |

Changes the layer. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_parent`

`object:set_parent(parent, keep_world)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `parent` | object | nil | live object or nil |
| `keep_world` | boolean | true | true or false |

Reparents or detaches with nil, preserving world pose by default. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_transform`

`object:set_transform(value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `value` | userdata | required | from get transform |

Copies a local transform. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_world_position`

`object:set_world_position(position)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `position` | table | required | finite x,y,z |

Moves in world coordinates. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `object:set_world_rotation`

`object:set_world_rotation(rotation)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `rotation` | table | required | finite x,y,z in degrees |

Rotates in world coordinates. Returns true if staged. Rejected edits give false. Malformed arguments raise errors.

### `rve.prefabs.load`

`rve.prefabs.load(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | project prefab path |

Requests a heavy prefab load and returns nothing. Invalid paths or read-only calls raise errors.

### `rve.prefabs.unload`

`rve.prefabs.unload(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | project prefab path |

Requests a heavy prefab unload and returns nothing. Invalid paths or read-only calls raise errors.

### `rve.prefabs.state`

`rve.prefabs.state(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | project prefab path |

Returns `resident`, `unloaded`, `loading`, `loaded`, `unloading` or `failed`. Unknown prefabs give nil.

### `rve.spawn`

`rve.spawn(path, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | project prefab path |
| `options` | table | nil | spawn overrides |

Returns a pending prefab root. Invalid requests and missing parents raise errors.

### `rve.destroy`

`rve.destroy(target, delay)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `target` | object-or-string | required | object or ID |
| `delay` | number | 0 | finite nonnegative seconds |

Returns true if destruction was accepted. Zero requests destruction without a delay. Unknown targets give false. Invalid delays raise errors.

### `object:destroy`

`object:destroy(delay)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `delay` | number | 0 | finite nonnegative seconds |

Returns true if destruction was accepted. Zero requests destruction without a delay. Unknown targets give false. Invalid delays raise errors.

### `rve.scene.current`

`rve.scene.current()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the current scene identifier as a string. Requires an active callback.

### `rve.scene.load`

`rve.scene.load(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | project scene path |

Requests scene replacement and returns nothing. Unavailable scenes or calls outside permitted updates raise errors.

### `rve.app.quit`

`rve.app.quit()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Requests orderly exit after a successful callback. Returns nothing. Calls outside writable lifecycle callbacks raise errors.

### `rve.scene.wind` and `rve.scene.set_wind`

`rve.scene.wind() -> {direction, strength, gust_strength, gust_frequency}`

`rve.scene.set_wind(patch) -> nil`

Read the current scene wind or update only supplied fields. Reads include earlier writes in the same callback. Both require an active callback; writes require a writable callback. Available on the dedicated server without a renderer.

| Field | Type | Default | Allowed values |
|---|---|---|---|
| `direction` | number | 0 | finite degrees clockwise from +Z; normalized to [0, 360) |
| `strength` | number | 0 | finite 0–50 metres per second |
| `gust_strength` | number | 0 | finite 0–1 |
| `gust_frequency` | number | 0.5 | finite 0–4 Hz |

The initial values come from the scene's wind section; absent fields use these defaults. Unknown keys, nonnumeric values, nonfinite numbers and out-of-range values raise Lua errors without changing wind. An empty patch does nothing, including during read-only script creation; it does not check write permissions. Writes commit with the callback; a failed callback discards them.

## Examples

Save as `Assets/scripts/world-and-objects1.lua` and attach [as a lite script](lifecycle.md). Inspect the owner.

```lua
local S = {}
function S:on_start()
  rve.log(self.object.name, #self.object:children())
end
return S
```

Save as `Assets/scripts/world-and-objects2.lua` and attach [as a lite script](lifecycle.md). Follow a scene object with ID target.

```lua
local S = {}
function S:on_late_update(dt)
  local target = rve.find("target")
  local p = target and target:get_world_position()
  if p then
    p.y = p.y + 2
    self.object:set_world_position(p)
  end
end
return S
```

Save as `Assets/scripts/world-and-objects3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Attach to a movable object. Give a separate object the ID `target`. Send `next` only with `levels/next.rvescene` in the project, or `exit` to quit.

```lua
local S = {}
function S:on_start()
  local o = self.object
  print(rve.scene.current(),o:is_alive(),o:is_pending(),o.name,o.id)
  print(o:is_active(),o:active_in_hierarchy(),o:keep_on_load())
  print(o:tag(),o:layer(),o:parent(),rve.active_camera())
  print(#rve.find_all(o.name),rve.find_by_name(o.name))
  print(rve.find_with_tag("unit"),#rve.find_all_with_tag("unit"))
  for _,key in ipairs(o:components()) do print(key,o:has_component(key)) end
  o:set_tag("unit")
  o:set_layer(1)
  o:set_active(true)
  o:set_keep_on_load(false)
  local t = o:get_transform()
  if t then
    t.scale = {x=1,y=1,z=1}
    o:set_transform(t)
  end
end
function S:on_message(sender,name,value)
  self.action = name
end
function S:on_update(dt)
  local action = self.action
  self.action = nil
  if action == "next" then rve.scene.load("levels/next.rvescene")
  elseif action == "exit" then rve.app.quit()
  elseif action == "detach" then self.object:set_parent(nil,true)
  elseif action == "align" then
    local target = rve.find("target")
    local angles = target and target:get_world_rotation()
    local matrix = target and target:world_matrix()
    if matrix and angles then
      print(matrix[13])
      self.object:set_world_rotation(angles)
    end
  end
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(o) = ctx.find("target") { ctx.log_info(o.is_alive(ctx).to_string()); }
    }
}
```

Attach this separate script once with a heavy prefab at `Assets/prefabs/bullet.rveprefab`. It creates two temporary objects after loading succeeds.

```lua
local S = {}
local path = "prefabs/bullet.rveprefab"
function S:on_update(dt)
  if not self.requested then
    rve.prefabs.load(path)
    self.requested = true
  elseif not self.done and rve.prefabs.state(path) == "loaded" then
    self.done = true
    rve.spawn(path,{id="shot_a"})
    rve.spawn(path,{id="shot_b"})
    rve.prefabs.unload(path)
  elseif self.done then
    local a = rve.find("shot_a")
    if a then
      a:destroy(1)
      rve.destroy("shot_b",2)
      self.script:set_enabled(false)
    end
  end
end
return S
```

### Minimal wind update

Save as `Assets/scripts/wind.lua` and attach as a lite script to a scene object.

```lua
local Script = {}
function Script:on_start()
  rve.scene.set_wind({strength = 3})
  print(rve.scene.wind().strength)
end
return Script
```

### Timed gust changes

Save as `Assets/scripts/gusts.lua` and attach as a lite script to a scene object.

```lua
local Script = {}
function Script:on_start()
  local strong = false
  self.timer = rve.timer.every(5, function()
    strong = not strong
    rve.scene.set_wind({strength = strong and 12 or 3,
      gust_strength = strong and 0.8 or 0.2, gust_frequency = 0.5})
  end)
end
function Script:on_destroy()
  if self.timer then rve.timer.cancel(self.timer) end
end
return Script
```

## Pitfalls

Scene wind edits are runtime-only: they are not saved to a file or synchronized over the network. Scene replacement resets wind to the incoming scene values, even for persistent script objects.

A successful staging result cannot guarantee a valid hierarchy. Cycles invalidate edits. Check pending status before accessing spawned components. Static objects can reject pose changes.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
