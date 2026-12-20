# Gamepads

SDL3 maps connected controllers to slots 1–4. Query capabilities before requesting hardware effects.

## Concepts

Controllers take the lowest free slot and release it on disconnect. A fifth controller is ignored when all slots are occupied. While input is blocked, connections remain visible but buttons and axes read neutral. Buttons held as input resumes stay masked until released.

## Reference

In `project.rveproject`, `[input.gamepad]` accepts finite `stick_deadzone` (radial, default 0.15, 0 inclusive to 1 exclusive) and `trigger_threshold` (default 0.5, strictly between 0 and 1). A trigger becomes a button above the threshold.

Lua functions below belong to `rve.input`. Append an optional final slot number. Device queries (kind, has, touch) require 1–4 and default to 1. Other calls accept 0–4 and default to 0. Slot 0 combines connections and button states by OR, takes the maximum of each trigger and selects the longest whole vector for each stick. Output to 0 targets all slots. Only the last rumble request per slot in a frame plays. These slot numbers also apply in Rust. Rust uses `let input = ctx.input();`, `input.gamepad(pad: u8) -> GamepadState` and `input.gamepad_device(pad: u8) -> GamepadDevice`. Missing state reads disconnected and neutral. Invalid Lua slots or names raise errors.

| Lua | Rust on GamepadState | Result |
|---|---|---|
| `gamepad_connected()` | `connected()` | bool |
| `gamepad_down(button)`, `gamepad_pressed(button)`, `gamepad_released(button)` | `down`, `pressed`, `released` taking `GamepadButton` | held, press or release bool |
| `gamepad_axis(axis)` | `axis(GamepadAxis)` | f32, sticks −1 to 1 and triggers 0 to 1 |
| `gamepad_stick(side)` | `stick(GamepadStick)` | x, y or `[f32; 2]` |

Use these exact Lua strings or Rust variants.

- Buttons — `South`, `East`, `West`, `North`, `LeftBumper`, `RightBumper`, `LeftTrigger`, `RightTrigger`, `Select`, `Start`, `Mode`, `LeftStick`, `RightStick`, `DPadUp`, `DPadDown`, `DPadLeft`, `DPadRight`, `Touchpad`.
- Axes — `LeftX`, `LeftY`, `RightX`, `RightY`, `LeftTrigger`, `RightTrigger`. Stick and trigger sides are `Left` or `Right`.
- `gamepad_kind()` or device `kind() -> GamepadKind` returns `None`, `Generic`, `Xbox`, `DualSense` or `SteamDeck`.
- `gamepad_has(name)` or device `has(capability: u32) -> bool` tests `Rumble`, `TriggerRumble`, `Light`, `PlayerLights`, `AdaptiveTriggers`, `Touchpad`. Rust uses `rve_sdk::abi::RVE_PAD_CAP_` followed by `RUMBLE`, `TRIGGER_RUMBLE`, `LIGHT`, `PLAYER_LIGHTS`, `ADAPTIVE_TRIGGERS`, `TOUCHPAD` respectively.
- `gamepad_touch(finger)` takes 1 or 2 and returns down, x, y. Rust device `touch(finger: usize) -> (bool, [f32; 2])` uses 0 or 1, returning false and zeros out of bounds.

### Output

Rust methods on `input` take the slot first and return bool for request acceptance. Lua writes return no value. Hardware support determines the actual effect. The frame limit is 256 gamepad requests.

| Lua | Rust |
|---|---|
| `gamepad_rumble(strong, weak, seconds)` | `rumble(pad, strong, weak, seconds)` |
| `gamepad_rumble_triggers(left, right, seconds)` | `rumble_triggers(pad, left, right, seconds)` |
| `gamepad_set_light(r,g,b)`, `gamepad_reset_light()` | `set_gamepad_light(pad, Some([r,g,b]))` or `None` to reset |
| `gamepad_set_player_lights(mask)`, `gamepad_reset_player_lights()` | `set_gamepad_player_lights(pad, Some(mask))` or `None` |
| `gamepad_set_trigger(side, effect)` | `set_gamepad_trigger_effect(pad, GamepadTrigger, GamepadTriggerEffect)` |
| `gamepad_play_preset(path)`, `gamepad_stop_preset()` | `play_gamepad_preset(pad, path: &str)`, `stop_gamepad_preset(pad)` |

Motor strengths and RGB channels are f32 clamped to 0–1, durations to 0–5 seconds. Nonfinite values become zero. Player lights use a five-bit mask (0–31, bit zero leftmost). For adaptive triggers use Lua nil, `"Off"` or a table with `mode` and the fields below. Rust uses matching enum variants with u8 fields.

- `Off` clears resistance.
- `Feedback` uses `start` (0–9) and `strength` (1–8).
- `Weapon` uses `start` (2–7), `end` (start+1 through 8) and `strength`. Spell the Lua key `["end"]`.
- `Vibration` uses `start`, `strength` and `frequency` (1–255 Hz).
- `Zones` takes `zones`, ten forces from 0 to 8 in travel order.

### Steam Input

Omit `[steam]` for SDL alone. Opt in with a positive 32-bit `app_id` matching the Steam application. The player looks beside the executable for `steam_api64.dll` on Windows or `libsteam_api.dylib` on macOS. Initialization or App ID failure logs a warning and leaves SDL available. Steam distribution builds require that library beside the player template and copy it to the output. They exclude `steam_appid.txt`. Steam-backed controllers still use the same slots and script names.

## Examples

For a Steam test application with ID 480, merge these settings into `project.rveproject`. Use your own ID for your game.

```toml
[steam]
app_id = 480

[input.gamepad]
stick_deadzone = 0.2
trigger_threshold = 0.6
```

Save the Lua version as `Assets/Pulse.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Pulse`. See [Scripting](../scripting/README.md).

```lua
local Pulse = {}
function Pulse:on_update(dt)
  if rve.input.gamepad_pressed("South", 1) and rve.input.gamepad_has("Rumble") then
    rve.input.gamepad_rumble(0.7, 0.2, 0.15, 1)
  end
end
return Pulse
```

```rust
use rve_sdk::*;
struct Pulse;
impl Script for Pulse {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let input = ctx.input();
        if input.gamepad(1).pressed(GamepadButton::South)
            && input.gamepad_device(1).has(rve_sdk::abi::RVE_PAD_CAP_RUMBLE) {
            input.rumble(1, 0.7, 0.2, 0.15);
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Pulse))
}
rve_sdk::export_scripts! { "Pulse" => create }
```

## See also

[Gamepad presets](pad-presets.md) · [Actions](keyboard-and-mouse.md)
