# Vector and quaternion math

Compute directions and rotations with immutable userdata.

## Reference

`rve.vec3(x,y,z) → vec3` takes finite single-precision numbers. Read `v.x`, `v.y`, `v.z`. Operators `v+w`, `v-w`, `-v`, `v*n`, `n*v` return vectors. `v:dot(w) → number`, `v:cross(w) → vec3`, `v:normalize() → vec3` (zero stays zero), `v:lerp(w,t) → vec3` interpolate or combine vectors.

`rve.quat(euler) → quat` takes a vec3 in degrees. `rve.quat_to_euler(q) → vec3` returns degrees. `rve.look_rotation(forward,up) → quat` takes two vec3 directions. Read `q.x`, `q.y`, `q.z`, `q.w`. `q*r` composes quaternions, `q*v` rotates a vector. `q:dot(r) → number`, `q:normalize() → quat`, `q:lerp(r,t) → quat`, `q:slerp(r,t) → quat` support normalized linear and spherical interpolation. Use finite `t` from 0 to 1 for interpolation. Wrong userdata or unsupported operands raise errors. Copy fields to an ordinary vector table for transform writes.

## Examples

Save as `Assets/scripts/math1.lua` and attach [as a lite script](lifecycle.md). Compute a perpendicular.

```lua
local S = {}
function S:on_start()
  local v = rve.vec3(1,0,0):cross(rve.vec3(0,1,0))
  rve.log(v.z)
end
return S
```

Save as `Assets/scripts/math2.lua` and attach [as a lite script](lifecycle.md). Turn toward positive X.

```lua
local S = {}
function S:on_start()
  local q = rve.look_rotation(rve.vec3(1,0,0), rve.vec3(0,1,0))
  local a = rve.quat_to_euler(q)
  self.transform.rotation = {x=a.x,y=a.y,z=a.z}
end
return S
```

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
