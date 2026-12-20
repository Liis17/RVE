# Animation

Control an animator and react to markers.

## Reference

The following object methods require an animator. Missing components, invalid names or nonfinite values raise errors. Commands stage changes for animation processing.

- `object:play_animation(motion,options?)` takes a motion string with optional `fade` (nonnegative seconds, default 0), `loop` (boolean override) and `["then"]` (next motion string). Unknown option keys fail. `object:stop_animation()` stops playback.
- `object:set_animation_weight(motion,weight,fade=0)`, `object:set_animation_parameter(name,value)`, `object:set_animation_speed(speed)` set numeric weights, parameters and nonnegative playback multiplier.
- `object:set_foot_ik(name,target,yaw,weight)` takes a foot name, target vector and two numbers. `object:set_bone_offset(name,offset)` takes a bone name and vector.
- `object:set_animation_goal(velocity,tag?)` uses a velocity vector and optional string. `object:get_animation_match() → table?` returns `motion`, `clip` strings and numeric `time` when a match exists.
- `on_animation_marker(marker,motion,clip)` receives three strings when playback crosses a marker.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
