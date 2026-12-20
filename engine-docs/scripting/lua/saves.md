# Save values

Read and stage persistent game data and migrate older versions.

## Reference

`rve.save.set(key,value)` assigns a [message value](lifecycle.md). `rve.save.get(key) → value?` returns nil for missing data. `rve.save.has(key) → boolean`, `rve.save.keys() → string[]`, `rve.save.delete(key) → boolean` test, enumerate and remove entries. `rve.save.flush()` requests persistence. Use keys of 1–128 UTF-8 bytes without control characters. The serialized save is limited to 4096 keys and 1 MiB. Reads in the same callback see staged changes. Deletion returns whether the key existed. Invalid writes raise errors.

`rve.asset(path) → userdata` validates a virtual path and preserves asset type. A top-level saved asset reads back as opaque userdata. Ordinary script parameters expose asset paths as strings. Object values need IDs and resolve to objects or nil.

For a [configured migration](../README.md), return a table with `migrate(from_version,values) → values` (dot syntax). The host calls once per version step in a separate environment without `rve`. Preserve opaque object and asset values. A failed migration leaves the original file untouched.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
