# Actions, timers and script references

Use actions to separate game controls from physical bindings. Use timers for delayed work and script references for direct access to declared properties.

## Reference

- `rve.input.action_pressed(name)` and `ctx.input().action_pressed(name)` test the press edge. Use `action_down` for sustained input and `action_released` for the release edge. Look up axes and vectors by action name in the active context. Changing context or rebinding suppresses held controls until release. Each slot supports up to 16 bindings. Four gamepad slots are available. An unspecified gamepad selects the greatest absolute axis or longest stick vector.
- `rve.timer.after(seconds, callback)` and `rve.timer.every(interval, callback)` return timer IDs. The callback receives the ID. Cancel with `rve.timer.cancel(id)`. Rust uses `ctx.schedule(delay, repeat, tag)` and `on_timer`. Delay must be finite and nonnegative. Repeat is `None` for one shot or a finite positive interval in seconds. `ctx.cancel_timer(id)` returns `Ok(false)` if no owned timer was canceled. Scheduling during delivery does not extend the current due snapshot. Missed repeat intervals do not cause a burst of catch-up calls.
- The timeline holds up to 256 timers and 256 Lua coroutines. Tasks belong to the creating instance. Owner cancellation removes its work. A coroutine suspends Lua execution across frames without occupying a separate OS thread. See [Lua](lua/README.md) for waits and cancellation.
- Resolve an object by ID with `rve.find(id)` or `ctx.find(id)`. Use `object:script(key)` or `object.script(ctx, key)` with a lite virtual path or a registered heavy name. Missing results are `nil` or `None`. References identify one instance and become stale on removal. They cannot silently target its replacement.
- Read declared properties with `get`, request writes with `set` and deliver named messages with `send`. Check for refusal when the name is undeclared, the value violates a constraint or the instance is stale. Rust `validate_property` must be pure. Every pending write must validate before any setter runs. `set_property` must commit without failing. Default storage is independent of fields copied by a factory.

## Examples

Configure a button action named `Jump`. For the second example give the rotating object from [Spin](rust/getting-started.md) the ID `display`. Install either module as [move.lua](README.md) on another object.

```lua
return { on_update = function(self, dt)
    if rve.input.action_pressed("Jump") then
        self.transform.position.y = self.transform.position.y + 1
    end
end }
```

```lua
return { on_start = function(self)
    rve.timer.after(1.0, function(id)
        local obj = rve.find("display")
        local spin = obj and obj:script("Spin")
        if spin and spin:get("speed") then self.transform.position.y = 1 end
    end)
end }
```

Replace the [Probe](rust/getting-started.md) implementation in `Scripts/src/lib.rs` with either example. If using both factories in one project, combine their entries in one `export_scripts!` invocation.

```rust
impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if ctx.input().action_pressed("Jump") {
            ctx.transform.position[1] += 1.0;
        }
    }
}
```

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Err(e) = ctx.schedule(1.0, None, "inspect") {
            ctx.log_warn(e);
        }
    }
    fn on_timer(&mut self, ctx: &mut Context<'_>, tag: &str) {
        if tag != "inspect" {
            return;
        }
        if let Some(spin) = ctx.find("display").and_then(|o| o.script(ctx, "Spin")) {
            if let Some(Value::Float(speed)) = spin.get(ctx, "speed") {
                ctx.log_info(format!("Speed {speed}"));
            }
        }
    }
}
```

## See also

[Input](rust/input.md) · [World and objects](rust/world-and-objects.md) · [Execution order](lifecycle.md)
