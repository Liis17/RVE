# Time, timers and console

Schedule work and report diagnostics.

## Reference

`rve.time` exposes seconds `dt`, `unscaled_dt`, `elapsed`, `unscaled_elapsed`, `fixed_dt` and integer `frame`. Only `scale` is writable (finite and nonnegative). Unscaled delta is capped at 0.25 s.

`rve.timer.after(seconds,fn) → id` schedules one call, `rve.timer.every(seconds,fn) → id` repeats. Supply a nonnegative delay or positive interval and a function receiving the timer ID. Repeats fire at most once per update. Timers use scaled time and pause at scale zero. `rve.timer.cancel(id) → boolean` removes a timer owned by this instance. Zero, foreign and missing IDs return false. `rve.start_coroutine(fn) → id` schedules a zero-argument function for the next frame. Inside it use `rve.wait(seconds)`, `rve.wait_frames(count)` or `rve.wait_until(predicate)` to yield until elapsed time, frame count or a truthy zero-argument test. Frame waits require nonnegative integers and advance even at zero scale. Seconds must be finite and nonnegative. Destroying the owner cancels outstanding work. Exceeding 256 timers or 256 coroutines raises an error. See [timeline and cancellation](../README.md).

`print(...)`, `rve.log(...)`, `rve.log_info(...)`, `rve.log_warn(...)`, `rve.log_error(...)` write diagnostics. `rve.console.write(text,level?)` accepts `info` (default), `log`, `warn`, `warning`, `error`. Messages truncate at 4096 bytes. A full 1024-event queue drops logs. `rve.console.register(name,callback,description?)` registers an instance-owned command during a callback. `rve.console.unregister(name)` removes it. Names match `[a-z][a-z0-9_.]{0,63}` except `clear` and `help`. The description defaults to empty. Commands receive a string array of arguments and can return an informational string. Ordinary command errors roll back changes but leave the instance enabled. A timeout disables it. Disabling or destroying the owner removes commands. Duplicate registration, unknown names and removing another instance’s command raise errors.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
