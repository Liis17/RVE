# Writing a lite script

Attach a Lua 5.4 class to a scene object and respond to engine callbacks.

## Concepts

Put a UTF-8 file under `Assets/scripts/`. In the scene, append this table under the owning `[[objects]]` before the next object (adjust the path for each example).

```toml
[[objects.lite_scripts]]
path = "/scripts/lifecycle1.lua"
```

Return one class table. Declare methods with `:` so the first argument is the instance. Store per-instance state on `self`. The class supplies defaults through `__index`. `self.object` is the owner, `self.transform` its local transform, `self.params` its property values and `self.script` the enable controls. Declare `S.properties[name]` with `type` and optional `default`, `label`, numeric `min`, `max`. Alternatively use a dense array of specifications containing `name`. Mixing both forms fails. Defaults are false for `bool`, zero for `int` and `float`, empty text for `string` and `asset`, three numeric zeros for `vec3` and `color` (indexed arrays), no target for `object` and `component`, the first choice for `enum` and an empty list for `array`. Enum uses `values`, component uses `component` or `script`, asset uses `asset`, array uses `of` (four nested arrays maximum). See [script schemas](../README.md).

## Reference

### Callback order

Each update runs fixed steps, physics events and trigger stays, UI events, network events, update callbacks, due coroutines, queued messages, timers, late updates, animation advancement and marker callbacks in that order. A message queued by a message handler waits for the next delivery batch. Activity changes take effect at phase boundaries. Disable precedes destruction of an active instance.

All hooks are optional and their return values are ignored. See [animation](animation.md), [networking](network.md) and [UI](ui.md) for their hooks.

### Sandbox and errors

Each file has its own `_G`. Base functions, `table`, `string`, `math`, `utf8` and `coroutine` are available. The host removes `require`, `dofile` and `loadfile` (nil, calling raises an error). There is no `io`, `os`, `package` or `debug`. The host replaces [print](time-and-console.md) with an info logger and restricts load and garbage collection. The Lua state has a 256 MiB limit. [Filesystem calls](platform.md) remain available.

### Script references and messages

Use booleans, finite numbers, UTF-8 strings, object references, [asset userdata](saves.md) or dense arrays. Maps, cycles and gaps fail. Limits are 16 nesting levels, 1024 elements and 64 KiB of string data. Frame budgets are 4096 messages and 8 MiB. Exceeding them raises an error.

### `S:on_enable`

`S:on_enable()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Runs on activation, including reactivation. Return values are ignored. Uncaught errors disable the instance.

### `S:on_start`

`S:on_start()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Runs once after first enable. Return values are ignored. Uncaught errors disable the instance.

### `S:on_disable`

`S:on_disable()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Runs on loss of activity. Return values are ignored. Uncaught errors disable the instance.

### `S:on_destroy`

`S:on_destroy()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Runs at teardown. Further destruction requests are forbidden. Return values are ignored. Uncaught errors disable the instance.

### `S:on_fixed_update`

`S:on_fixed_update(dt)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `dt` | number | required | seconds |

Runs zero or more times with the simulation step. Return values are ignored. Uncaught errors disable the instance.

### `S:on_update`

`S:on_update(dt)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `dt` | number | required | seconds |

Runs each update with the frame delta. Return values are ignored. Uncaught errors disable the instance.

### `S:on_late_update`

