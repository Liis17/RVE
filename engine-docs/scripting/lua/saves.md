# Save values

Read and stage persistent game data and migrate older versions.

## Concepts

Writes are staged. Reads see earlier changes in the same callback. The serialized save holds up to 4096 keys and 1 MiB. See [script concepts](../README.md) for migration configuration.

## Reference

### `rve.save.set`

`rve.save.set(key, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `key` | string | required | 1–128 UTF-8 bytes without controls |
| `value` | message | required | see lifecycle |

Stages a replacement or insertion. Returns nothing. Invalid keys or attempts outside a callback raise errors. Invalid payloads or excess size raise errors.

### `rve.save.get`

`rve.save.get(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `key` | string | required | UTF-8 |

Returns the value or nil for a missing key or unresolved object. Lookup accepts any UTF-8 string, including an empty string. Invalid UTF-8 or calls outside a callback raise errors.

### `rve.save.has`

`rve.save.has(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `key` | string | required | 1–128 UTF-8 bytes without controls |

Returns whether a key exists, even if its saved object cannot resolve. Invalid keys or attempts outside a callback raise errors.

### `rve.save.keys`

`rve.save.keys()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns a sorted string array including staged additions and excluding deletions. Requires an active callback.

### `rve.save.delete`

`rve.save.delete(key)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `key` | string | required | 1–128 UTF-8 bytes without controls |

Stages removal and returns true if the key existed. Missing keys give false. Invalid keys or attempts outside a callback raise errors.

### `rve.save.flush`

`rve.save.flush()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Requests persistence and returns nothing. A read-only call raises an error. Success does not confirm disk I/O.

### `rve.asset`

`rve.asset(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | virtual asset path |

Returns opaque userdata preserving the asset type across a save. Invalid paths raise errors.

### `migrate`

`migrate(from_version, values)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `from_version` | integer | required | current schema version |
| `values` | table | required | save entries |

Return the complete replacement table for the next version. The host calls the function with dot syntax once per version step, in a separate environment without `rve`. Migration failure leaves the original file untouched.

## Examples

Save as `Assets/scripts/saves1.lua` and attach [as a lite script](lifecycle.md). Count launches.

```lua
local S = {}
function S:on_start()
  rve.save.set("starts",(rve.save.get("starts") or 0)+1)
end
return S
```

Save as `Assets/scripts/saves2.lua` and attach [as a lite script](lifecycle.md). Persist a personal best received by message.

```lua
local S = {}
function S:on_message(sender,name,value)
  if name == "score" and type(value) == "number" then
    if value > (rve.save.get("best") or 0) then
      rve.save.set("best",value)
      rve.save.flush()
    end
  end
end
return S
```

### Version step

Save as `Assets/scripts/migrate.lua` and configure `/scripts/migrate.lua` as the Lua migration for version 1. Do not attach this file to an object.

```lua
return {
  migrate = function(from_version, values)
    if from_version == 0 and values.points ~= nil then
      values.score = values.points
      values.points = nil
    end
    return values
  end
}
```

Save as `Assets/scripts/saves3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Upgrade a legacy icon key and inspect the resulting keys. Supply `/icons/star.png` in Assets.

```lua
local S = {}
function S:on_start()
  local save = rve.save
  if not save.has("icon") then
    save.set("icon",rve.asset("/icons/star.png"))
  end
  if save.delete("old_icon") then save.flush() end
  for _,key in ipairs(save.keys()) do print(key) end
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Ok(true) = ctx.save().has("icon") { ctx.log_info("Icon saved"); }
    }
}
```

## Pitfalls

Use [message values](lifecycle.md). Object references need IDs. Preserve opaque assets and objects during migration. Ordinary asset parameters are strings, whereas a saved top-level asset reads back as userdata.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
