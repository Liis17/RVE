# Actions, timers and script references

Use actions to separate game controls from physical bindings. Use timers for delayed work and script references for direct access to declared properties.

## Concepts

An action describes player intent. A timer schedules a callback for its owner. A script reference addresses a particular attachment, even when several objects use the same script.

## Reference


### action_pressed

`rve.input.action_pressed(name)` · `ctx.input().action_pressed(name)`

| Argument | Type | Requirement |
|---|---|---|
| `name` | string or `&str` | Button action in the current context |

Returns a boolean indicating whether the action became pressed this frame. An unavailable action has no active state.

### action_down

`rve.input.action_down(name)` · `ctx.input().action_down(name)`

| Argument | Type | Requirement |
|---|---|---|
| `name` | string or `&str` | Button action in the current context |

Returns a boolean indicating whether the action is held. An unavailable action has no active state.

### action_released

`rve.input.action_released(name)` · `ctx.input().action_released(name)`

| Argument | Type | Requirement |
|---|---|---|
| `name` | string or `&str` | Button action in the current context |

Returns a boolean indicating whether the action was released this frame. An unavailable action has no active state.

`rve.input.action_pressed(name)` and `ctx.input().action_pressed(name)` test the press edge. Use `action_down` for sustained input and `action_released` for the release edge. Look up axes and vectors by action name in the active context. Changing context or rebinding suppresses held controls until release. Each slot supports up to 16 bindings. Four gamepad slots are available. An unspecified gamepad selects the greatest absolute axis or longest stick vector.

### after and schedule

`rve.timer.after(seconds, callback)` and `rve.timer.every(interval, callback)` return timer IDs. The callback receives the ID. Cancel with `rve.timer.cancel(id)`. Rust uses `ctx.schedule(delay, repeat, tag)` and `on_timer`. Delay must be finite and nonnegative. Repeat is `None` for one shot or a finite positive interval in seconds. `ctx.cancel_timer(id)` returns `Ok(false)` if no owned timer was canceled. Scheduling during delivery does not extend the current due snapshot. Missed repeat intervals do not cause a burst of catch-up calls.

### every

`rve.timer.every(interval, callback)` · `ctx.schedule(interval, Some(interval), tag)`

| Argument | Type | Requirement |
|---|---|---|
| `interval` | seconds, Rust `f64` | Finite and positive |
| `callback` | Lua function | Receives the timer ID |
| `tag` | Rust string | Passed to `on_timer` |

Returns a timer ID. Rust reports scheduling failures as `Err(String)`. Invalid Lua intervals raise errors.

### cancel

`rve.timer.cancel(id)` · `ctx.cancel_timer(id)`

| Argument | Type | Requirement |
|---|---|---|
| `id` | Lua timer number or Rust `TimerId` | Issued to this instance |

Returns whether the timer was canceled. Rust returns an error when the host does not support cancellation.

### Task ownership

The timeline holds up to 256 timers and 256 Lua coroutines. Tasks belong to the creating instance. Owner cancellation removes its work. A coroutine suspends Lua execution across frames without occupying a separate OS thread. See [Lua](lua/README.md) for waits and cancellation.

### Script lookup

Resolve an object by ID with `rve.find(id)` or `ctx.find(id)`. Use `object:script(key)` or `object.script(ctx, key)` with a lite virtual path or a registered heavy name. Missing results are `nil` or `None`. References identify one instance and become stale on removal. They cannot silently target its replacement.

### Property writes and messages

Read declared properties with `get`, request writes with `set` and deliver named messages with `send`. Check for refusal when the name is undeclared, the value violates a constraint or the instance is stale. Rust `validate_property` must be pure. Every pending write must validate before any setter runs. `set_property` must commit without failing. Default storage is independent of fields copied by a factory.

| Call | Required arguments | Result |
|---|---|---|
| `spin:get(name)` / `spin.get(ctx, name)` | Declared property name as a string | Value or absent result |
| `spin:set(name, value)` / `spin.set(ctx, name, &value)` | Declared name and matching property value | Rust boolean acceptance, invalid Lua writes raise an error |
| `spin:send(name, value)` / `spin.send(ctx, name, &value)` | Message name and payload | Rust boolean acceptance, delivery is queued |

## Examples

Configure a button action named `Jump`. For the second example give the rotating object from [Spin](rust/getting-started.md) the ID `display`. Install either module as [move.lua](README.md) on another object.

```lua
return { on_update = function(self, dt)
    if rve.input.action_pressed("Jump") then
        self.transform.position.y = self.transform.position.y + 1
    elseif rve.input.action_released("Jump") then
        rve.log_info("Released")
    elseif rve.input.action_down("Jump") then
        self.transform.position.y = self.transform.position.y + dt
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
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        if ctx.input().action_pressed("Jump") {
            ctx.transform.position[1] += 1.0;
        } else if ctx.input().action_released("Jump") {
            ctx.log_info("Released");
        } else if ctx.input().action_down("Jump") {
            ctx.transform.position[1] += dt;
        }
    }
}
```

```rust
use rve_sdk::{Context, Script, Value};

struct Probe;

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

### Stop polling when the display is ready

Use the same display setup. Replace the Lua module or replace both `struct Probe;` and its implementation below. In the Rust factory construct `Probe(None)` instead of `Probe`. The example changes the declared property and queues a notification. Add an `on_message` handler to Spin if it needs to react to the notification.

```lua
return { on_start = function(self)
    rve.timer.every(0.5, function(id)
        local obj = rve.find("display")
        local spin = obj and obj:script("Spin")
        if spin then
            spin:set("speed", 45.0)
            spin:send("configured", true)
            rve.timer.cancel(id)
        end
    end)
end }
```

```rust
use rve_sdk::{Context, Script, TimerId, Value};

struct Probe(Option<TimerId>);
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        match ctx.schedule(0.5, Some(0.5), "poll") {
            Ok(id) => self.0 = Some(id),
            Err(e) => ctx.log_warn(e),
        }
    }
    fn on_timer(&mut self, ctx: &mut Context<'_>, tag: &str) {
        if tag != "poll" { return; }
        let Some(spin) = ctx.find("display").and_then(|o| o.script(ctx, "Spin")) else { return };
        if spin.set(ctx, "speed", &Value::Float(45.0)) {
            if !spin.send(ctx, "configured", &Value::Bool(true)) { ctx.log_warn("Message refused"); }
            if let Some(id) = self.0.take() {
                if let Err(e) = ctx.cancel_timer(id) { ctx.log_warn(e); }
            }
        }
    }
}
```

## Pitfalls

Keep timer IDs with the instance that created them. Resolve stale references again and check each write. A factory that copied a property into a field must synchronize that field itself.

## See also

[Input](rust/input.md) · [World and objects](rust/world-and-objects.md) · [Execution order](lifecycle.md)
