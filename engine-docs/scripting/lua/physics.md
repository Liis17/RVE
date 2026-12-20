# Physics

Move bodies and character controllers, inspect overlaps and cast shapes.

## Reference

Getters return tables or nil. Component setters return success and take partial tables. Invalid shapes, dimensions, component combinations or missing simulation support can raise errors.

- `object:get_collider()`, `object:set_collider(fields)` use `shape` (box, sphere, capsule, read-only convex_mesh or triangle_mesh), vectors `size`, `offset`, numbers `radius`, `height`, boolean `trigger`. `object:set_collider_enabled(boolean) → boolean`, `object:is_collider_enabled() → boolean?`, `object:get_overlaps() → object[]` control participation and read contacts.
- `object:get_rigid_body()`, `object:set_rigid_body(fields)` use `kind` (static, kinematic, dynamic), `mass`, `linear_damping`, `angular_damping`, `gravity_scale`, boolean `lock_rotation`. `object:get_velocity() → vector?`, `object:set_velocity(vector)`, `object:add_impulse(vector)`, `object:add_force(vector)` read velocity or return success applying motion.
- `object:get_controller()`, `object:set_controller(fields)` use `radius`, `height`, `step_height`, `max_slope_deg`, `snap_distance`, `skin`, `push_strength`, `jump_height`, `gravity_scale` and boolean `use_gravity`. `object:move(displacement)`, `object:simple_move(velocity)` take vectors and return a table with `grounded`, `collided` flags or nil. `object:is_grounded() → boolean`, `object:jump() → boolean`, `object:vertical_velocity() → number` query or request a jump.

### Queries

`rve.physics.raycast(origin,direction,max_distance,options?) → hit?` uses vectors, a nonzero direction and nonnegative distance. Options default to `include_triggers=false` and no `ignore` (one object with ID). A hit contains `object`, `point`, `normal` and numeric `distance`. `rve.physics.raycast_all(origin,direction,max_distance,options?) → hit[]` and the following queries accept a 32-bit unsigned `layer_mask` (default all), boolean `include_triggers` (false), `ignore` (object or array) and nonnegative cast `skin` (default 0.02).

- `rve.physics.overlap_sphere(center,radius,options?)`, `rve.physics.overlap_box(center,size,options?)`, `rve.physics.overlap_capsule(center,radius,height,options?)` return object arrays.
- `rve.physics.sphere_cast(center,radius,displacement,options?)`, `rve.physics.box_cast(center,size,displacement,options?)`, `rve.physics.capsule_cast(center,radius,height,displacement,options?)` return a hit or nil. Center, full box size and displacement are vectors. Radius and height are positive numbers.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
