# Time, timers and console

Schedule work and report diagnostics.

## Concepts

Timers use scaled seconds and pause at scale zero. Frame waits continue while paused. The scheduler supports 256 timers and 256 coroutines. Disabling the owner cancels timers. Destroying the owner cancels its work. See [timeline and cancellation](../README.md).

## Reference

### `rve.time`

| Field | Type | Default | Range and meaning |
|---|---|---|---|
| dt | number | host | Scaled seconds per update |
| unscaled_dt | number | host | Real delta capped at 0.25 seconds |
| elapsed | number | host | Accumulated scaled seconds |
| unscaled_elapsed | number | host | Accumulated unscaled seconds |
| fixed_dt | number | host | Seconds per fixed step |
| frame | integer | host | Update counter |
| scale | number | 1 | Writable, finite and nonnegative. Invalid assignments raise errors |

### `rve.timer.after`

`rve.timer.after(seconds, callback)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `seconds` | number | required | finite ≥0 |
| `callback` | function | required | receives timer ID |

Returns an integer ID for a single delayed call. Bad arguments or an exhausted scheduling budget raise errors.

### `rve.timer.every`

`rve.timer.every(seconds, callback)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `seconds` | number | required | finite >0 |
| `callback` | function | required | receives timer ID |

Returns an integer ID for a repeating call. Fires at most once per update. Bad arguments or an exhausted scheduling budget raise errors.

### `rve.timer.cancel`

`rve.timer.cancel(id)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `id` | integer | required | nonnegative |

Returns true when cancellation was staged. Zero, foreign or missing IDs give false. Invalid types raise errors.

### `rve.start_coroutine`

`rve.start_coroutine(callback)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `callback` | function | required | no arguments |

Returns an integer ID. Execution begins next frame. Bad arguments or an exhausted scheduling budget raise errors.

### `rve.wait`

`rve.wait(seconds)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `seconds` | number | required | finite ≥0 |

Yields until the scaled delay expires. Returns nothing. Use inside a scheduled coroutine. Invalid arguments raise errors.

### `rve.wait_frames`

`rve.wait_frames(count)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `count` | integer | required | nonnegative |

Yields until the requested number of frames passes. Returns nothing. Use inside a scheduled coroutine. Invalid arguments raise errors.

### `rve.wait_until`

`rve.wait_until(predicate)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `predicate` | function | required | no arguments |

Yields until the predicate returns a truthy value. Returns nothing. Use inside a scheduled coroutine. Invalid arguments raise errors.

### `print`

`print(...)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `...` | any | empty | stringifiable values |

Replaces standard Lua output. Writes an info diagnostic. Returns nothing. Conversion can raise errors. A full queue drops the message.

### `rve.log`

`rve.log(...)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `...` | any | empty | stringifiable values |

Writes an info diagnostic. Returns nothing. Conversion can raise errors. A full queue drops the message.

### `rve.log_info`

`rve.log_info(...)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `...` | any | empty | stringifiable values |

Writes an info diagnostic. Returns nothing. Conversion can raise errors. A full queue drops the message.

### `rve.log_warn`

`rve.log_warn(...)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `...` | any | empty | stringifiable values |

Writes an engine warning diagnostic. Returns nothing. Conversion can raise errors. A full queue drops the message.

### `rve.log_error`

`rve.log_error(...)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `...` | any | empty | stringifiable values |

Writes an error diagnostic. Returns nothing. Conversion can raise errors. A full queue drops the message.

### `rve.console.write`

`rve.console.write(text, level)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `text` | string | required | UTF-8 |
| `level` | string | info | info, log, warn, warning, error |

Writes one diagnostic. Returns nothing. Unknown levels raise errors.

### `rve.console.register`

`rve.console.register(name, callback, description)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | command name |
| `callback` | function | required | receives string array |
| `description` | string | empty | UTF-8 |

Registers a command for this instance. Returns nothing. Its callback may return an informational string. Duplicate, invalid or reserved names raise errors.

### `rve.console.unregister`

`rve.console.unregister(name)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | owned command |

Removes the command. Returns nothing. Unknown or foreign names raise errors.

## Examples

Save as `Assets/scripts/time-and-console1.lua` and attach [as a lite script](lifecycle.md). Delay a notification.

```lua
local S = {}
function S:on_start()
  rve.timer.after(1, function() rve.log_info("Ready") end)
end
return S
```

Save as `Assets/scripts/time-and-console2.lua` and attach [as a lite script](lifecycle.md). Measure a two-frame wait.

```lua
local S = {}
function S:on_start()
  rve.start_coroutine(function()
    local t = rve.time.unscaled_elapsed
    rve.wait_frames(2)
    rve.console.write(tostring(rve.time.unscaled_elapsed - t))
  end)
end
return S
```

Save as `Assets/scripts/time-and-console3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Attach once. The command reports time for five scaled seconds.

```lua
local S = {}
function S:on_start()
  local t = rve.time
  print(t.frame,t.dt,t.fixed_dt,t.unscaled_dt,t.unscaled_elapsed)
  rve.console.register("clock.show",function(args)
    if #args > 0 then rve.log_error("Usage: clock.show") return end
    return tostring(rve.time.elapsed)
  end,"Show elapsed seconds")
  local id = rve.timer.every(1,function()
    rve.console.write(tostring(rve.time.frame),"info")
  end)
  rve.start_coroutine(function()
    rve.wait_until(function() return rve.time.scale > 0 end)
    rve.wait(5)
    if not rve.timer.cancel(id) then rve.log_warn("Timer missing") end
    rve.console.unregister("clock.show")
  end)
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info(ctx.time().frame.to_string());
    }
}
```

## Pitfalls

Messages truncate at 4096 bytes. A full 1024-event queue drops logs. Command names match `[a-z][a-z0-9_.]{0,63}` except `clear` and `help`. Ordinary command errors roll back staged changes while leaving the instance enabled. Timeout disables it. Disabling or destroying the owner removes its commands.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
