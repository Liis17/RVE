# Input and gamepads

Read one input snapshot and request bindings, cursor changes or device feedback.

## Concepts

Use physical controls for device-specific interactions and mapped actions for gameplay. Read edges in `on_update` for repeated polling. The reference scripts sample once on startup. Configure button Jump, axis MoveX and vector Move in game, plus a menu context.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/input.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

All calls below belong to `rve.input`. Down means held, pressed and released are edges. Unknown names, invalid slots and action type mismatches raise errors.

- `key_down(name)`, `key_pressed(name)`, `key_released(name)` return booleans. Keys are A–Z, Digit0–Digit9, F1–F12, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Space, Enter, Escape, Tab, Backspace and Shift, Control, Alt or Super suffixed Left or Right.
- `mouse_down(name)`, `mouse_pressed(name)`, `mouse_released(name)` return booleans for Left, Right, Middle, Back, Forward. `cursor()`, `mouse_delta()`, `wheel()` each return two numbers x,y. `cursor_visible()`, `cursor_locked()` return booleans. `set_cursor_visible(boolean)`, `set_cursor_locked(boolean)` request cursor state.
- `action_down(name)`, `action_pressed(name)`, `action_released(name)` return button booleans. `axis(name) → number`, `vector(name) → x,y` read mapped movement. `context() → string?`, `set_context(name)` select the active map. Changes apply on the next input frame.
- `bindings(context,action,slot) → string[]`, `rebind(context,action,slot,inputs)`, `reset_bindings()` read, replace or reset bindings. Button slot is `inputs`, axis uses `negative`, `positive`, vector uses `up`, `down`, `left`, `right`. Both axis and vector support `analog`. `pressed_inputs() → string[]` returns physical names such as `Enter`, `Mouse.Left`, `Gamepad1.South`.

### Gamepads

Optional final `pad` is 0 (default aggregate) or 1–4 except device inspection, which requires 1–4 and defaults to 1.

- `gamepad_connected(pad?)`, `gamepad_down(button,pad?)`, `gamepad_pressed(button,pad?)`, `gamepad_released(button,pad?)` return booleans. Buttons are South, East, West, North, LeftBumper, RightBumper, LeftTrigger, RightTrigger, Select, Start, Mode, LeftStick, RightStick, DPadUp, DPadDown, DPadLeft, DPadRight, Touchpad.
- `gamepad_axis(name,pad?) → number` reads LeftX, LeftY, RightX, RightY, LeftTrigger or RightTrigger. `gamepad_stick(side,pad?) → x,y` takes Left or Right. Disconnected inputs read neutral.
- Device inspection includes `gamepad_kind(pad?) → string` (None, Generic, Xbox, DualSense, SteamDeck), `gamepad_has(name,pad?) → boolean` (Rumble, TriggerRumble, Light, PlayerLights, AdaptiveTriggers, Touchpad), `gamepad_touch(finger,pad?) → down,x,y` (finger 1 or 2).
- `gamepad_rumble(strong,weak,seconds,pad?)`, `gamepad_rumble_triggers(left,right,seconds,pad?)` use normalized intensities and up to 5 seconds. `gamepad_set_light(red,green,blue,pad?)`, `gamepad_reset_light(pad?)`, `gamepad_set_player_lights(mask,pad?)`, `gamepad_reset_player_lights(pad?)` use normalized RGB or an unsigned bitmask.
- `gamepad_set_trigger(side,effect,pad?)` takes Left or Right and nil, `"Off"` or a table with `mode` of Off, Feedback (start, strength), Weapon (start, ["end"], strength), Vibration (start, strength, frequency), Zones (zones array of ten forces). Scalar fields default to 0 and clamp to 0–255. `gamepad_play_preset(path,pad?)`, `gamepad_stop_preset(pad?)` control feedback assets. Check capabilities before requesting effects.

| Trigger field | Type | Default | Meaning |
|---|---|---|---|
| mode | string | Required in an effect table | Off, Feedback, Weapon, Vibration or Zones |
| start, ["end"] | integer | 0 | Resistance interval, clamped to 0–255 |
| strength, frequency | integer | 0 | Effect strength and vibration frequency, clamped to 0–255 |
| zones | integer array | Required for Zones | Ten force values |

