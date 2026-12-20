# Writing a lite script

Attach a Lua 5.4 class to a scene object and respond to engine callbacks.

## Reference

Put a UTF-8 file under `Assets/scripts/`. In the scene, append this table under the owning `[[objects]]` before the next object (adjust the path for each example).

```toml
[[objects.lite_scripts]]
path = "/scripts/lifecycle1.lua"
```

Return one class table. Declare methods with `:` so the first argument is the instance. Store per-instance state on `self`. The class supplies defaults through `__index`. `self.object` is the owner, `self.transform` its local transform, `self.params` its property values and `self.script` the enable controls. Declare `S.properties[name]` with `type` and optional `default`, `label`, numeric `min`, `max`. Alternatively use a dense array of specifications containing `name`. Mixing both forms fails. Defaults are false for `bool`, zero for `int` and `float`, empty text for `string` and `asset`, three numeric zeros for `vec3` and `color` (indexed arrays), no target for `object` and `component`, the first choice for `enum` and an empty list for `array`. Enum uses `values`, component uses `component` or `script`, asset uses `asset`, array uses `of` (four nested arrays maximum). See [script schemas](../README.md).

### Callback order

Each update runs fixed steps, physics events and trigger stays, UI events, network events, update callbacks, due coroutines, animation markers, queued messages, timers and late updates in that order. A message queued by a message handler waits for the next delivery batch. Activity changes take effect at phase boundaries. Disable precedes destruction of an active instance.

All hooks are optional and their return values are ignored.

- `on_enable()` precedes the first `on_start()`. Start runs once. Reactivation calls enable again. `on_disable()` handles loss of activity. `on_destroy()` handles teardown.
- `on_fixed_update(dt)` runs per simulation step, potentially several times or zero times per frame. `on_update(dt)` runs per update, followed by `on_late_update(dt)`. Deltas are seconds.
- `on_message(sender,name,value)` receives the sender ID, message string and payload. `on_animation_marker(marker,motion,clip)` receives three strings.
- `on_collision_enter(other,contact)` receives an object and contact with `point`, `normal` vectors. `on_collision_exit(other)`, `on_trigger_enter(other)`, `on_trigger_stay(other)`, `on_trigger_exit(other)` receive the partner object.
- `on_net_message(peer,name,value)`, `on_peer_connected(peer)`, `on_peer_disconnected(peer,reason)` receive integer peer IDs and string names or reasons. `on_ui_event(event)` receives a [UI event](ui.md).

### Sandbox and errors

Use the base functions and `table`, `string`, `math`, `utf8`, `coroutine`. Each file has a global environment (`_G`). No `io`, `os`, `package`, `debug`, `require`, `dofile` or `loadfile`. `load(source,chunk_name?,mode?,environment?)` returns a function or nil and an error string. Only text mode `"t"` is allowed. `collectgarbage(mode?,argument?)` allows collect, count and step. The Lua state has a 256 MiB memory ceiling. The [filesystem](platform.md) remains accessible. Engine state operations require an active callback. Uncaught errors or execution budget exhaustion disable the instance and discard staged changes. Lua state and immediate file writes are outside that rollback.

### Script references and messages

`self.script:enabled() → boolean`, `self.script:set_enabled(boolean) → boolean` control this instance. `object:script(key) → ScriptRef?` takes a lite virtual path or heavy script key. The opaque reference supports `ref:get(name) → value`, `ref:set(name,value)`, `ref:send(name,value)`, `ref:enabled() → boolean`, `ref:set_enabled(boolean)`. Use declared properties and matching types. Stale references raise errors.

`rve.send(targetId,name,value)` targets an object by string ID. Unknown IDs raise errors. `rve.broadcast(name,value)` queues for all listeners. Use booleans, finite numbers, UTF-8 strings, object references, `rve.asset(path)` userdata or dense arrays. Maps, cycles and gaps fail. Name and target limits are 256 bytes each. Values have limits of 16 nesting levels, 1024 elements and 64 KiB of string data. Frame budgets are 4096 messages and 8 MiB.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
