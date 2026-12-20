# Gamepad presets

Store a reusable timeline in a project `.rvepadpreset` TOML file.

## Reference

Require `guid` (32 lowercase hexadecimal characters), nonblank `name`, `device` and `length` in seconds (greater than zero, at most 60). `keep_active` defaults to false. True holds the last frame until stopped or replaced. Collections default to empty. Unknown fields invalidate the file.

- Built-in `DualSense` supports rumble, light, player lights, adaptive triggers and touchpad. `Xbox` supports rumble and trigger rumble. `SteamDeck` supports rumble. Only other devices require `[custom]` with matching `name`, nonblank `icon`, nonempty `capabilities` array of [capability names](gamepads.md) and SDL `mapping` string in `GUID,name,bindings` form.
- Each `[[tracks]]` needs a unique `channel` and nonempty `keys` array. Channels are `StrongMotor`, `WeakMotor`, `LeftTriggerMotor`, `RightTriggerMotor`, `LightRed`, `LightGreen`, `LightBlue`. Each key has `time`, `value` (0–1) and optional `curve` (`Linear` by default, `Step` or `Smooth`). Outside the keyed interval the endpoint values hold.
- `[[player_lights]]` needs `time` and `mask` (0–31).
- `[[trigger_effects]]` needs `time`, `trigger` (`Left` or `Right`) and `mode`. Use [trigger fields](gamepads.md) for that mode. Unused `start`, `end`, `strength`, `frequency` and ten `zones` default to zero. Optional `last_zone` limits Feedback or Vibration to an inclusive end from `start` through 9.
- Each list uses nondecreasing times in seconds from 0 through `length`. Invalid times or values reject the preset.

## Examples

Save either example as `Assets/hit.rvepadpreset`. The first produces a short constant pulse.

```toml
guid = "0123456789abcdef0123456789abcdef"
name = "Hit"
device = "Xbox"
length = 0.12
[[tracks]]
channel = "StrongMotor"
keys = [{ time = 0.0, value = 0.6 }]
```

For a fading pulse with player lights and trigger release use this version.

```toml
guid = "1123456789abcdef0123456789abcdef"
name = "Impact"
device = "DualSense"
length = 0.4
[[tracks]]
channel = "StrongMotor"
keys = [{ time = 0.0, value = 0.8, curve = "Smooth" }, { time = 0.4, value = 0.0 }]
[[player_lights]]
time = 0.0
mask = 21
[[trigger_effects]]
time = 0.0
trigger = "Right"
mode = "Feedback"
start = 2
strength = 5
[[trigger_effects]]
time = 0.2
trigger = "Right"
mode = "Off"
```

Save the Lua version as `Assets/Impact.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Impact`. See [Scripting](../scripting/README.md).

```lua
local Impact = {}
function Impact:on_update(dt)
  if rve.input.gamepad_pressed("East", 1) then
    rve.input.gamepad_play_preset("Assets/hit.rvepadpreset", 1)
  end
end
return Impact
```

```rust
use rve_sdk::*;
struct Impact;
impl Script for Impact {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let input = ctx.input();
        if input.gamepad(1).pressed(GamepadButton::East) {
            input.play_gamepad_preset(1, "Assets/hit.rvepadpreset");
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Impact))
}
rve_sdk::export_scripts! { "Impact" => create }
```
