# Lifecycle and world changes

The runtime runs gameplay on the scripts thread. Keep callback work bounded. Store owned data between calls and reacquire context services in each callback.

## Concepts

An enabled script on an active object enters `on_enable`, then `on_start` once if still running. Leaving the active hierarchy or disabling the script triggers `on_disable`. Re-enabling repeats `on_enable` without repeating startup. A normally removed instance that started receives `on_destroy`. A failed instance can skip cleanup callbacks.

## Reference

### Frame order

1. The host snapshots due work and queued messages. It runs zero or more `on_fixed_update` steps using the fixed simulation delta.
2. At the start of the update phase the host delivers physics collision and trigger events (including trigger stay) and [joint breaks](../physics/joints.md#breaking), then UI events, then network events. After that `on_update` receives the frame delta in seconds. Run frame-based controls here. Do not count fixed callbacks as rendered frames.
3. Due Lua coroutines resume, then queued messages and timers are delivered in that order. New messages wait for a later delivery batch. Sending does not call the receiver recursively.
4. `on_late_update` runs before save changes are persisted. Use it for work that depends on earlier phases.
5. Runtime and editor Play apply animation commands, advance playback once and publish motion matches. Markers run in this same script frame before save changes are persisted. A committed request for immediate removal skips subsequent marker callbacks on that object and its descendants. Delayed removal takes effect when due.
6. The next frame delivers queued `animation_finished` messages before messages sent by those marker callbacks, subject to queue capacity and recipient lifetime. Animation commands from markers wait for the next animation step.

Each callback stages host writes. A callback error discards its pending transaction and can disable that instance while other instances continue. Private Lua or Rust state and external side effects cannot be rolled back. World matrices reflect a phase snapshot. Do not infer that another callback already sees a new transform. Structural changes synchronize at phase boundaries.

### on_enable

`function Script:on_enable()` · `fn on_enable(&mut self, ctx: &mut Context<'_>)`

Runs when the instance becomes active, including after re-enabling. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |

### on_start

`function Script:on_start()` · `fn on_start(&mut self, ctx: &mut Context<'_>)`

Runs once before the first update if the instance remains active. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |

### on_fixed_update

`function Script:on_fixed_update(dt)` · `fn on_fixed_update(&mut self, ctx: &mut Context<'_>, dt: f32)`

Runs once per simulation step, possibly several times or never during a frame. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |
| `dt` | Fixed simulation delta in seconds, `f32` in Rust |

### on_update

`function Script:on_update(dt)` · `fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32)`

Runs for frame-based gameplay before queued delivery. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |
| `dt` | Frame delta in seconds, `f32` in Rust |

### on_late_update

`function Script:on_late_update(dt)` · `fn on_late_update(&mut self, ctx: &mut Context<'_>, dt: f32)`

Runs after delivery and before persistence. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |
| `dt` | Frame delta in seconds, `f32` in Rust |

### on_disable

`function Script:on_disable()` · `fn on_disable(&mut self, ctx: &mut Context<'_>)`

Runs when an active instance leaves the active hierarchy or is disabled. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |

### on_destroy

`function Script:on_destroy()` · `fn on_destroy(&mut self, ctx: &mut Context<'_>)`

Runs on normal removal of a started instance. Spawn and destroy requests are refused here. Returns no value.

| Argument | Host-supplied value |
|---|---|
| `ctx` | Rust callback context |

### spawn

| Argument | Type | Default and limits |
|---|---|---|
| path | string | Required, project-relative prefab path |
| options | Lua table or Rust `&SpawnOptions` | Omit in Lua or pass `&SpawnOptions::new()` in Rust for prefab defaults |

`rve.spawn(path [, options])` and `Context::spawn` take project-relative prefab paths with or without a leading slash. Invalid Lua spawn requests raise errors. An explicit ID must contain 1 to 64 ASCII letters, digits, underscores or hyphens. A pending object enters the world at phase end and starts on the next update. Rust returns `Option<Object>`. Handle `None` before requesting further changes. Supply finite overrides. Limits are 4,096 spawned objects per frame and 256 bytes per spawn name. Check the [prefab state](rust/world-and-objects.md) before spawning a prefab requiring explicit loading.

### destroy

| Argument | Type | Default and limits |
|---|---|---|
| target | Object or Lua ID string | Required, root of the subtree |
| delay | seconds, Rust `f32` | Finite and nonnegative, required in Rust |

`rve.destroy(object_or_id [, delay])` and `Object::destroy` remove a subtree. Delay defaults to zero in Lua. Zero means phase end, including for a pending spawn. A positive delay uses script seconds. The earliest deadline wins. Rust returns false for a dead target, invalid delay or refused request.

## Examples

Register a ready prefab at `prefabs/spark.rveprefab`. In [the Lua attachment](README.md) replace `Assets/scripts/move.lua` with either module. The first creates a spark on startup. The second limits each spark to two seconds.

```lua
return { on_start = function(self)
    rve.spawn("prefabs/spark.rveprefab")
end }
```

```lua
return { on_update = function(self, dt)
    if rve.input.key_pressed("Space") then
        local spark = rve.spawn("prefabs/spark.rveprefab")
        rve.destroy(spark, 2.0)
    end
end }
```

Use either implementation in place of the [Probe implementation](rust/getting-started.md) in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script, SpawnOptions};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.spawn("prefabs/spark.rveprefab", &SpawnOptions::new());
    }
}
```

```rust
use rve_sdk::{Context, Key, Script, SpawnOptions};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if ctx.input().key_pressed(Key::Space) {
            if let Some(spark) = ctx.spawn("prefabs/spark.rveprefab", &SpawnOptions::new()) {
                if !spark.destroy(ctx, 2.0) {
                    ctx.log_warn("Removal refused");
                }
            }
        }
    }
}
```

### Trace activation and frame order

Use either replacement on a single object during a short test. Disable and re-enable the attachment to compare startup with activation. Multiple fixed steps can precede one update.

```lua
local Trace = {}
function Trace:on_enable() rve.log_info("enabled") end
function Trace:on_start() rve.log_info("started") end
function Trace:on_fixed_update(dt) rve.log_info("fixed " .. dt) end
function Trace:on_update(dt) rve.log_info("update " .. dt) end
function Trace:on_late_update(dt) rve.log_info("late " .. dt) end
function Trace:on_disable() rve.log_info("disabled") end
function Trace:on_destroy() rve.log_info("destroyed") end
return Trace
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_enable(&mut self, ctx: &mut Context<'_>) { ctx.log_info("enabled"); }
    fn on_start(&mut self, ctx: &mut Context<'_>) { ctx.log_info("started"); }
    fn on_fixed_update(&mut self, ctx: &mut Context<'_>, dt: f32) { ctx.log_info(format!("fixed {dt}")); }
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) { ctx.log_info(format!("update {dt}")); }
    fn on_late_update(&mut self, ctx: &mut Context<'_>, dt: f32) { ctx.log_info(format!("late {dt}")); }
    fn on_disable(&mut self, ctx: &mut Context<'_>) { ctx.log_info("disabled"); }
    fn on_destroy(&mut self, ctx: &mut Context<'_>) { ctx.log_info("destroyed"); }
}
```

## Pitfalls

- Lua has a 256 MiB VM memory limit. An interruption or deadline can terminate a Lua call. Native loops should check `ctx.is_interrupted()` and return promptly. Unwinding panics can be caught at the SDK boundary. An abort cannot.
- Each frame allows 4,096 messages and 8 MiB of message data. Message names and target IDs each allow 256 UTF-8 bytes. Audio, animation and rumble requests each have a separate limit of 256 per frame. Check refusals and script diagnostics.
- A successful enqueue only confirms acceptance. Avoid relying on callbacks to complete after the owner is removed.

## See also

[Coordination](coordination.md) · [Script trait](rust/script-trait.md) · [Lua reference](lua/README.md)
