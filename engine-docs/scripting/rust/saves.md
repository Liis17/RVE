# Save data

Use stable keys and match the stored variant. A missing key produces Ok(None). See [schema upgrades](../saves-and-migrations.md) before changing types.

## Concepts

Save keys belong to the game. Use stable names across releases and migrate old values before gameplay starts.

## Reference

### SaveError

Failure of a save operation.

```rust
use rve_sdk::ValueError;

pub enum SaveError {
    /// The host does not provide save callbacks.
    Unavailable,
    /// The host rejected the key, value, or current callback phase.
    Rejected,
    /// The host returned a malformed value.
    InvalidValue(ValueError),
}
```

### Save

Call-scoped save-data access from `Context::save`.

```rust
pub struct Save<'a> {
    // opaque
}
```

### Save::get

Reads a value, returning `None` when the key does not exist.

```rust
pub fn get(&self, key: &str) -> Result<Option<Value>, SaveError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `&str` | 1–128 UTF-8 bytes, no control characters |

### Save::set

Stages a value write for this script callback's transaction.

```rust
pub fn set(&self, key: &str, value: &Value) -> Result<(), SaveError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `&str` | 1–128 UTF-8 bytes, no control characters |
| `value` | `&Value` | Required |

### Save::delete

Removes a key. Returns `false` when it was not present.

```rust
pub fn delete(&self, key: &str) -> Result<bool, SaveError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `&str` | 1–128 UTF-8 bytes, no control characters |

### Save::has

Checks whether a key is present.

```rust
pub fn has(&self, key: &str) -> Result<bool, SaveError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `key` | `&str` | 1–128 UTF-8 bytes, no control characters |

### Save::keys

Returns save keys in sorted order.

```rust
pub fn keys(&self) -> Result<Vec<String>, SaveError>;
```

### Save::flush

Requests an atomic flush after this callback commits.

```rust
pub fn flush(&self) -> Result<(), SaveError>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script, Value};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.save().set("started", &Value::Bool(true));
    }
}
```

```rust
use rve_sdk::{Context, Script, Value};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Ok(Some(Value::Int(score))) = ctx.save().get("score") {
            ctx.log_info(format!("Score {score}"));
        }
    }
}
```

Retire a one-time tutorial checkpoint and inspect the remaining keys.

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

## Pitfalls

Only `Ok(None)` means a successful read found no value. Do not overwrite a failed read with a default. Staged writes can be discarded on callback failure.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
