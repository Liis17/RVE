# Lifecycle and world changes

The runtime runs gameplay on the scripts thread. Keep callback work bounded. Store owned data between calls and reacquire context services in each callback.

## Concepts

An enabled script on an active object enters `on_enable`, then `on_start` once if still running. Leaving the active hierarchy or disabling the script triggers `on_disable`. Re-enabling repeats `on_enable` without repeating startup. A normally removed instance that started receives `on_destroy`. A failed instance can skip cleanup callbacks.

## Reference

1. The host snapshots due work and queued messages and animation markers. It runs zero or more `on_fixed_update` steps using the fixed simulation delta.
2. `on_update` receives the frame delta in seconds. Run frame-based controls here. Do not count fixed callbacks as rendered frames.
3. Due Lua coroutines resume, then animation markers, queued messages and timers are delivered in that order. New messages wait for a later delivery batch. Sending does not call the receiver recursively.
4. `on_late_update` runs before save changes are persisted. Use it for work that depends on earlier phases.

Each callback stages host writes. A callback error discards its pending transaction and can disable that instance while other instances continue. Private Lua or Rust state and external side effects cannot be rolled back. World matrices reflect a phase snapshot. Do not infer that another callback already sees a new transform. Structural changes synchronize at phase boundaries.

`rve.spawn(path [, options])` and `Context::spawn` take project-relative prefab paths without a leading slash. A pending object enters the world at phase end and starts on the next update. Supply finite overrides. Limits are 4,096 spawned objects per frame and 256 bytes per spawn name. Check the [prefab state](rust/world-and-objects.md) before spawning a prefab requiring explicit loading.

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
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.spawn("prefabs/spark.rveprefab", &SpawnOptions::new());
    }
}
```

```rust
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

## Pitfalls

- Lua has a 256 MiB VM memory limit. An interruption or deadline can terminate a Lua call. Native loops should check `ctx.is_interrupted()` and return promptly. Unwinding panics can be caught at the SDK boundary. An abort cannot.
- Each frame allows 4,096 messages and 8 MiB of message data. Message names and target IDs each allow 256 UTF-8 bytes. Audio, animation and rumble requests each have a separate limit of 256 per frame. Check refusals and script diagnostics.
- A successful enqueue only confirms acceptance. Avoid relying on callbacks to complete after the owner is removed.

## See also

[Coordination](coordination.md) · [Script trait](rust/script-trait.md) · [Lua reference](lua/README.md)
