# Animation

Control an animator and react to markers.

## Concepts

Motion names select clips or blends. Parameters drive the animator, while goals describe desired movement for motion matching. Use the configured foot and bone names for pose adjustments.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/animation.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

The following object methods require an animator with its own playback. For a mesh that [inherits its pose](../../scenes/animation.md#switch-models-without-restarting-playback), call these methods on its direct parent. Missing components, invalid names or nonfinite values raise errors. Commands stage changes for animation processing.

- `object:play_animation(motion,options?)` takes a motion string with optional `fade` (nonnegative seconds, default 0), `loop` (boolean override) and `["then"]` (next motion string). Unknown option keys fail. `object:stop_animation()` stops playback.
- `object:set_animation_weight(motion,weight,fade=0)`, `object:set_animation_parameter(name,value)`, `object:set_animation_speed(speed)` set numeric weights, parameters and nonnegative playback multiplier.
- `object:set_foot_ik(name,target,yaw,weight)` takes a foot name, target vector and two numbers. `object:set_bone_offset(name,offset)` takes a bone name and vector.
- `object:set_animation_goal(velocity,tag?)` uses a velocity vector and optional string. `object:get_animation_match() → table?` returns `motion`, `clip` strings and numeric `time` when a match exists.
- `on_animation_marker(marker,motion,clip)` receives three strings when playback crosses a marker.

| Playback option | Type | Default | Meaning |
|---|---|---|---|
| fade | number | 0 | Nonnegative transition time in seconds |
| loop | boolean | Motion setting | Override looping |
| ["then"] | string | Absent | Motion to play next |

## Reference

### object:play_animation

`self.object:play_animation(motion, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| motion | string | Required | Animator motion name |
| options | table | No overrides | fade, loop and ["then"] as above |

Queues playback and returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:play_animation("Walk",{loop=false,fade=0.2,["then"]="Idle"})
end
return S
```

### object:stop_animation

`self.object:stop_animation()`

No parameters.

Queues a stop and returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:stop_animation()
end
return S
```

### object:set_animation_weight

`self.object:set_animation_weight(motion, weight, fade)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| motion | string | Required | Animator motion name |
| weight | number | Required | Finite influence |
| fade | number | 0 | Nonnegative seconds |

Blends toward the requested motion weight. Returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_animation_weight("idle",0.5,0.2)
end
return S
```

### object:set_animation_parameter

`self.object:set_animation_parameter(name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured nonempty name |
| value | number | Required | Finite |

Updates a numeric animator input. Returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_animation_parameter("speed",1)
end
return S
```

### object:set_animation_speed

`self.object:set_animation_speed(speed)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| speed | number | Required | Finite, ≥ 0 |

Changes the playback multiplier. Returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_animation_speed(1.5)
end
return S
```

### object:set_foot_ik

`self.object:set_foot_ik(name, target, yaw, weight)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured name |
| target | vector | Required | Finite target coordinates |
| yaw | number | Required | Finite yaw |
| weight | number | Required | Finite influence |

Queues a foot target and orientation with the given influence. Returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_foot_ik("left",{x=0,y=0,z=0},0,1)
end
return S
```

### object:set_bone_offset

`self.object:set_bone_offset(name, offset)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured name |
| offset | vector | Required | Finite displacement |

Queues a bone adjustment and returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_bone_offset("hips",{x=0,y=0.02,z=0})
end
return S
```

### object:set_animation_goal

`self.object:set_animation_goal(velocity, tag)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| velocity | vector | Required | Finite desired velocity |
| tag | string | Absent | Motion tag |

Requests motion matching and returns nothing. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  self.object:set_animation_goal({x=1,y=0,z=-2},"air")
end
return S
```

### object:get_animation_match

`self.object:get_animation_match()`

No parameters.

Returns the selected motion, clip and time or nil before a match exists. A missing animator or invalid argument raises an error.

```lua
local S = {}
function S:on_start()
  local m = self.object:get_animation_match()
  if m then rve.log(m.motion,m.clip,m.time) end
end
return S
```

### on_animation_marker

`S:on_animation_marker(marker, motion, clip)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| marker | string | Required | Marker name |
| motion | string | Required | Animator motion name |
| clip | string | Required | Clip name |

Runs after `on_late_update` in the script frame that crosses the marker. Animation commands from this callback take effect on the next animation step. When a non-looping motion finishes, the host queues `animation_finished` for the next script frame. Crossing an intermediate marker does not trigger this message. No return value is consumed.

```lua
local S = {}
function S:on_animation_marker(marker, motion, clip)
  rve.log(marker,motion,clip)
end
return S
```

## Examples

Save as `Assets/scripts/animation1.lua` and attach [as a lite script](lifecycle.md). Use an animator with an Idle motion.

```lua
local S = {}
function S:on_start()
  self.object:play_animation("Idle")
end
return S
```

Save as `Assets/scripts/animation2.lua` and attach [as a lite script](lifecycle.md). Use a Walk motion with a step marker.

```lua
local S = {}
function S:on_start()
  self.object:play_animation("Walk",{loop=true,fade=0.15})
end
function S:on_animation_marker(marker,motion,clip)
  if marker == "step" then rve.broadcast("footstep",clip) end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().set_animation_speed(ctx, 1.5);
    }
}
```

## Pitfalls

Use `["then"]` because `then` is a Lua keyword. A queued goal need not produce a match immediately. Check the result before reading the clip.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
