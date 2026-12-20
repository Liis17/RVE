# Rust library compatibility

Use the SDK export macros to expose a heavy script library to the player, editor and server.

## Concepts

The package version identifies a release. The ABI version identifies the binary contract used to load a dynamic library. This SDK emits script ABI 33. The loader accepts versions 3 through 33 inclusive. Save migration uses a separate ABI, version 1.

## Reference

### export_scripts!

`rve_sdk::export_scripts! { "Name" => factory }`

| Input | Type | Default | Contract |
|---|---|---|---|
| Name | string literal | required | Match the heavy attachment name |
| factory | `fn(&Params) -> Result<Box<dyn Script>, String>` | required | One per registered script |

Invoke once at module scope. The macro generates the `rve_script_module` entry point, script descriptors and callback adapters. It produces items with no runtime return value. A factory returns an instance or an error explaining why creation failed.

### export_save_migration!

`rve_sdk::export_save_migration!(migrate);`

| Input | Type | Default | Contract |
|---|---|---|---|
| migrate | `fn(u32, Params) -> Result<Params, String>` | absent | Return the complete next version or an error |

The macro emits the optional `rve_save_migrate` entry point. An error stops migration. See [save versions](../saves-and-migrations.md).

## Examples

Use the [Probe project](getting-started.md). This minimal `Scripts/src/lib.rs` exports one script.

```rust
use rve_sdk::*;
struct Probe;
impl Script for Probe {}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Probe)) }
rve_sdk::export_scripts! { "Probe" => create }
```

For a project moving from version 0 to 1, set `version = 1` under `[save]`, omit the Lua migration path and append this independent export to the same file.

```rust
use rve_sdk::Params;

fn migrate(from: u32, mut values: Params) -> Result<Params, String> {
    if from == 0 {
        if let Some(score) = values.remove("points") {
            values.insert("score".into(), score);
        }
    }
    Ok(values)
}
rve_sdk::export_save_migration!(migrate);
```

## Pitfalls

If loading fails with `script library has no rve_script_module entry point`, check the selected library and export invocation. For `script ABI version … is unsupported`, rebuild with the SDK shipped with the target runtime and replace the deployed library. Changing a version number by hand cannot make incompatible layouts safe.

## See also

[Getting started](getting-started.md) · [Script callbacks](script-trait.md)
