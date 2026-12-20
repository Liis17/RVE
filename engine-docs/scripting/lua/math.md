# Vector and quaternion math

Compute directions and rotations with immutable userdata.

## Concepts

Vectors and quaternions are immutable. Read `x`, `y`, `z` and, for rotations, `w`. Use `v+w`, `v-w`, `-v`, `v*n`, `n*v`, `q*r` for composition and `q*v` for rotation. Unsupported operands raise errors. Interpolation starts at the receiver at `t=0` and reaches the target at `t=1`.

## Reference

### `rve.vec3`

`rve.vec3(x, y, z)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `x` | number | required | finite f32 |
| `y` | number | required | finite f32 |
| `z` | number | required | finite f32 |

Returns a vector with the supplied coordinates. Incorrect userdata or nonfinite scalar arguments raise an error.

### `rve.quat`

`rve.quat(euler)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `euler` | vec3 | required | math vector |

Returns a quaternion from Euler angles in degrees (YXZ). Incorrect userdata or nonfinite scalar arguments raise an error.

### `rve.quat_to_euler`

`rve.quat_to_euler(q)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `q` | quat | required | math quaternion |

Returns a vector of Euler angles in degrees. Equivalent rotations can have different angle triples. Incorrect userdata or nonfinite scalar arguments raise an error.

### `rve.look_rotation`

`rve.look_rotation(forward, up)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `forward` | vec3 | required | math vector |
| `up` | vec3 | required | math vector |

Returns a rotation pointing local +Z along forward. Zero forward gives identity. Zero up uses +Y and parallel directions use a fallback axis. Incorrect userdata or nonfinite scalar arguments raise an error.

### `v:cross`

`v:cross(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | vec3 | required | math vector |

Returns a perpendicular vector by the right-hand rule. Parallel inputs give zero. Incorrect userdata or nonfinite scalar arguments raise an error.

### `q:slerp`

`q:slerp(other, t)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | quat | required | math quaternion |
| `t` | number | required | finite f32 |

Returns a spherical interpolation between rotations. Incorrect userdata or nonfinite scalar arguments raise an error.

### `v:dot`

`v:dot(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | vec3 | required | math vector |

Returns the scalar sum of component products. Incorrect userdata or nonfinite scalar arguments raise an error.

### `v:normalize`

`v:normalize()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a unit vector, or zero for zero length. Incorrect userdata or nonfinite scalar arguments raise an error.

### `v:lerp`

`v:lerp(other, t)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | vec3 | required | math vector |
| `t` | number | required | finite f32 |

Returns a linear blend of vectors. Incorrect userdata or nonfinite scalar arguments raise an error.

### `q:dot`

`q:dot(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | quat | required | math quaternion |

Returns the scalar sum of component products. Incorrect userdata or nonfinite scalar arguments raise an error.

### `q:normalize`

`q:normalize()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a unit quaternion, or identity for invalid length. Incorrect userdata or nonfinite scalar arguments raise an error.

### `q:lerp`

`q:lerp(other, t)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | quat | required | math quaternion |
| `t` | number | required | finite f32 |

Returns a normalized linear blend of rotations. Incorrect userdata or nonfinite scalar arguments raise an error.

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

Save as `Assets/scripts/math3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Compare two directions and rotate halfway between them.

```lua
local S = {}
function S:on_start()
  local a = rve.vec3(0,0,1)
  local b = rve.vec3(1,0,0)
  local mid = a:lerp(b,0.5):normalize()
  local q = rve.quat(rve.vec3(0,0,0))
  local goal = rve.look_rotation(b,rve.vec3(0,1,0))
  local fast = q:lerp(goal,0.5):normalize()
  local turn = q:slerp(goal,0.5)
  rve.log(a:dot(mid),fast:dot(turn),turn.w,(turn*a).x)
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let v = rve_sdk::Vec3::new(0.0, 0.0, 1.0);
        ctx.log_info(v.dot(v).to_string());
    }
}
```

## Pitfalls

The interpolation factor is not clamped. Copy components into a plain `{x=...,y=...,z=...}` table before assigning transform fields.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
