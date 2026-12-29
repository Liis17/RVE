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

| Control | Exact names |
|---|---|
| Letters | A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z |
| Digits | Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9 |
| Function | F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12 |
| Navigation | ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Space, Enter, Escape, Tab, Backspace |
| Modifiers | ShiftLeft, ShiftRight, ControlLeft, ControlRight, AltLeft, AltRight, SuperLeft, SuperRight |
| Mouse | Left, Right, Middle, Back, Forward |

### Project settings

In `project.rveproject`, `[input]` defaults to no contexts. Set `default_context` to an existing name whenever contexts exist. Define up to 32 `[input.contexts.NAME]` tables with up to 128 actions each. Both names match `[A-Za-z0-9_]{1,64}`. Repeated action names must keep the same kind across contexts.

| Required `kind` | Digital slots | Optional `analog` |
|---|---|---|
| `button` | `inputs` | unavailable |
| `axis` | `negative`, `positive` | `MouseX`, `MouseY`, `WheelX`, `WheelY` or a gamepad axis |
| `vector2` | `up`, `down`, `left`, `right` | `MouseDelta`, `Wheel` or gamepad `LeftStick`, `RightStick` |

Slots default to empty arrays of up to 16 unique key names, `Mouse.Left` style names or `Gamepad.South` style names. Prefix gamepad analog sources the same way. `Gamepad2.` selects a specific slot (1–4). Axis and vector actions accept finite `scale` (default 1). Invalid settings reject the project. Unknown actions or incorrect types raise Lua errors and yield false or None in Rust.

### Player actions

The player defaults fill missing actions in the project's default context. An empty map gets a `game` context. Existing actions keep all their settings, including empty slots. An incompatible action kind or a context over the limit rejects the whole addition.

| Action | Keyboard and mouse | Gamepad | Read as |
|---|---|---|---|
| `PlayerMove` | W, S, A, D | Left stick | Right and forward, length up to 1 |
| `PlayerRun` | Left Shift | Left stick click | Hold |
| `PlayerCrouch` | Left Ctrl or C | East | Toggle on press |
| `PlayerJump` | Space | South | Press |
| `PlayerView` | V | North | Toggle on press |
| `PlayerReleaseCursor` | Escape | — | Press |
| `PlayerCaptureCursor` | Left mouse button | — | Press |
| `PlayerLookMouse` | Mouse motion | — | Delta while locked |
| `PlayerLookStick` | — | Right stick | Turn rate |

The two look vectors allow simultaneous mouse and stick input. Mouse motion already covers one frame. Multiply the stick rate by elapsed seconds once. Stick Y is positive up and mouse Y is positive down. UI capture filters the frame before player actions run.

### User bindings

For an axis or vector, read the `analog` slot with `bindings`. It contains zero or one name from the project settings table. Use Lua `rve.input.rebind("game", "PlayerMove", "analog", {"Gamepad2.LeftStick"})` or Rust `ctx.rebind_analog("game", "PlayerMove", Some("Gamepad2.LeftStick"))`. Pass `{}` or `None` to clear the source. Switching contexts or replacing a binding suppresses held controls until release or stick neutral. Other gamepad slots remain available.

With a user save path, successful callbacks store changed slots separately beside the save. For example, `save.toml` uses `save.toml.input.toml`. The host writes only when bindings change. Untouched slots follow project updates. A failed callback discards its changes. Without a save path changes last for the session. Lua `rve.input.reset_bindings()` and Rust `ctx.reset_bindings()` restore all digital and analog slots to current project defaults. The active context stays unchanged.

Try one example at a time. Place Rust helpers at module scope and call them from `on_update`. Use Lua calls directly in `on_update`. Lua takes strings for names and Rust takes the indicated variants or `&str`. Invalid Lua arguments raise errors. Rust returns neutral physical state, false or None for unavailable reads. Writes return no Lua value and a Rust acceptance boolean.

### key_down

`rve.input.key_down(key)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| key | string / Key | required | Physical key |

True when held.


```lua
local result = rve.input.key_down("Space")
```


```rust
use rve_sdk::{Context, Key};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().key_down(Key::Space);
}
```

### key_pressed

`rve.input.key_pressed(key)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| key | string / Key | required | Physical key |

True when pressed this frame.


```lua
local result = rve.input.key_pressed("Space")
```


```rust
use rve_sdk::{Context, Key};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().key_pressed(Key::Space);
}
```

### key_released

`rve.input.key_released(key)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| key | string / Key | required | Physical key |

True when released this frame.


```lua
local result = rve.input.key_released("Space")
```


```rust
use rve_sdk::{Context, Key};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().key_released(Key::Space);
}
```

### mouse_down

`rve.input.mouse_down(button)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / MouseButton | required | Mouse button |

True when held.


```lua
local result = rve.input.mouse_down("Left")
```


```rust
use rve_sdk::{Context, MouseButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().mouse_down(MouseButton::Left);
}
```

### mouse_pressed

`rve.input.mouse_pressed(button)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / MouseButton | required | Mouse button |

True when pressed this frame.


```lua
local result = rve.input.mouse_pressed("Left")
```


```rust
use rve_sdk::{Context, MouseButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().mouse_pressed(MouseButton::Left);
}
```

### mouse_released

`rve.input.mouse_released(button)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| button | string / MouseButton | required | Mouse button |

True when released this frame.


```lua
local result = rve.input.mouse_released("Left")
```


```rust
use rve_sdk::{Context, MouseButton};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().mouse_released(MouseButton::Left);
}
```

### action_down

