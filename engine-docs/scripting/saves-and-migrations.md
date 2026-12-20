# Saves and migrations

Store persistent values under stable keys. Migrate older schemas before scripts start.

## Concepts

The save version describes the layout of all stored keys. Increase it when a release changes that layout. A migration runs before ordinary gameplay callbacks.

## Reference

### Save transactions

`rve.save` and `ctx.save()` provide `get`, `set`, `has`, `delete`, `keys` and `flush`. Writes are transactional. A missing key is distinct from a failed operation. Keys allow up to 128 bytes. The save allows 4,096 keys and a 1,048,576-byte budget. Check [Rust save results](rust/saves.md) and [Lua errors](lua/README.md) before assuming persistence.

Keys are strings of 1 to 128 UTF-8 bytes without control characters. Values use the message value types. All listed arguments are required. Rust wraps results in `Result<_, SaveError>`. Invalid Lua writes raise errors.

### get

`rve.save.get(key)` or `ctx.save().get(key)`. Value or `nil` / `None` if absent.

### set

`rve.save.set(key, value)` or `ctx.save().set(key, &value)`. Stage a value and return unit in Rust.

### has

`rve.save.has(key)` or `ctx.save().has(key)`. Boolean presence flag.

### delete

`rve.save.delete(key)` or `ctx.save().delete(key)`. Boolean indicating whether the key existed.

### keys

`rve.save.keys()` or `ctx.save().keys()`. Sorted list of keys.

### flush

`rve.save.flush()` or `ctx.save().flush()`. Request atomic persistence after commit, returning unit in Rust.

### [save]

| Field | Type | Default | Meaning |
|---|---|---|---|
| `version` | unsigned integer | 0 | Target schema, 0 through 4294967295 |
| `migration` | virtual path string | absent | Lua module exporting `migrate` |

Set `[save]` in `project.rveproject`. The target `version` is an unsigned 32-bit integer, default 0. Unversioned saves are version 0. Equal versions need no conversion. A newer save is rejected. Older saves require a migrator. Declaring both Lua and Rust migrators fails even if the versions match.

### migrate

`migrate(from, values)` or `fn migrate(from: u32, values: Params) -> Result<Params, String>`.

Each step receives the current version and values and returns the **complete** map for the next version. The host validates the result before continuing. An error stops migration. Preserve opaque object and asset values when copying data. No live gameplay context is available.

## Examples

For basic storage use this [Lua module](README.md) at `Assets/scripts/move.lua`. The first launch starts at zero and increments the count.

```lua
return { on_start = function(self)
    local visits = rve.save.get("visits") or 0
    rve.save.set("visits", visits + 1)
end }
```

For the Rust equivalent replace the [Probe](rust/getting-started.md) implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script, Value};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let save = ctx.save();
        let visits = match save.get("visits") {
            Ok(None) => 0,
            Ok(Some(Value::Int(n))) => n,
            _ => return,
        };
        if let Err(e) = save.set("visits", &Value::Int(visits.saturating_add(1))) {
            ctx.log_warn(e.to_string());
        }
    }
}
```

To retire a temporary tutorial checkpoint, use these alternatives with the same attachments.

```lua
return { on_start = function(self)
    if rve.save.has("tutorial.checkpoint") then
        rve.save.delete("tutorial.checkpoint")
        rve.save.flush()
    end
    for _, key in ipairs(rve.save.keys()) do rve.log_info(key) end
end }
```

```rust
use rve_sdk::{Context, SaveError, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let save = ctx.save();
        let cleanup = || -> Result<(), SaveError> {
            if save.has("tutorial.checkpoint")? {
                save.delete("tutorial.checkpoint")?;
                save.flush()?;
            }
            for key in save.keys()? { ctx.log_info(key); }
            Ok(())
        };
        if let Err(e) = cleanup() { ctx.log_warn(e.to_string()); }
    }
}
```

To rename `points` to `score` and then add `visits`, choose one of these alternatives. The Lua version uses this project configuration.

```toml
[save]
version = 2
migration = "/scripts/migrate.lua"
```

Put this module in `Assets/scripts/migrate.lua`. Do not attach it to an object.

```lua
return { migrate = function(from, values)
    if from == 0 and values.points ~= nil then
        values.score = values.points
        values.points = nil
    elseif from == 1 and values.visits == nil then
        values.visits = 0
    end
    return values
end }
```

For Rust keep `version = 2` and omit `migration`. Append this to the Probe crate beside the script export.

```rust
use rve_sdk::{Params, Value};

fn migrate(from: u32, mut values: Params) -> Result<Params, String> {
    if from == 0 {
        if let Some(points) = values.remove("points") {
            values.insert("score".into(), points);
        }
    } else if from == 1 {
        values.entry("visits".into()).or_insert(Value::Int(0));
    }
    Ok(values)
}
rve_sdk::export_save_migration!(migrate);
```

## Pitfalls

Returning only changed keys drops unrelated data. Test every intermediate version and choose exactly one migration language. A flush request cannot rescue a failed transaction.

## See also

[Lua API](lua/README.md) · [Rust save API](rust/saves.md)
