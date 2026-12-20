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

| Group | Exact names |
|---|---|
| Face and system | South, East, West, North, Select, Start, Mode, Touchpad |
| Shoulders and sticks | LeftBumper, RightBumper, LeftTrigger, RightTrigger, LeftStick, RightStick |
| D-pad | DPadUp, DPadDown, DPadLeft, DPadRight |
| Axes | LeftX, LeftY, RightX, RightY, LeftTrigger, RightTrigger |
| Sides | Left, Right |

Try one example at a time. Place Rust helpers at module scope and call them from `on_update`. Use Lua calls directly in `on_update`. Lua takes strings for names and Rust takes the indicated variants or `&str`. Invalid Lua arguments raise errors. Rust returns neutral physical state, false or None for unavailable reads. Writes return no Lua value and a Rust acceptance boolean.

### gamepad_connected

`rve.input.gamepad_connected(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | integer | 0 | 0–4 |

Connection flag.


```lua
local result = rve.input.gamepad_connected(1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).connected();
}
```

### gamepad_down

`rve.input.gamepad_down(button, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / GamepadButton | required | Listed button |
| pad | integer | 0 | 0–4 |

Held flag.


```lua
local result = rve.input.gamepad_down("South", 1)
```


```rust
use rve_sdk::{Context, GamepadButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).down(GamepadButton::South);
}
```

### gamepad_pressed

`rve.input.gamepad_pressed(button, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / GamepadButton | required | Listed button |
| pad | integer | 0 | 0–4 |

Press edge.


```lua
local result = rve.input.gamepad_pressed("South", 1)
```


```rust
use rve_sdk::{Context, GamepadButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).pressed(GamepadButton::South);
}
```

### gamepad_released

`rve.input.gamepad_released(button, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / GamepadButton | required | Listed button |
| pad | integer | 0 | 0–4 |

Release edge.


```lua
local result = rve.input.gamepad_released("South", 1)
```


```rust
use rve_sdk::{Context, GamepadButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).released(GamepadButton::South);
}
```

### gamepad_axis

`rve.input.gamepad_axis(axis, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| axis | string / GamepadAxis | required | Listed axis |
| pad | integer | 0 | 0–4 |

Normalized axis.


```lua
local result = rve.input.gamepad_axis("LeftX", 1)
```


```rust
use rve_sdk::{Context, GamepadAxis};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).axis(GamepadAxis::LeftX);
}
```

### gamepad_stick

`rve.input.gamepad_stick(side, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| side | string / GamepadStick | required | Left or Right |
| pad | integer | 0 | 0–4 |

Stick x and y.


```lua
local x, y = rve.input.gamepad_stick("Left", 1)
```


```rust
use rve_sdk::{Context, GamepadStick};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad(1).stick(GamepadStick::Left);
}
```

### gamepad_kind

`rve.input.gamepad_kind(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | integer | 1 | 1–4 |

Device kind.


```lua
local result = rve.input.gamepad_kind(1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad_device(1).kind();
}
```

### gamepad_has

`rve.input.gamepad_has(name, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string / u32 | required | Capability name or bit |
| pad | integer | 1 | 1–4 |

Capability flag.


```lua
local result = rve.input.gamepad_has("Rumble", 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad_device(1).has(rve_sdk::abi::RVE_PAD_CAP_RUMBLE);
}
```

### gamepad_touch

`rve.input.gamepad_touch(finger, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| finger | integer | required | Lua 1–2, Rust 0–1 |
| pad | integer | 1 | 1–4 |

Contact flag and normalized x and y.


```lua
local down, x, y = rve.input.gamepad_touch(1, 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().gamepad_device(1).touch(0);
}
```

### gamepad_rumble

`rve.input.gamepad_rumble(strong, weak, seconds, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| strong | number | required | 0–1 |
| weak | number | required | 0–1 |
| seconds | number | required | 0–5 |
| pad | integer | 0 | 0–4 |

Request body vibration.


```lua
rve.input.gamepad_rumble(0.8, 0.2, 0.1, 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().rumble(1, 0.8, 0.2, 0.1);
}
```

### gamepad_rumble_triggers

`rve.input.gamepad_rumble_triggers(left, right, seconds, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| left | number | required | 0–1 |
| right | number | required | 0–1 |
| seconds | number | required | 0–5 |
| pad | integer | 0 | 0–4 |

Request trigger vibration.


```lua
rve.input.gamepad_rumble_triggers(0.8, 0.2, 0.1, 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().rumble_triggers(1, 0.8, 0.2, 0.1);
}
```

### gamepad_set_light

`rve.input.gamepad_set_light(r, g, b, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| r, g, b | number | required | Each 0–1 |
| pad | integer | 0 | 0–4 |

Set RGB.


```lua
rve.input.gamepad_set_light(1.0, 0.5, 0.0, 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().set_gamepad_light(1, Some([1.0, 0.5, 0.0]));
}
```

### gamepad_reset_light

`rve.input.gamepad_reset_light(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | integer | 0 | 0–4 |

Restore light.


```lua
rve.input.gamepad_reset_light(1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().set_gamepad_light(1, None);
}
```

### gamepad_set_player_lights

`rve.input.gamepad_set_player_lights(mask, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| mask | integer | required | 0–31 |
| pad | integer | 0 | 0–4 |

Set player lights.


```lua
rve.input.gamepad_set_player_lights(21, 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().set_gamepad_player_lights(1, Some(21));
}
```

### gamepad_reset_player_lights

`rve.input.gamepad_reset_player_lights(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | integer | 0 | 0–4 |

Restore player lights.


```lua
rve.input.gamepad_reset_player_lights(1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().set_gamepad_player_lights(1, None);
}
```

### gamepad_set_trigger

`rve.input.gamepad_set_trigger(side, effect, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| side | string / GamepadTrigger | required | Left or Right |
| effect | table or Off | required | Trigger modes above |
| pad | integer | 0 | 0–4 |

Change resistance.


```lua
rve.input.gamepad_set_trigger("Right", "Off", 1)
```


```rust
use rve_sdk::{Context, GamepadTrigger, GamepadTriggerEffect};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().set_gamepad_trigger_effect(1, GamepadTrigger::Right, GamepadTriggerEffect::Off);
}
```

### gamepad_play_preset

`rve.input.gamepad_play_preset(path, pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| path | string | required | Project preset |
| pad | integer | 0 | 0–4 |

Start timeline.


```lua
rve.input.gamepad_play_preset("Assets/hit.rvepadpreset", 1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().play_gamepad_preset(1, "Assets/hit.rvepadpreset");
}
```

### gamepad_stop_preset

`rve.input.gamepad_stop_preset(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | integer | 0 | 0–4 |

Stop timeline.


```lua
rve.input.gamepad_stop_preset(1)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().stop_gamepad_preset(1);
}
```


### `[input.gamepad]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| stick_deadzone | number | 0.15 | Radial, 0 inclusive to 1 exclusive |
| trigger_threshold | number | 0.5 | Strictly between 0 and 1 |

### `input.gamepad(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | u8 | required | 0–4 |

Return a GamepadState snapshot, neutral if unavailable.

```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _state = ctx.input().gamepad(0);
}
```

### `input.gamepad_device(pad)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| pad | u8 | required | 1–4 |

Return a GamepadDevice snapshot with no capabilities if unavailable.

```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _device = ctx.input().gamepad_device(1);
}
```

### `GamepadButton::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact GamepadButton spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::GamepadButton;

fn example() {
    let _parsed = GamepadButton::from_name("South");
}
```

### `GamepadButton::name()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| self | GamepadButton | required | One variant |

Return its static name.

```rust
use rve_sdk::GamepadButton;

fn example() {
    let _name = GamepadButton::South.name();
}
```

### `GamepadAxis::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact GamepadAxis spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::GamepadAxis;

fn example() {
    let _parsed = GamepadAxis::from_name("LeftX");
}
```

### `GamepadTrigger::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact GamepadTrigger spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::GamepadTrigger;

fn example() {
    let _parsed = GamepadTrigger::from_name("Right");
}
```

### `GamepadKind::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact GamepadKind spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::GamepadKind;

fn example() {
    let _parsed = GamepadKind::from_name("Xbox");
}
```

### `GamepadKind::name()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| self | GamepadKind | required | One variant |

Return its static name.

```rust
use rve_sdk::GamepadKind;

fn example() {
    let _name = GamepadKind::Xbox.name();
}
```

## Examples

For a Steam test application with ID 480, merge these settings into `project.rveproject`. Use your own ID for your game.

```toml
[steam]
app_id = 480

[input.gamepad]
stick_deadzone = 0.2
trigger_threshold = 0.6
```

Save the Lua version as `Assets/Pulse.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Pulse`. See [Scripting](../scripting/README.md).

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

## Pitfalls

Slot zero combines players. Use a specific connected slot for device output and check capabilities first.

## See also

[Gamepad presets](pad-presets.md) · [Actions](keyboard-and-mouse.md)
