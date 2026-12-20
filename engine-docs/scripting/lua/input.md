# Input and gamepads

Read one input snapshot and request bindings, cursor changes or device feedback.

## Reference

All calls below belong to `rve.input`. Down means held, pressed and released are edges. Unknown names, invalid slots and action type mismatches raise errors.

- `key_down(name)`, `key_pressed(name)`, `key_released(name)` return booleans. Keys are A–Z, Digit0–Digit9, F1–F12, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Space, Enter, Escape, Tab, Backspace and Shift, Control, Alt or Super suffixed Left or Right.
- `mouse_down(name)`, `mouse_pressed(name)`, `mouse_released(name)` return booleans for Left, Right, Middle, Back, Forward. `cursor()`, `mouse_delta()`, `wheel()` each return two numbers x,y. `cursor_visible()`, `cursor_locked()` return booleans. `set_cursor_visible(boolean)`, `set_cursor_locked(boolean)` request cursor state.
- `action_down(name)`, `action_pressed(name)`, `action_released(name)` return button booleans. `axis(name) → number`, `vector(name) → x,y` read mapped movement. `context() → string?`, `set_context(name)` select the active map. Changes apply on the next input frame.
- `bindings(context,action,slot) → string[]`, `rebind(context,action,slot,inputs)`, `reset_bindings()` read, replace or reset bindings. Button slot is `inputs`, axis uses `negative`, `positive`, vector uses `up`, `down`, `left`, `right`. `pressed_inputs() → string[]` returns physical names such as `Enter`, `Mouse.Left`, `Gamepad1.South`.

### Gamepads

Optional final `pad` is 0 (default aggregate) or 1–4 except device inspection, which requires 1–4 and defaults to 1.

- `gamepad_connected(pad?)`, `gamepad_down(button,pad?)`, `gamepad_pressed(button,pad?)`, `gamepad_released(button,pad?)` return booleans. Buttons are South, East, West, North, LeftBumper, RightBumper, LeftTrigger, RightTrigger, Select, Start, Mode, LeftStick, RightStick, DPadUp, DPadDown, DPadLeft, DPadRight, Touchpad.
- `gamepad_axis(name,pad?) → number` reads LeftX, LeftY, RightX, RightY, LeftTrigger or RightTrigger. `gamepad_stick(side,pad?) → x,y` takes Left or Right. Disconnected inputs read neutral.
- Device inspection includes `gamepad_kind(pad?) → string` (None, Generic, Xbox, DualSense, SteamDeck), `gamepad_has(name,pad?) → boolean` (Rumble, TriggerRumble, Light, PlayerLights, AdaptiveTriggers, Touchpad), `gamepad_touch(finger,pad?) → down,x,y` (finger 1 or 2).
- `gamepad_rumble(strong,weak,seconds,pad?)`, `gamepad_rumble_triggers(left,right,seconds,pad?)` use normalized intensities and up to 5 seconds. `gamepad_set_light(red,green,blue,pad?)`, `gamepad_reset_light(pad?)`, `gamepad_set_player_lights(mask,pad?)`, `gamepad_reset_player_lights(pad?)` use normalized RGB or an unsigned bitmask.
- `gamepad_set_trigger(side,effect,pad?)` takes Left or Right and nil, `"Off"` or a table with `mode` of Off, Feedback (start, strength), Weapon (start, ["end"], strength), Vibration (start, strength, frequency), Zones (zones array of ten forces). Scalar fields default to 0 and clamp to 0–255. `gamepad_play_preset(path,pad?)`, `gamepad_stop_preset(pad?)` control feedback assets. Check capabilities before requesting effects.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
