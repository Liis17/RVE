# Physics

Move bodies and character controllers, inspect overlaps and cast shapes.

## Concepts

Use a collider for contact geometry, a rigid body for simulated motion and a character controller for direct movement. Supply finite vectors with x, y and z. Perform recurring motion in `on_fixed_update(dt)`.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/physics.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

Getters return tables or nil. Component setters return success and take partial tables. Invalid shapes, dimensions, component combinations or missing simulation support can raise errors.

- `object:get_collider()`, `object:set_collider(fields)` use `shape` (box, sphere, capsule, read-only convex_mesh or triangle_mesh), vectors `size`, `offset`, numbers `radius`, `height`, boolean `trigger`. `object:set_collider_enabled(boolean) → boolean`, `object:is_collider_enabled() → boolean?`, `object:get_overlaps() → object[]` control participation and read contacts.
- `object:get_rigid_body()`, `object:set_rigid_body(fields)` use `kind` (static, kinematic, dynamic), `ccd` (auto, off, on), `mass`, `linear_damping`, `angular_damping`, `gravity_scale`, boolean `lock_rotation`. `object:get_velocity() → vector?`, `object:set_velocity(vector)`, `object:add_impulse(vector)`, `object:add_force(vector)` read velocity or return success applying motion.
- `object:get_controller()`, `object:set_controller(fields)` use `radius`, `height`, `step_height`, `max_slope_deg`, `snap_distance`, `skin`, `push_strength`, `jump_height`, `gravity_scale` and boolean `use_gravity`. `object:move(displacement)`, `object:simple_move(velocity)` take vectors and return a table with `grounded`, `collided` flags or nil. `object:is_grounded() → boolean`, `object:jump() → boolean`, `object:vertical_velocity() → number` query or request a jump.
- `object:get_joint()`, `object:set_joint(joint)`, `object:remove_joint() → boolean` read, replace or remove the joint owned by the object. The table fields, their defaults and `on_joint_break` are listed in [Joints](../../physics/joints.md#joint-component).

### Queries

`rve.physics.raycast(origin,direction,max_distance,options?) → hit?` uses vectors, a nonzero direction and nonnegative distance. Options default to `include_triggers=false` and no `ignore` (one object with ID). A hit contains `object`, `point`, `normal` and numeric `distance`. `rve.physics.raycast_all(origin,direction,max_distance,options?) → hit[]` and the following queries accept a 32-bit unsigned `layer_mask` (default all), boolean `include_triggers` (false), `ignore` (object or array) and nonnegative cast `skin` (default 0.02).

- `rve.physics.overlap_sphere(center,radius,options?)`, `rve.physics.overlap_box(center,size,options?)`, `rve.physics.overlap_capsule(center,radius,height,options?)` return object arrays.
- `rve.physics.sphere_cast(center,radius,displacement,options?)`, `rve.physics.box_cast(center,size,displacement,options?)`, `rve.physics.capsule_cast(center,radius,height,displacement,options?)` return a hit or nil. Center, full box size and displacement are vectors. Radius must be positive. Query capsule height is the nonnegative length of the cylinder between the rounded ends. Zero gives a sphere.

| Field group | Type | Default on patch | Meaning and limits |
|---|---|---|---|
| Collider size, offset | vector | Current | Full positive box dimensions and local center offset |
| Collider radius, height | number | Current | Radius and capsule cylinder height |
| Collider trigger | boolean | Current | Report overlap as a trigger |
| Body mass | number | Current | Positive body mass |
| Body linear_damping, angular_damping | number | Current | Linear and angular damping |
| Body lock_rotation | boolean | Current | Restrict rotation |
| Controller radius, height | number | Current | Capsule dimensions |
| Controller step_height, snap_distance, skin | number | Current | Step limit, ground snapping and contact margin |
| Controller max_slope_deg | number | Current | Walkable slope angle in degrees |
| Controller push_strength, jump_height | number | Current | Push response and jump height |
| Controller use_gravity | boolean | Current | Enable gravity integration |
| Body or controller gravity_scale | number | Current | Gravity multiplier |

Velocity, force and impulse methods require a dynamic rigid body.

## Precise world queries

Use `rve.physics.raycast64` or `rve.physics.raycast_all64`. Supply the origin or center as an XYZ table in metres. Read the precise world point from `hit.point`.

The shape helpers are `overlap_sphere64`, `overlap_box64`, `overlap_capsule64`, `sphere_cast64`, `box_cast64` and `capsule_cast64`. They use the same options, trigger and layer filters, pending collider enable and disable overrides, hit ordering and limits as the original queries. Directions, normals, dimensions, displacement, velocity, force and joint parameters retain single precision.

`rve.physics.contact_point64()` returns an XYZ table or `nil`. The precise contact is available only during the current `on_collision_enter`, on either side of the collision. The existing contact argument keeps its single-precision fields.

## Reference

### object:get_collider

`self.object:get_collider()`

No parameters.

Returns collider geometry and trigger state. An unavailable component yields nil.

```lua
local S = {}
function S:on_start()
  local c = self.object:get_collider()
  if c then rve.log(c.shape,c.trigger,c.offset.x,c.size.x,c.radius) end
end
return S
```

### object:get_rigid_body

Read `self.object:get_rigid_body().ccd` on a body. Use `self.object:set_rigid_body({ccd="on"})` for a projectile. Other partial writes preserve the current mode. Unknown strings and non-string values are rejected.

`self.object:get_rigid_body()`

No parameters.

Returns rigid body settings. An unavailable component yields nil.

```lua
local S = {}
function S:on_start()
  local b = self.object:get_rigid_body()
  if b then rve.log(b.kind,b.mass,b.linear_damping,b.angular_damping,b.gravity_scale,b.lock_rotation) end
end
return S
```

### object:get_controller

`self.object:get_controller()`

No parameters.

Returns the controller settings. An unavailable component yields nil.

```lua
local S = {}
function S:on_start()
  local c = self.object:get_controller()
  if c then rve.log(c.height,c.step_height,c.max_slope_deg,c.snap_distance,c.skin,c.push_strength,c.jump_height,c.use_gravity) end
end
return S
```

### object:is_collider_enabled

`self.object:is_collider_enabled()`

No parameters.

Returns the participation flag or nil for a dead object. A missing collider binding can raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:is_collider_enabled())
end
return S
```

### object:set_collider

`self.object:set_collider(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after updating collision geometry. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_collider({shape="sphere",radius=0.75,trigger=true})
end
return S
```

### object:set_rigid_body

`self.object:set_rigid_body(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after updating body settings. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_rigid_body({kind="kinematic",mass=3})
end
return S
```

### object:get_joint

`self.object:get_joint()`

No parameters.

Returns the [joint settings](../../physics/joints.md#joint-component) or nil when the object owns no joint. `connected` is an object, or nil for the world.

```lua
local S = {}
function S:on_start()
  local joint = self.object:get_joint()
  if joint then rve.log(joint.kind, joint.connected and joint.connected.name) end
end
return S
```

### object:set_joint

`self.object:set_joint(joint)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| joint | table | Required | Complete joint. Omitted fields take component defaults |

Returns true after creating or replacing the joint, false when either object no longer exists. Unknown fields, invalid numbers and pairs without colliders or a dynamic body raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_joint({kind="hinge",axis={x=0,y=0,z=1},limits_deg={-45,45}})
end
return S
```

### object:remove_joint

`self.object:remove_joint()`

No parameters.

Removes the owned joint without a break event. Returns true, also without a joint, and false for a dead object.

```lua
local S = {}
function S:on_disable()
  self.object:remove_joint()
end
return S
```

### object:set_controller

`self.object:set_controller(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after patching controller settings. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_controller({jump_height=1.2,gravity_scale=1})
end
return S
```

### object:set_collider_enabled

`self.object:set_collider_enabled(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Returns true after changing collision participation. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_collider_enabled(false)
end
return S
```

### object:set_velocity

`self.object:set_velocity(velocity)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| velocity | vector | Required | Finite x, y, z |

Sets linear velocity and returns true. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_velocity({x=1,y=0,z=0})
end
return S
```

### object:add_impulse

`self.object:add_impulse(impulse)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| impulse | vector | Required | Finite x, y, z |

Applies an impulse to a dynamic body and returns true. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:add_impulse({x=0,y=2,z=0})
end
return S
```

### object:add_force

`self.object:add_force(force)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| force | vector | Required | Finite x, y, z |

Applies force to a dynamic body and returns true. Dead objects return false. Invalid settings or incompatible components raise errors.

```lua
local S = {}
function S:on_start()
  self.object:add_force({x=0,y=4,z=0})
end
return S
```

### object:get_velocity

`self.object:get_velocity()`

No parameters.

Returns the velocity vector or nil for a dead object. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  local v = self.object:get_velocity()
  if v then rve.log(v.y) end
end
return S
```

### object:get_overlaps

`self.object:get_overlaps()`

No parameters.

Returns overlapping objects as an array, empty for a dead object. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  for _,o in ipairs(self.object:get_overlaps()) do rve.log(o.name) end
end
return S
```

### object:move

`self.object:move(displacement)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| displacement | vector | Required | Finite x, y, z |

Moves directly and returns grounded and collided flags or nil for a dead object. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  local m = self.object:move({x=0.1,y=0,z=0})
  if m then rve.log(m.grounded,m.collided) end
end
return S
```

### object:simple_move

`self.object:simple_move(velocity)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| velocity | vector | Required | Finite x, y, z |

Moves by velocity and returns grounded and collided flags or nil for a dead object. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  local m = self.object:simple_move({x=1,y=0,z=0})
  if m then rve.log(m.grounded,m.collided) end
end
return S
```

### object:is_grounded

`self.object:is_grounded()`

No parameters.

Returns the ground contact flag, false for dead objects. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:is_grounded())
end
return S
```

### object:jump

`self.object:jump()`

No parameters.

Returns whether the jump was accepted. Airborne or dead objects return false. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  if self.object:is_grounded() then self.object:jump() end
end
return S
```

### object:vertical_velocity

`self.object:vertical_velocity()`

No parameters.

Returns vertical speed, zero for dead objects. A missing simulation or incompatible object can raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:vertical_velocity())
end
return S
```

### rve.physics.raycast

`rve.physics.raycast(origin, direction, max_distance, filter)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| origin | vector | Required | Finite x, y, z |
| direction | vector | Required | Finite, nonzero |
| max_distance | number | Required | Finite, ≥ 0 |
| filter | table | No triggers or exclusions | include_triggers and one ignore object |

Returns one hit or nil on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local h = rve.physics.raycast(p,{x=0,y=-1,z=0},2)
  if h then rve.log(h.point.y,h.normal.y) end
end
return S
```

### rve.physics.raycast_all

`rve.physics.raycast_all(origin, direction, max_distance, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| origin | vector | Required | Finite x, y, z |
| direction | vector | Required | Finite, nonzero |
| max_distance | number | Required | Finite, ≥ 0 |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Returns a hit array, empty on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local hits = rve.physics.raycast_all(p,{x=0,y=-1,z=0},5,{layer_mask=1})
  rve.log(#hits)
end
return S
```

### rve.physics.overlap_sphere

`rve.physics.overlap_sphere(center, radius, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| radius | number | Required | Positive finite radius |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Returns an array of objects overlapping the sphere, empty on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.overlap_sphere(p,0.5,{include_triggers=false})
  rve.log(#result)
end
return S
```

### rve.physics.sphere_cast

`rve.physics.sphere_cast(center, radius, displacement, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| radius | number | Required | Positive finite radius |
| displacement | vector | Required | Finite x, y, z |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Sweeps the sphere and returns a hit or nil on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.sphere_cast(p,0.5,{x=0,y=-2,z=0},{include_triggers=false})
  if result then rve.log(result.distance) end
end
return S
```

### rve.physics.overlap_box

`rve.physics.overlap_box(center, size, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| size | vector | Required | Positive full dimensions |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Returns an array of objects overlapping the box, empty on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.overlap_box(p,{x=1,y=1,z=1},{include_triggers=false})
  rve.log(#result)
end
return S
```

### rve.physics.box_cast

`rve.physics.box_cast(center, size, displacement, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| size | vector | Required | Positive full dimensions |
| displacement | vector | Required | Finite x, y, z |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Sweeps the box and returns a hit or nil on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.box_cast(p,{x=1,y=1,z=1},{x=0,y=-2,z=0},{include_triggers=false})
  if result then rve.log(result.distance) end
end
return S
```

### rve.physics.overlap_capsule

`rve.physics.overlap_capsule(center, radius, height, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| radius | number | Required | Positive finite radius |
| height | number | Required | Finite cylinder height ≥ 0, excluding end caps |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Returns an array of objects overlapping the capsule, empty on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.overlap_capsule(p,0.5,1.5,{include_triggers=false})
  rve.log(#result)
end
return S
```

### rve.physics.capsule_cast

`rve.physics.capsule_cast(center, radius, height, displacement, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| center | vector | Required | Finite x, y, z |
| radius | number | Required | Positive finite radius |
| height | number | Required | Finite cylinder height ≥ 0, excluding end caps |
| displacement | vector | Required | Finite x, y, z |
| options | table | All layers, no triggers or exclusions, cast skin 0.02 | Query fields above |

Sweeps the capsule and returns a hit or nil on a miss. Invalid dimensions, vectors or filters raise errors.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_world_position()
  local result = rve.physics.capsule_cast(p,0.5,1.5,{x=0,y=-2,z=0},{include_triggers=false})
  if result then rve.log(result.distance) end
end
return S
```

## Examples

Save as `Assets/scripts/physics1.lua` and attach [as a lite script](lifecycle.md). Attach to a character controller.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:is_grounded())
end
return S
```

Save as `Assets/scripts/physics2.lua` and attach [as a lite script](lifecycle.md). Check beneath an object with an ID.

```lua
local S = {}
function S:on_fixed_update(dt)
  local p = self.object:get_world_position()
  local hit = rve.physics.raycast(p,{x=0,y=-1,z=0},2,{ignore=self.object})
  if hit then self.floor = hit.object.name else self.floor = nil end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(p) = ctx.object().world_position(ctx) {
            match ctx.physics().raycast(p, [0.0, -1.0, 0.0], 10.0) {
                Ok(Some(_)) => ctx.log_info("Surface below"),
                Ok(None) => ctx.log_info("Clear"),
                Err(e) => ctx.log_warn(e.to_string()),
            }
        }
    }
}
```

## Pitfalls

A displacement already includes the distance to travel. Multiply a velocity by the fixed time step for `move`, and pass velocity directly to `simple_move`. Keep the single-ray ignore option separate from array filters.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
