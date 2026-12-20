# Keyboard, mouse and actions

Use `rve.input` in Lua and `ctx.input()` in Rust. Rust writes to the cursor and action configuration use `ctx` directly.

## Concepts

`down` means held. `pressed` and `released` are edges in the current input frame. Both can be true for a quick tap. Window focus loss releases held controls. The developer console and UI can consume input before gameplay sees it. A captured press can remain masked through release.

## Reference

| Lua and Rust reads | Result |
|---|---|
| `key_down(key)`, `key_pressed(key)`, `key_released(key)` | Boolean for a physical key |
| `mouse_down(button)`, `mouse_pressed(button)`, `mouse_released(button)` | Boolean for a mouse button |
| `cursor()`, `mouse_delta()`, `wheel()` | Absolute window position, accumulated motion, or accumulated scroll respectively. Lua returns x, y and Rust returns `[f32; 2]`. Deltas reset each frame. |
| `cursor_visible()`, `cursor_locked()` | Current visibility or lock state. Rust returns `Option<bool>`. |
| `action_down(name)`, `action_pressed(name)`, `action_released(name)` | Button state as a boolean |
| `axis(name)`, `vector(name)` | One number or x, y. Rust returns `Option<f32>` or `Option<[f32; 2]>`. |
| `context()` | Active name or nil, Rust `Option<String>` |
| `bindings(context, action, slot)` | Array of physical names, Rust `Option<Vec<String>>` |
| `pressed_inputs()` | Array of physical presses, Rust `Vec<String>` |

Lua takes exact strings. Rust uses `Key` variants `A` through `Z`, `Digit0` through `Digit9`, `F1` through `F12`, `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Space`, `Enter`, `Escape`, `Tab`, `Backspace`, `ShiftLeft`, `ShiftRight`, `ControlLeft`, `ControlRight`, `AltLeft`, `AltRight`, `SuperLeft`, `SuperRight`. `MouseButton` variants are `Left`, `Right`, `Middle`, `Back`, `Forward`. Lua uses the same names.

`set_cursor_visible(bool)` and `set_cursor_locked(bool)` request independent changes. `set_context(name)` (Rust `ctx.set_input_context(name)`) switches mappings. `rebind(context, action, slot, inputs)` replaces a digital slot with an array of physical names, empty to clear. Rust takes `&str` names and `&[PhysicalInput]`. `PhysicalInput::from_name(&str) -> Option<PhysicalInput>` parses a binding into `Key(Key)`, `MouseButton(MouseButton)` or `GamepadButton { pad: Option<u8>, button: GamepadButton }` and `name() -> String` encodes it. Rust setters return acceptance as bool. Lua rejects invalid arguments with errors. Changes to mappings appear on the next input frame. Switching away can release an active button.

### Project settings

In `project.rveproject`, `[input]` defaults to no contexts. Set `default_context` to an existing name whenever contexts exist. Define up to 32 `[input.contexts.NAME]` tables with up to 128 actions each. Both names match `[A-Za-z0-9_]{1,64}`. Repeated action names must keep the same kind across contexts.

| Required `kind` | Digital slots | Optional `analog` |
|---|---|---|
| `button` | `inputs` | unavailable |
| `axis` | `negative`, `positive` | `MouseX`, `MouseY`, `WheelX`, `WheelY` or a gamepad axis |
| `vector2` | `up`, `down`, `left`, `right` | `MouseDelta`, `Wheel` or gamepad `LeftStick`, `RightStick` |

Slots default to empty arrays of up to 16 unique key names, `Mouse.Left` style names or `Gamepad.South` style names. Prefix gamepad analog sources the same way. `Gamepad2.` selects a specific slot (1–4). Axis and vector actions accept finite `scale` (default 1). Invalid settings reject the project. Unknown actions or incorrect types raise Lua errors and yield false or None in Rust.

## Examples

For a fixed shortcut use this script.

Save the Lua version as `Assets/Shortcut.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Shortcut`. See [Scripting](../scripting/README.md).

```lua
local Shortcut = {}
function Shortcut:on_update(dt)
  if rve.input.key_pressed("F1") then rve.log_info("Help") end
end
return Shortcut
```

```rust
use rve_sdk::*;
struct Shortcut;
impl Script for Shortcut {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if ctx.input().key_pressed(Key::F1) { ctx.log_info("Help"); }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Shortcut))
}
rve_sdk::export_scripts! { "Shortcut" => create }
```

For a rebindable jump add these project settings.

```toml
[input]
default_context = "game"

[input.contexts.game]
Jump = { kind = "button", inputs = ["Space", "Gamepad.South"] }
Zoom = { kind = "axis", analog = "WheelY", scale = 0.5 }
Move = { kind = "vector2", up = ["W"], down = ["S"], left = ["A"], right = ["D"], analog = "Gamepad.LeftStick" }
```

Save the Lua version as `Assets/Controls.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Controls`. See [Scripting](../scripting/README.md).

```lua
local Controls = {}
function Controls:on_update(dt)
  if rve.input.action_pressed("Jump") then
    local x, y = rve.input.vector("Move")
    rve.log_info("Jump direction " .. x .. ", " .. y)
  end
end
return Controls
```

```rust
use rve_sdk::*;
struct Controls;
impl Script for Controls {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let input = ctx.input();
        if input.action_pressed("Jump") {
            if let Some(dir) = input.vector("Move") {
                ctx.log_info(format!("Jump direction {dir:?}"));
            }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Controls))
}
rve_sdk::export_scripts! { "Controls" => create }
```

## See also

[Gamepads](gamepads.md) · [Developer console](../console/README.md)
