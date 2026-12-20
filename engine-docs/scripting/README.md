# Scripting

Attach scripts to scene or prefab objects to respond to input, simulate movement and coordinate game state.

## Concepts

Choose a lite script for quick changes to gameplay or for Lua coroutines. Choose a heavy script for native Rust code, static types or reuse of a Rust library. Both participate in the same callback phases and can exchange messages and declared properties. Heavy scripts run native code with process privileges. Lua runs with a memory limit and supports interruption. Neither should block the scripts thread.

## Reference

### Script guides

- [Lifecycle and world changes](lifecycle.md) covers activation, fixed steps, transactions, spawning, cancellation and errors.
- [Actions, timers and script references](coordination.md) covers control mapping, scheduling and communication.
- [Saves and migrations](saves-and-migrations.md) covers key storage, versioning and upgrades.
- [Lua reference](lua/README.md) lists the lite script API.
- [Rust SDK](rust/README.md) lists the heavy script API, macros and build instructions.

## Examples

Save either module in `Assets/scripts/move.lua`. Register `/scripts/move.lua` as a scene asset and attach it to an existing object in the editor. The corresponding scene entries are shown below. Place the asset at document level and the attachment under the chosen object.

```toml
[[assets]]
path = "/scripts/move.lua"
```

```toml
[[objects.lite_scripts]]
path = "/scripts/move.lua"
```

Move one local unit per second.

```lua
local Move = {}
function Move:on_update(dt)
    self.transform.position.x = self.transform.position.x + dt
end
return Move
```

Expose the speed in the editor and reverse it on Space.

```lua
local Move = {}
Move.properties = {
    speed = { type = "float", default = 2.0, min = 0.0, max = 10.0 }
}
function Move:on_start()
    self.direction = 1
end
function Move:on_update(dt)
    if rve.input.key_pressed("Space") then self.direction = -self.direction end
    local p = self.transform.position
    p.x = p.x + self.direction * self.params.speed * dt
end
return Move
```

For two native equivalents using the same attachment model see [Probe and Spin](rust/getting-started.md).

## Pitfalls

A lite attachment uses a virtual asset path. A heavy attachment uses the name exported by its factory. A Rust source file is never a lite script asset.

## See also

[Lua API](lua/README.md) · [Rust SDK](rust/README.md) · [Networking](../networking/README.md)