## Reference

### rve.input.key_down

`rve.input.key_down(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| key | string | Required | Keyboard name listed above |

Returns whether the key is held in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.key_down("Space"))
end
return S
```

### rve.input.key_pressed

`rve.input.key_pressed(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| key | string | Required | Keyboard name listed above |

Returns whether the key became pressed in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.key_pressed("Space"))
end
return S
```

### rve.input.key_released

`rve.input.key_released(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| key | string | Required | Keyboard name listed above |

Returns whether the key was released in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.key_released("Space"))
end
return S
```

### rve.input.mouse_down

`rve.input.mouse_down(button)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| button | string | Required | Left, Right, Middle, Back, Forward |

Returns whether the mouse is held in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.mouse_down("Left"))
end
return S
```

### rve.input.mouse_pressed

`rve.input.mouse_pressed(button)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| button | string | Required | Left, Right, Middle, Back, Forward |

Returns whether the mouse became pressed in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.mouse_pressed("Left"))
end
return S
```

### rve.input.mouse_released

`rve.input.mouse_released(button)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| button | string | Required | Left, Right, Middle, Back, Forward |

Returns whether the mouse was released in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.mouse_released("Left"))
end
return S
```

### rve.input.action_down

`rve.input.action_down(action)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| action | string | Required | Configured action, Button for state queries |

Returns whether the action is held in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.action_down("Jump"))
end
return S
```

### rve.input.action_pressed

`rve.input.action_pressed(action)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| action | string | Required | Configured action, Button for state queries |

Returns whether the action became pressed in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.action_pressed("Jump"))
end
return S
```

### rve.input.action_released

`rve.input.action_released(action)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| action | string | Required | Configured action, Button for state queries |

Returns whether the action was released in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.action_released("Jump"))
end
return S
```

### rve.input.gamepad_down

`rve.input.gamepad_down(control, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| control | string | Required | Gamepad button listed above |
| pad | integer | 0 (aggregate) | 0–4 |

Returns whether the gamepad is held in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_down("South",1))
end
return S
```

### rve.input.gamepad_pressed

`rve.input.gamepad_pressed(control, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| control | string | Required | Gamepad button listed above |
| pad | integer | 0 (aggregate) | 0–4 |

Returns whether the gamepad became pressed in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_pressed("South",1))
end
return S
```

### rve.input.gamepad_released

`rve.input.gamepad_released(control, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| control | string | Required | Gamepad button listed above |
| pad | integer | 0 (aggregate) | 0–4 |

Returns whether the gamepad was released in this snapshot. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_released("South",1))
end
return S
```

### rve.input.axis

`rve.input.axis(axis)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| axis | string | Required | Axis action |

Returns a numeric mapped axis. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.axis("MoveX"))
end
return S
```

### rve.input.vector

`rve.input.vector(vector)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| vector | string | Required | Vector action |

Returns mapped x and y as two numbers. Unknown controls or an action of the wrong type raise an error.

```lua
local S = {}
function S:on_start()
  local x,y = rve.input.vector("Move")
  rve.log(x,y)
end
return S
```

### rve.input.cursor

`rve.input.cursor()`

No parameters.

Returns cursor x and y. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.cursor())
end
return S
```

### rve.input.mouse_delta

`rve.input.mouse_delta()`

No parameters.

Returns relative x and y movement. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.mouse_delta())
end
return S
```

### rve.input.wheel

`rve.input.wheel()`

No parameters.

Returns horizontal and vertical scrolling. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.wheel())
end
return S
```

### rve.input.cursor_visible

`rve.input.cursor_visible()`

No parameters.

Returns the visibility flag. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.cursor_visible())
end
return S
```

### rve.input.cursor_locked

`rve.input.cursor_locked()`

No parameters.

Returns the lock flag. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.cursor_locked())
end
return S
```

### rve.input.context

`rve.input.context()`

No parameters.