`S:on_late_update(dt)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `dt` | number | required | seconds |

Runs after timers. Return values are ignored. Uncaught errors disable the instance.

### `S:on_message`

`S:on_message(sender, name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `sender` | string | required | object ID |
| `name` | string | required | ≤256 bytes |
| `value` | message | required | supported payload |

Receives a queued payload. Return values are ignored. Uncaught errors disable the instance.

### `S:on_collision_enter`

`S:on_collision_enter(other, contact)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object | required | physics partner |
| `contact` | table | required | point and normal |

Reports first contact with point and normal vectors. Return values are ignored. Uncaught errors disable the instance.

### `S:on_collision_exit`

`S:on_collision_exit(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object | required | physics partner |

Reports separation. Return values are ignored. Uncaught errors disable the instance.

### `S:on_joint_break`

`S:on_joint_break(other, force, torque)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object or nil | required | second participant, nil for the world |
| `force` | number | required | newtons |
| `torque` | number | required | newton metres |

Reports a broken [joint](../../physics/joints.md#breaking) to both participants. The joint is already removed. Return values are ignored. Uncaught errors disable the instance.

### `S:on_trigger_enter`

`S:on_trigger_enter(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object | required | physics partner |

Reports trigger entry. Return values are ignored. Uncaught errors disable the instance.

### `S:on_trigger_stay`

`S:on_trigger_stay(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object | required | physics partner |

Reports continuing overlap. Return values are ignored. Uncaught errors disable the instance.

### `S:on_trigger_exit`

`S:on_trigger_exit(other)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object | required | physics partner |

Reports trigger exit. Return values are ignored. Uncaught errors disable the instance.

### `load`

`load(source, chunk_name, mode, environment)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `source` | string | required | text |
| `chunk_name` | string | =(load) | diagnostic name |
| `mode` | string | t | t |
| `environment` | table | script | globals |

Returns a compiled function and nil. Syntax errors, binary chunks and other modes return nil and a diagnostic.

### `collectgarbage`

`collectgarbage(mode, argument)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `mode` | string | collect | collect, count, step |
| `argument` | integer | omitted | signed 32-bit |

Returns zero for collection, KiB for count or a cycle-completion boolean for step. Other modes raise errors.

### `self.script:enabled`

`self.script:enabled()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the enabled flag. Requires an active callback.

### `self.script:set_enabled`

`self.script:set_enabled(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `enabled` | boolean | required | true or false |

Returns whether the change was accepted. Wrong types raise errors.

### `object:script`

`object:script(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `key` | string | required | lite virtual path or heavy key |

Returns an opaque reference or nil if missing. Invalid keys raise errors.

### `ref:get`

`ref:get(name)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | declared property |

Returns the target property. Stale references or invalid arguments raise errors.

### `ref:set`

`ref:set(name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | declared property |
| `value` | message | required | matching type |

Stages a property write. Returns nothing. Stale references or invalid arguments raise errors.

### `ref:enabled`

`ref:enabled()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the target enabled flag. Stale references or invalid arguments raise errors.

### `ref:set_enabled`

`ref:set_enabled(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `enabled` | boolean | required | true or false |

Stages the target enabled flag. Returns nothing. Stale references or invalid arguments raise errors.

### `ref:send`

`ref:send(name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | ≤256 bytes |
| `value` | message | required | supported payload |

Queues delivery to one instance. Returns nothing. Stale references or invalid arguments raise errors.

### `rve.send`

`rve.send(targetId, name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `targetId` | string | required | ≤256 bytes |
| `name` | string | required | ≤256 bytes |
| `value` | message | required | supported payload |

Queues delivery to an object. Returns nothing. Unknown IDs, invalid payloads or budget overruns raise errors.

### `rve.broadcast`

`rve.broadcast(name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `name` | string | required | ≤256 bytes |
| `value` | message | required | supported payload |

Queues delivery to all listeners. Returns nothing. Invalid payloads or budget overruns raise errors.

## Examples

Save as `Assets/scripts/lifecycle1.lua` and attach [as a lite script](lifecycle.md). Log once.

```lua
local S = {}
function S:on_start()
  rve.log("Ready")
end
return S
```

Save as `Assets/scripts/lifecycle2.lua` and attach [as a lite script](lifecycle.md). Rotate at a configurable rate.

```lua
local S = {}
S.properties = {speed={type="float",default=30,min=-720,max=720}}
function S:on_fixed_update(dt)
  local a = self.transform.rotation
  a.y = a.y + self.params.speed * dt
  self.transform.rotation = a
end
return S
```

Save as `Assets/scripts/lifecycle3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Give the owner an ID and attach `lifecycle2.lua` alongside this script. Physics hooks require scene contacts.

```lua
local S = {}
function S:on_enable() self.ticks = 0 end
function S:on_start()
  assert(require == nil and dofile == nil and loadfile == nil)
  local defaults = setmetatable({}, {__index={speed=15}})
  local chunk,err = load("return 2","factor","t",{})
  if not chunk then rve.log_error(err) return end
  print(collectgarbage("count"),self.script:enabled())
  local ref = self.object:script("/scripts/lifecycle2.lua")
  if ref then
    print(ref:enabled(),ref:get("speed"))
    ref:set("speed",defaults.speed * chunk())
    ref:set_enabled(true)
    ref:send("ready",true)
  end
  if self.object.id then rve.send(self.object.id,"ready",true) end
  rve.broadcast("started",true)
end
function S:on_update(dt) self.ticks = self.ticks + 1 end
function S:on_late_update(dt) if self.ticks == 1 then print(dt) end end
function S:on_message(sender,name,value)
  print(sender,name,value)
  if name == "stop" then self.script:set_enabled(false) end
end
function S:on_collision_enter(other,contact) print(other.name,contact.normal.y) end
function S:on_collision_exit(other) print(other.name) end
function S:on_joint_break(other,force,torque) print(other and other.name or "world",force,torque) end
function S:on_trigger_enter(other) print(other.name) end
function S:on_trigger_stay(other) self.nearby = other.name end
function S:on_trigger_exit(other) self.nearby = nil end
function S:on_disable() self.nearby = nil end
function S:on_destroy() print("Destroyed") end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info("Ready");
    }
}
```

## Pitfalls

Uncaught errors or budget exhaustion disable the instance and discard staged changes. Lua state and immediate file writes survive rollback. Keep mutable per-instance tables off the shared class.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
