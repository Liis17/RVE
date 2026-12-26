# Input and actions

Read pressed and released for transitions and down for held controls. Configure Run and Jump in the active input context. Use abi::split_gamepad_name for the optional pad selector.

## Concepts

Poll sustained state for movement and press or release edges for one-shot actions. Use named actions when players can rebind controls.

## Reference

### Input

Read-only snapshot of keyboard, mouse, and wheel input for the current script callback.

```rust
pub struct Input<'a> {
    // opaque
}
```

### GamepadStick

Stick side for `GamepadState::stick`.

```rust
pub enum GamepadStick {
    Left,
    Right,
}
```

### GamepadState

Read-only gamepad snapshot for one slot, or for the aggregate of all slots.

```rust
pub struct GamepadState {
    // opaque
}
```

### GamepadState::connected

Returns whether a gamepad is connected in this slot (any slot for the aggregate).

```rust
pub fn connected(&self) -> bool;
```

### GamepadState::down

Returns whether a button is currently held.

```rust
pub fn down(&self, button: GamepadButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `GamepadButton` | Required |

### GamepadState::pressed

Returns whether a button became held since the previous script update.

```rust
pub fn pressed(&self, button: GamepadButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `GamepadButton` | Required |

### GamepadState::released

Returns whether a button became released since the previous script update.

```rust
pub fn released(&self, button: GamepadButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `GamepadButton` | Required |

### GamepadState::axis

Returns an analog axis value: sticks in [-1, 1] and triggers in [0, 1].

```rust
pub fn axis(&self, axis: GamepadAxis) -> f32;
```

| Parameter | Type | Requirement |
|---|---|---|
| `axis` | `GamepadAxis` | Required |

### GamepadState::stick

Returns a stick as `[x, y]`, with positive `y` pointing up.

```rust
pub fn stick(&self, stick: GamepadStick) -> [f32; 2];
```

| Parameter | Type | Requirement |
|---|---|---|
| `stick` | `GamepadStick` | Required |

### GamepadDevice

Kind, capabilities and touchpad of one gamepad slot.

```rust
pub struct GamepadDevice {
    // opaque
}
```

### GamepadDevice::kind

Returns the pad family, or `GamepadKind::None` for an empty slot.

```rust
pub fn kind(&self) -> GamepadKind;
```

### GamepadDevice::has

Returns whether the pad has a capability (`abi::RVE_PAD_CAP_*`).

```rust
pub fn has(&self, capability: u32) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `capability` | `u32` | Required |

### GamepadDevice::touch

Returns touchpad finger `finger` (0 or 1) as `(down, [x, y])`, with `x` to the right and `y` downwards in [0, 1]. Unknown fingers are up.

```rust
pub fn touch(&self, finger: usize) -> (bool, [f32; 2]);
```

| Parameter | Type | Requirement |
|---|---|---|
| `finger` | `usize` | Required |

### Input::action_down

Returns whether a button action is currently down.

```rust
pub fn action_down(&self, name: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Input::action_pressed

Returns whether a button action became down this frame.

```rust
pub fn action_pressed(&self, name: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Input::action_released

Returns whether a button action became released this frame.

```rust
pub fn action_released(&self, name: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Input::axis

Reads an axis action, or returns `None` when unavailable, unknown, or the wrong kind.

```rust
pub fn axis(&self, name: &str) -> Option<f32>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Input::vector

Reads a vector2 action, or returns `None` when unavailable, unknown, or the wrong kind.

```rust
pub fn vector(&self, name: &str) -> Option<[f32; 2]>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Input::context

Returns the active input context when this host exposes ABI v5 input actions.

```rust
pub fn context(&self) -> Option<String>;
```

### Input::bindings

Returns a slot's bindings, including `Some(Vec::new())` for an empty valid slot.

```rust
pub fn bindings(&self, context: &str, action: &str, slot: &str) -> Option<Vec<String>>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `context` | `&str` | Required |
| `action` | `&str` | Required |
| `slot` | `&str` | Required |

### Context::rebind_analog

Replace the `analog` slot of an axis or vector. Read it with `ctx.input().bindings(context, action, "analog")`. An empty vector means no source. The setter returns false for an unsupported host, an unknown action or a source of the wrong kind.

```rust
pub fn rebind_analog(&mut self, context: &str, action: &str, source: Option<&str>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `context` | `&str` | Existing context |
| `action` | `&str` | Existing axis or vector |
| `source` | `Option<&str>` | [Analog source](../../input/keyboard-and-mouse.md#project-settings) or `None` to clear |

For example, `ctx.rebind_analog("game", "Move", Some("Gamepad2.LeftStick"))` selects the second controller. Use `ctx.rebind` for digital slots and `ctx.reset_bindings()` to restore all project defaults. Changes become visible next frame. With a user save path, [slot overrides](../../input/keyboard-and-mouse.md#user-bindings) persist separately after a successful callback.

### Input::pressed_inputs

Returns physical inputs whose raw press edge occurred this frame.

```rust
pub fn pressed_inputs(&self) -> Vec<String>;
```

### Input::gamepad

Returns the gamepad snapshot for slot `pad` (1..=4), or the aggregate of all slots for 0. Unknown slots and hosts without ABI v11 gamepad callbacks return a disconnected state.

```rust
pub fn gamepad(&self, pad: u8) -> GamepadState;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |

### Input::rumble

Queues a rumble request for slot `pad` (0 for every connected gamepad). Returns `false` when the host does not support rumble, the slot is not 0..=4, rumble is unavailable during script creation, or the frame already holds the maximum number of requests. A refusal is also logged as a script error, as for audio requests, even if the guest ignores the result.

```rust
pub fn rumble(&self, pad: u8, strong: f32, weak: f32, seconds: f32) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `strong` | `f32` | Required |
| `weak` | `f32` | Required |
| `seconds` | `f32` | Required |

### Input::gamepad_device

Returns the kind, capabilities and touchpad of slot `pad` (1..=4). Empty slots, unknown slots and hosts without ABI v33 gamepad callbacks return `GamepadKind::None`.

```rust
pub fn gamepad_device(&self, pad: u8) -> GamepadDevice;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |

### Input::rumble_triggers

Queues trigger motor rumble (Xbox impulse triggers) for slot `pad` (0 for every slot). Values are clamped like `Input::rumble`. Returns `false` when the host refuses it.

```rust
pub fn rumble_triggers(&self, pad: u8, left: f32, right: f32, seconds: f32) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `left` | `f32` | Required |
| `right` | `f32` | Required |
| `seconds` | `f32` | Required |

### Input::set_gamepad_light

Queues a light colour (channels in [0, 1]) for slot `pad` (0 for every slot); `None` returns the slot to its default colour. Returns `false` when the host refuses it.

```rust
pub fn set_gamepad_light(&self, pad: u8, color: Option<[f32; 3]>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `color` | `Option<[f32; 3]>` | Pass `None` to omit |

### Input::set_gamepad_player_lights

Queues the player lights in `mask` (bits 0..=4, left to right) for slot `pad` (0 for every slot); `None` returns the slot to its default lights.

```rust
pub fn set_gamepad_player_lights(&self, pad: u8, mask: Option<u8>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `mask` | `Option<u8>` | Pass `None` to omit |

### Input::set_gamepad_trigger_effect

Queues an adaptive trigger effect for slot `pad` (0 for every slot).

```rust
pub fn set_gamepad_trigger_effect(&self, pad: u8, trigger: GamepadTrigger, effect: GamepadTriggerEffect) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `trigger` | `GamepadTrigger` | Required |
| `effect` | `GamepadTriggerEffect` | Required |

### Input::play_gamepad_preset

Queues the `.rvepadpreset` at project virtual path `path` for slot `pad` (0 for every slot). A missing or invalid preset is reported as a script error when it is loaded.

```rust
pub fn play_gamepad_preset(&self, pad: u8, path: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |
| `path` | `&str` | Required |

### Input::stop_gamepad_preset

Queues a stop of the preset playing on slot `pad` (0 for every slot).

```rust
pub fn stop_gamepad_preset(&self, pad: u8) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `pad` | `u8` | Required |

### Input::key_down

Returns whether a key is currently held.

```rust
pub fn key_down(&self, key: Key) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `Key` | Required |

### Input::key_pressed

Returns whether a key became held in this frame.

```rust
pub fn key_pressed(&self, key: Key) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `Key` | Required |

### Input::key_released

Returns whether a key became released in this frame.

```rust
pub fn key_released(&self, key: Key) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `Key` | Required |

### Input::mouse_down

Returns whether a mouse button is currently held.

```rust
pub fn mouse_down(&self, button: MouseButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `MouseButton` | Required |

### Input::mouse_pressed

Returns whether a mouse button became held in this frame.

```rust
pub fn mouse_pressed(&self, button: MouseButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `MouseButton` | Required |

### Input::mouse_released

Returns whether a mouse button became released in this frame.

```rust
pub fn mouse_released(&self, button: MouseButton) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `button` | `MouseButton` | Required |

### Input::cursor_visible

Returns whether the cursor is visible, or `None` when the host predates ABI v8.

```rust
pub fn cursor_visible(&self) -> Option<bool>;
```

### Input::cursor_locked

Returns whether the cursor is locked, or `None` when the host predates ABI v8.

```rust
pub fn cursor_locked(&self) -> Option<bool>;
```

### Input::cursor

Returns the cursor position in physical window pixels.

```rust
pub fn cursor(&self) -> [f32; 2];
```

### Input::mouse_delta

Returns accumulated raw mouse motion since the preceding script update.

```rust
pub fn mouse_delta(&self) -> [f32; 2];
```

### Input::wheel

Returns accumulated wheel motion in lines since the preceding script update.

```rust
pub fn wheel(&self) -> [f32; 2];
```

### Key

Stable key codes shared by the host ABI and the Rust guest API.

```rust
pub enum Key {
    A = 0,
    B = 1,
    C = 2,
    D = 3,
    E = 4,
    F = 5,
    G = 6,
    H = 7,
    I = 8,
    J = 9,
    K = 10,
    L = 11,
    M = 12,
    N = 13,
    O = 14,
    P = 15,
    Q = 16,
    R = 17,
    S = 18,
    T = 19,
    U = 20,
    V = 21,
    W = 22,
    X = 23,
    Y = 24,
    Z = 25,
    Digit0 = 26,
    Digit1 = 27,
    Digit2 = 28,
    Digit3 = 29,
    Digit4 = 30,
    Digit5 = 31,
    Digit6 = 32,
    Digit7 = 33,
    Digit8 = 34,
    Digit9 = 35,
    F1 = 36,
    F2 = 37,
    F3 = 38,
    F4 = 39,
    F5 = 40,
    F6 = 41,
    F7 = 42,
    F8 = 43,
    F9 = 44,
    F10 = 45,
    F11 = 46,
    F12 = 47,
    ArrowUp = 48,
    ArrowDown = 49,
    ArrowLeft = 50,
    ArrowRight = 51,
    Space = 52,
    Enter = 53,
    Escape = 54,
    Tab = 55,
    Backspace = 56,
    ShiftLeft = 57,
    ShiftRight = 58,
    ControlLeft = 59,
    ControlRight = 60,
    AltLeft = 61,
    AltRight = 62,
    SuperLeft = 63,
    SuperRight = 64,
}
```

### Key::from_name

Converts an API name to a key.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Key::from_code

Converts a stable ABI key code to a key when it is supported.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### MouseButton

Stable mouse-button codes shared by the host ABI and the Rust guest API.

```rust
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
    Back = 3,
    Forward = 4,
}
```

### MouseButton::from_name

Converts an API name to a mouse button.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### MouseButton::from_code

Converts a stable ABI mouse-button code to a button when it is supported.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### GamepadButton

Stable gamepad button codes shared by the host ABI and the Rust guest API.

```rust
pub enum GamepadButton {
    South = 0,
    East = 1,
    West = 2,
    North = 3,
    LeftBumper = 4,
    RightBumper = 5,
    LeftTrigger = 6,
    RightTrigger = 7,
    Select = 8,
    Start = 9,
    Mode = 10,
    LeftStick = 11,
    RightStick = 12,
    DPadUp = 13,
    DPadDown = 14,
    DPadLeft = 15,
    DPadRight = 16,
    /// Touchpad click (DualSense, Steam Deck). Added with ABI v33; older hosts never report it.
    Touchpad = 17,
}
```

### GamepadButton::ALL

Every button in ABI code order.

```rust
pub const ALL: [Self; 18] = [
        Self::South,
        Self::East,
        Self::West,
        Self::North,
        Self::LeftBumper,
        Self::RightBumper,
        Self::LeftTrigger,
        Self::RightTrigger,
        Self::Select,
        Self::Start,
        Self::Mode,
        Self::LeftStick,
        Self::RightStick,
        Self::DPadUp,
        Self::DPadDown,
        Self::DPadLeft,
        Self::DPadRight,
        Self::Touchpad,
    ];
```

### GamepadButton::from_name

Converts an API name to a gamepad button.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### GamepadButton::from_code

Converts a stable ABI gamepad-button code to a button when it is supported.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### GamepadButton::name

Returns the stable button name without the `Gamepad` prefix.

```rust
pub const fn name(self) -> &'static str;
```

### GamepadAxis

Stable gamepad analog-axis codes shared by the host ABI and the Rust guest API.

```rust
pub enum GamepadAxis {
    LeftX = 0,
    LeftY = 1,
    RightX = 2,
    RightY = 3,
    LeftTrigger = 4,
    RightTrigger = 5,
}
```

### GamepadAxis::from_name

Converts an API name to a gamepad axis.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### GamepadAxis::from_code

Converts a stable ABI gamepad-axis code to an axis when it is supported.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### split_gamepad_name

Splits `Gamepad[N].<Name>` into its optional slot (1..=4, `None` for any gamepad) and the trailing name. Returns `None` for other strings and for slots outside 1..=4.

```rust
pub fn split_gamepad_name(name: &str) -> Option<(Option<u8>, &str)>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### PhysicalInput

A physical keyboard key, mouse button, or gamepad button used by project input bindings.  `GamepadButton.pad` is `None` for any gamepad (`Gamepad.South`) or `Some(1..=4)` for one slot (`Gamepad2.South`).

```rust
use rve_sdk::{GamepadButton, Key, MouseButton};

pub enum PhysicalInput {
    Key(Key),
    MouseButton(MouseButton),
    GamepadButton {
        pad: Option<u8>,
        button: GamepadButton,
    },
}
```

### PhysicalInput::from_name

Parses a stable key name, a `Mouse.<Button>` name, or a `Gamepad[N].<Button>` name.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### PhysicalInput::name

Returns the stable name used by project input bindings.

```rust
pub fn name(self) -> String;
```

### GamepadKind

Pad family reported by `RveGamepadDevice::kind`.

```rust

#[derive(Default)]
pub enum GamepadKind {
    /// No pad in the slot.
    #[default]
    None,
    Generic,
    Xbox,
    DualSense,
    SteamDeck,
}
```

### GamepadKind::ALL

Every kind in code order.

```rust
pub const ALL: [Self; 5] = [
        Self::None,
        Self::Generic,
        Self::Xbox,
        Self::DualSense,
        Self::SteamDeck,
    ];
```

### GamepadKind::code

Returns the `RVE_PAD_KIND_*` code.

```rust
pub const fn code(self) -> u32;
```

### GamepadKind::from_code

Converts an `RVE_PAD_KIND_*` code; unknown codes give `None`.

```rust
pub fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### GamepadKind::name

Returns the stable kind name used by Lua and pad presets.

```rust
pub const fn name(self) -> &'static str;
```

### GamepadKind::from_name

Converts a stable kind name.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### GamepadTrigger

Left or right trigger of a gamepad.

```rust
pub enum GamepadTrigger {
    Left,
    Right,
}
```

### GamepadTrigger::code

Returns the `RVE_TRIGGER_*` code.

```rust
pub const fn code(self) -> u32;
```

### GamepadTrigger::from_code

Converts an `RVE_TRIGGER_*` code.

```rust
pub const fn from_code(code: u32) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `code` | `u32` | Required |

### GamepadTrigger::from_name

Converts `"Left"` or `"Right"`.

```rust
pub fn from_name(name: &str) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### GamepadTriggerEffect

Adaptive trigger effect. Zones count trigger travel 0..=9; `strength` is 1..=8; `frequency` is in Hz (1..=255); a zone value of 0 in `Zones` means no force. The host clamps values out of range.

```rust
use rve_sdk::abi::RVE_TRIGGER_ZONES;

#[derive(Default)]
pub enum GamepadTriggerEffect {
    /// No resistance.
    #[default]
    Off,
    /// Constant resistance from zone `start` to the end of travel.
    Feedback { start: u8, strength: u8 },
    /// Resistance between `start` (2..=7) and `end` (start+1..=8) that gives way past `end`.
    Weapon { start: u8, end: u8, strength: u8 },
    /// Vibration from zone `start` to the end of travel.
    Vibration {
        start: u8,
        strength: u8,
        frequency: u8,
    },
    /// Resistance profile with one force per zone.
    Zones { zones: [u8; RVE_TRIGGER_ZONES] },
}
```

### GamepadTriggerEffect::to_abi

Converts to the C layout.

```rust
pub fn to_abi(self) -> RveTriggerEffect;
```

### GamepadTriggerEffect::from_abi

Converts from the C layout, saturating fields to `u8`. An unknown mode gives `None`.

```rust
pub fn from_abi(abi: &RveTriggerEffect) -> Option<Self>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `abi` | `&RveTriggerEffect` | Required |

### GamepadTriggerEffect::mode_name

Returns the stable mode name used by Lua and pad presets.

```rust
pub const fn mode_name(self) -> &'static str;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if ctx.input().key_pressed(Key::Space) {
            ctx.log_info("Space");
        }
    }
}
```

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

Configure a Run button, a Move vector and a Zoom axis. Log the final input sample when the player releases Run.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let input = ctx.input();
        if input.action_released("Run") {
            ctx.log_info(format!("context={:?} move={:?} zoom={:?}",
                input.context(), input.vector("Move"), input.axis("Zoom")));
            ctx.log_info(format!("pointer={:?} delta={:?} wheel={:?}",
                input.cursor(), input.mouse_delta(), input.wheel()));
        }
    }
}
```

### Inspect controller bindings and trigger effects

Use these helpers in a binding inspector to separate the slot from a name such as `Gamepad1.South`, round-trip numeric controller settings and display the effect mode after ABI validation.

```rust
use rve_sdk::{GamepadKind, GamepadTrigger, GamepadTriggerEffect};
use rve_sdk::abi::split_gamepad_name;

fn binding_label(name: &str) -> Option<String> {
    let (slot, button) = split_gamepad_name(name)?;
    Some(match slot {
        Some(n) => format!("Pad {n}: {button}"),
        None => format!("Any pad: {button}"),
    })
}

fn encode(kind: GamepadKind, trigger: GamepadTrigger) -> [u32; 2] {
    [kind.code(), trigger.code()]
}

fn decode([kind, trigger]: [u32; 2]) -> Option<(GamepadKind, GamepadTrigger)> {
    Some((GamepadKind::from_code(kind)?, GamepadTrigger::from_code(trigger)?))
}

fn effect_label(effect: GamepadTriggerEffect) -> Option<&'static str> {
    let raw = effect.to_abi();
    Some(GamepadTriggerEffect::from_abi(&raw)?.mode_name())
}
```

## Pitfalls

A frame can contain multiple fixed steps. Sample button edges in `on_update` to avoid firing the same action repeatedly. Held controls can be suppressed after rebinding.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