Returns the active context name or nil. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.context())
end
return S
```

### rve.input.pressed_inputs

`rve.input.pressed_inputs()`

No parameters.

Returns an array of physical names pressed this frame. Reads the current snapshot without changing it.

```lua
local S = {}
function S:on_start()
  for _,key in ipairs(rve.input.pressed_inputs()) do rve.log(key) end
end
return S
```

### rve.input.set_cursor_visible

`rve.input.set_cursor_visible(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Requests cursor visibility and returns nothing. Invalid types or unknown binding names raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.set_cursor_visible(true)
end
return S
```

### rve.input.set_cursor_locked

`rve.input.set_cursor_locked(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Requests cursor locking and returns nothing. Invalid types or unknown binding names raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.set_cursor_locked(false)
end
return S
```

### rve.input.set_context

`rve.input.set_context(context)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| context | string | Required | Configured context |

Requests a context switch and returns nothing. Invalid types or unknown binding names raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.set_context("menu")
end
return S
```

### rve.input.bindings

`rve.input.bindings(context, action, slot)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| context | string | Required | Configured context |
| action | string | Required | Configured action, Button for state queries |
| slot | string | Required | Slot matching action type |

Returns the physical name array for one slot. Invalid types or unknown binding names raise an error.

```lua
local S = {}
function S:on_start()
  local keys = rve.input.bindings("game","Jump","inputs")
  rve.log(#keys)
end
return S
```

### rve.input.rebind

`rve.input.rebind(context, action, slot, inputs)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| context | string | Required | Configured context |
| action | string | Required | Configured action, Button for state queries |
| slot | string | Required | Slot matching action type |
| inputs | string[] | Required | Up to 16 unique digital inputs or one analog source. An empty array clears the slot. |

Replaces the slot list and returns nothing. Invalid types or unknown binding names raise an error. For example, use `{"MouseX"}` for an axis or `{"MouseDelta"}` for a vector. Changes appear next input frame. With a user save path the host persists [slot overrides](../../input/keyboard-and-mouse.md#user-bindings) separately after the callback succeeds.

```lua
local S = {}
function S:on_start()
  rve.input.rebind("game","Jump","inputs",{"Enter"})
  rve.input.rebind("game","Move","analog",{"Gamepad.LeftStick"})
end
return S
```

### rve.input.reset_bindings

`rve.input.reset_bindings()`

No parameters.

Restores all digital and analog bindings to the current project defaults on the next input frame, keeping the active context. Returns nothing.

```lua
local S = {}
function S:on_start()
  rve.input.reset_bindings()
end
return S
```

### rve.input.gamepad_connected

`rve.input.gamepad_connected(pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| pad | integer | 0 (aggregate) | 0–4 |

Returns whether any selected pad is connected. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_connected(1))
end
return S
```

### rve.input.gamepad_axis

`rve.input.gamepad_axis(channel, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| channel | string | Required | LeftX, LeftY, RightX, RightY, LeftTrigger, RightTrigger |
| pad | integer | 0 (aggregate) | 0–4 |

Returns a numeric axis, zero when disconnected. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_axis("LeftX",1))
end
return S
```

### rve.input.gamepad_stick

`rve.input.gamepad_stick(side, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| side | string | Required | Left or Right |
| pad | integer | 0 (aggregate) | 0–4 |

Returns two numeric axes, zero when disconnected. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_stick("Right",1))
end
return S
```

### rve.input.gamepad_kind

`rve.input.gamepad_kind(device)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| device | integer | 1 | 1–4 |

Returns the device family string or None for an empty slot. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_kind(1))
end
return S
```

### rve.input.gamepad_has

`rve.input.gamepad_has(capability, device)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| capability | string | Required | Device feature listed above |
| device | integer | 1 | 1–4 |

Returns whether this device supports the feature. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  rve.log(rve.input.gamepad_has("Rumble",1))
end
return S
```

### rve.input.gamepad_touch

`rve.input.gamepad_touch(finger, device)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| finger | integer | Required | 1 or 2 |
| device | integer | 1 | 1–4 |

Returns a contact boolean followed by x and y. Invalid selectors raise an error.

```lua
local S = {}
function S:on_start()
  local down,x,y = rve.input.gamepad_touch(1,1)
  if down then rve.log(x,y) end
end
return S
```

### rve.input.gamepad_rumble

`rve.input.gamepad_rumble(strong, weak, seconds, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| strong | number | Required | 0–1 |
| weak | number | Required | 0–1 |
| seconds | number | Required | 0–5 seconds |
| pad | integer | 0 (aggregate) | 0–4 |

Requests motor feedback and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_rumble(0.5,0.25,0.2,1)
end
return S
```

### rve.input.gamepad_rumble_triggers

`rve.input.gamepad_rumble_triggers(left, right, seconds, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| left | number | Required | 0–1 |
| right | number | Required | 0–1 |
| seconds | number | Required | 0–5 seconds |
| pad | integer | 0 (aggregate) | 0–4 |

Requests trigger rumble and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_rumble_triggers(1,0.5,1,1)
end
return S
```

### rve.input.gamepad_set_light

`rve.input.gamepad_set_light(red, green, blue, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| red | number | Required | 0–1 |
| green | number | Required | 0–1 |
| blue | number | Required | 0–1 |
| pad | integer | 0 (aggregate) | 0–4 |

Requests an RGB light and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_set_light(1,0,0.5,1)
end
return S
```

### rve.input.gamepad_reset_light

`rve.input.gamepad_reset_light(pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| pad | integer | 0 (aggregate) | 0–4 |

Restores device lighting and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_reset_light(1)
end
return S
```

### rve.input.gamepad_set_player_lights

`rve.input.gamepad_set_player_lights(mask, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| mask | integer | Required | 0–4294967295 |
| pad | integer | 0 (aggregate) | 0–4 |

Selects player LEDs and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_set_player_lights(0x15,1)
end
return S
```

### rve.input.gamepad_reset_player_lights

`rve.input.gamepad_reset_player_lights(pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| pad | integer | 0 (aggregate) | 0–4 |

Resets player LEDs and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_reset_player_lights(1)
end
return S
```

### rve.input.gamepad_set_trigger

`rve.input.gamepad_set_trigger(side, effect, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| side | string | Required | Left or Right |
| effect | table, string or nil | Required | Trigger modes above |
| pad | integer | 0 (aggregate) | 0–4 |

Requests adaptive resistance and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_set_trigger("Right",{mode="Weapon",start=2,["end"]=6,strength=8},1)
end
return S
```

### rve.input.gamepad_play_preset

`rve.input.gamepad_play_preset(path, pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| path | string | Required | .rvepadpreset asset |
| pad | integer | 0 (aggregate) | 0–4 |

Starts a feedback asset and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_play_preset("Assets/hit.rvepadpreset",1)
end
return S
```

### rve.input.gamepad_stop_preset

`rve.input.gamepad_stop_preset(pad)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| pad | integer | 0 (aggregate) | 0–4 |

Stops preset playback and returns nothing. Invalid pad numbers or malformed commands raise an error.

```lua
local S = {}
function S:on_start()
  rve.input.gamepad_stop_preset(1)
end
return S
```

## Examples

Save as `Assets/scripts/input1.lua` and attach [as a lite script](lifecycle.md). Detect a key edge.

```lua
local S = {}
function S:on_update(dt)
  if rve.input.key_pressed("Space") then rve.log("Jump") end
end
return S
```

Save as `Assets/scripts/input2.lua` and attach [as a lite script](lifecycle.md). Provide feedback on the first pad.

```lua
local S = {}
function S:on_update(dt)
  local i = rve.input
  if i.gamepad_pressed("South",1) and i.gamepad_has("Rumble",1) then
    i.gamepad_rumble(0.3,0.1,0.15,1)
  end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if ctx.input().action_down("Run") && ctx.input().action_pressed("Jump") {
            ctx.log_info("Running jump");
        }
    }
}
```

## Pitfalls

Reading immediately after a context change can still show the old snapshot. Check device capabilities before requesting feedback. A successful request cannot guarantee hardware output.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