`rve.input.action_down(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Button action |

True when held.


```lua
local result = rve.input.action_down("Jump")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().action_down("Jump");
}
```

### action_pressed

`rve.input.action_pressed(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Button action |

True when pressed this frame.


```lua
local result = rve.input.action_pressed("Jump")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().action_pressed("Jump");
}
```

### action_released

`rve.input.action_released(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Button action |

True when released this frame.


```lua
local result = rve.input.action_released("Jump")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().action_released("Jump");
}
```

### cursor

`rve.input.cursor()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Window position.


```lua
local x, y = rve.input.cursor()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().cursor();
}
```

### mouse_delta

`rve.input.mouse_delta()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Accumulated raw movement.


```lua
local x, y = rve.input.mouse_delta()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().mouse_delta();
}
```

### wheel

`rve.input.wheel()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Wheel movement in lines.


```lua
local x, y = rve.input.wheel()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().wheel();
}
```

### cursor_locked

`rve.input.cursor_locked()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Lock state.


```lua
local result = rve.input.cursor_locked()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().cursor_locked();
}
```

### cursor_visible

`rve.input.cursor_visible()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Visibility.


```lua
local result = rve.input.cursor_visible()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().cursor_visible();
}
```

### pressed_inputs

`rve.input.pressed_inputs()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

List of binding names pressed this frame.


```lua
local result = rve.input.pressed_inputs()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().pressed_inputs();
}
```

### context

`rve.input.context()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Active context name or nil.


```lua
local result = rve.input.context()
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().context();
}
```

### axis

`rve.input.axis(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Scalar action |

Scalar from the active context.


```lua
local result = rve.input.axis("Zoom")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().axis("Zoom");
}
```

### vector

`rve.input.vector(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Two components action |

Two components from the active context.


```lua
local x, y = rve.input.vector("Move")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().vector("Move");
}
```

### set_cursor_visible

`rve.input.set_cursor_visible(enabled)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| enabled | bool | required | true or false |

Request a change to the cursor's visible state.


```lua
rve.input.set_cursor_visible(true)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.set_cursor_visible(true);
}
```

### set_cursor_locked

`rve.input.set_cursor_locked(enabled)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| enabled | bool | required | true or false |

Request a change to the cursor's locked state.


```lua
rve.input.set_cursor_locked(true)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.set_cursor_locked(true);
}
```

### set_context

`rve.input.set_context(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Configured context |

Switch mappings next frame.


```lua
rve.input.set_context("game")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.set_input_context("game");
}
```

### bindings

`rve.input.bindings(context, action, slot)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| context | string | required | Configured context |
| action | string | required | Existing action |
| slot | string | required | Digital slot or `analog` for axis and vector actions |

Return the slot's physical names.


```lua
local result = rve.input.bindings("game", "Jump", "inputs")
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.input().bindings("game", "Jump", "inputs");
}
```

### rebind

`rve.input.rebind(context, action, slot, inputs)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| context | string | required | Configured context |
| action | string | required | Existing action |
| slot | string | required | Digital slot or `analog` for axis and vector actions |
| inputs | array | required | 0–16 unique digital controls or 0–1 analog source |

Replace the slot next frame.


```lua
rve.input.rebind("game", "Jump", "inputs", {"Space"})
```


```rust
use rve_sdk::{Context, Key, PhysicalInput};

fn example(ctx: &mut Context<'_>) {
    let _result = ctx.rebind("game", "Jump", "inputs", &[PhysicalInput::Key(Key::Space)]);
}
```


### `PhysicalInput::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Key, Mouse.button or Gamepad slot binding |

Return None for an unrecognized binding. Lua passes binding names directly.

```rust
use rve_sdk::PhysicalInput;

fn example() {
    let _binding = PhysicalInput::from_name("Mouse.Left");
}
```

### `PhysicalInput::name()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| self | PhysicalInput | required | One binding |

Return its stable binding string.

```rust
use rve_sdk::{Key, PhysicalInput};

fn example() {
    let _name = PhysicalInput::Key(Key::Space).name();
}
```


### `[input]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| default_context | string | absent | Existing context when any are defined |
| contexts | table | empty | Up to 32 named mappings |
| gamepad | table | defaults | See [Gamepads](gamepads.md) |

### `[input.contexts.NAME]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| kind | string | required per action | button, axis or vector2 |
| inputs | string[] | [] | Button controls |
| negative, positive | string[] | [] | Axis controls |
| up, down, left, right | string[] | [] | Vector controls |
| analog | string | absent | Axis or vector source from table above |
| scale | number | 1 | Finite axis or vector multiplier |

### `ctx.input()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| ctx | Context | required | Current callback |

Borrow the current input view. Lua exposes it as `rve.input`.

```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _input = ctx.input();
}
```

### `Key::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact Key spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::Key;

fn example() {
    let _parsed = Key::from_name("Space");
}
```

### `MouseButton::from_name(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | &str | required | Exact MouseButton spelling |

Return the matching variant or None. Lua uses the name directly.

```rust
use rve_sdk::MouseButton;

fn example() {
    let _parsed = MouseButton::from_name("Left");
}
```

## Examples

For a fixed shortcut use this script.

Save the Lua version as `Assets/Shortcut.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Shortcut`. See [Scripting](../scripting/README.md).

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

Save the Lua version as `Assets/Controls.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Controls`. See [Scripting](../scripting/README.md).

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

## Pitfalls

An edge lasts one frame. Sample it before switching context. Use the `game` settings below the shortcut example for action calls.

## See also

[Gamepads](gamepads.md) · [Developer console](../console/README.md)
