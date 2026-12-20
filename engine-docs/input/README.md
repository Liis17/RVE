# Input

Read the current frame in script callbacks. Use physical controls for fixed shortcuts and actions for rebindable controls.

## Concepts

Read edges for one-shot actions and held states for continuous movement.

- [Keyboard, mouse and actions](keyboard-and-mouse.md) covers frame state, cursor control, project settings and rebinding.
- [Gamepads](gamepads.md) covers SDL3 slots, Steam Input, controls and device output.
- [Gamepad presets](pad-presets.md) describes reusable motor, light and trigger timelines.

## Reference

`rve.input` and `ctx.input()` read the current frame. Use the linked pages for argument types and binding settings.

## Examples

Call the Rust helper as `example(ctx)` or insert the Lua lines directly. Inside the shortcut update callbacks in [Keyboard](keyboard-and-mouse.md), test a single press or combine two controls.

```lua
if rve.input.key_pressed("Space") then rve.log("Jump") end
if rve.input.key_down("ShiftLeft") and rve.input.mouse_pressed("Left") then rve.log("Heavy attack") end
```


```rust
use rve_sdk::{Context, Key, MouseButton};

fn example(ctx: &mut Context<'_>) {
    if ctx.input().key_pressed(Key::Space) { ctx.log_info("Jump"); }
    if ctx.input().key_down(Key::ShiftLeft) && ctx.input().mouse_pressed(MouseButton::Left) { ctx.log_info("Heavy attack"); }
}
```


## Pitfalls

A captured press may remain masked until release.

## See also

[Actions](keyboard-and-mouse.md)
