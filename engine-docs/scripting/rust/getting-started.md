# Creating a Rust script crate

A project has one heavy script crate. Its dynamic library registers named factories. Each attachment gets its own instance.

## Concepts

Set `heavy_scripts = "Scripts"` at the top of `project.rveproject` before any tables. The directory must be inside the project. Use the editor's Build permission only for trusted projects. Building can run arbitrary Rust code. The SDK supplies the toolchain and the project-local SDK dependency. Keep that generated copy separate from your script sources.

The editor needs the library for Play when a scene or prefab uses heavy scripts. Rebuild after changing Rust code. During packaging, `rve-build` stages the SDK crate in `.rve/sdk/rve-sdk`, builds the configured manifest with Cargo (adding `--release` for release builds), loads the native library and checks referenced script names. Build for the target platform. A Windows DLL cannot be used as a macOS dynamic library.

## Reference


### export_scripts!

`export_scripts! { "Name" => factory, "Other" => other_factory { speed: f32 = 1.0 } }` defines the library's `rve_script_module` entry point. Invoke once. Each factory has signature `fn(&Params) -> Result<Box<dyn Script>, String>`. Return an error with the reason if construction fails.

### script_module!

`script_module! { "Name" => factory } -> &'static abi::RveModule` accepts the same list and returns a process-lifetime table without exporting a symbol. Use it to inspect registration independently of loading a library.

### export_save_migration!

`export_save_migration!(migrate)` defines `rve_save_migrate` once. See [migrations](../saves-and-migrations.md) for the function contract.

### VERSION

`VERSION` identifies the SDK package. The current loader accepts module ABI versions 3 through 41 inclusive and checks layout compatibility. Migration ABI version is 1. Rebuild with the matching SDK if loading fails. A missing callback on an older host can disable individual operations.

Omit the entire parameter block for unchecked parameters. With a schema the host fills defaults and rejects unknown keys, wrong types and out-of-range numbers before construction. A numeric declaration accepts an inclusive range after the default. Append a quoted editor label after the range or default. Use these declaration forms inside a block.

```rust
use rve_sdk::{Params, Script, export_scripts};

struct Pilot;
impl Script for Pilot {}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Pilot))
}

export_scripts! {
    "Pilot" => create {
        enabled: bool = true,
        count: i64 = 2,
        speed: f32 = 1.0 (0.0..=5.0) "Speed",
        weight: f64 = 0.5,
        title: &str = "Pilot",
        axis: [f32; 3] = [0.0, 1.0, 0.0],
        target: Option<Object> = None,
        body: component(rigid_body) = None,
        texture: Asset = "/textures/icon.png",
        mode: enum("idle", "run"),
        tint: Color = [0.1, 0.2, 0.3],
        weights: Vec<f32> = [],
    }
}
```

The enum defaults to its first entry. Arrays start empty. Object and component references start unset. Float parameters arrive as `Value::Float(f64)`. Use [Value and Params](script-trait.md) to inspect the owned data.

## Examples

Use this `Scripts/Cargo.toml` for both examples.

```toml
[workspace]

[package]
name = "game-scripts"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]
path = "src/lib.rs"

[dependencies]
rve-sdk = { path = "../.rve/sdk/rve-sdk" }
```

### Probe

Put this in `Scripts/src/lib.rs`. Add the attachment below under an existing `[[objects]]` in the active scene. Play should log once when the object starts.

```rust
use rve_sdk::*;

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info("Probe started");
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Probe))
}

rve_sdk::export_scripts! { "Probe" => create }
```

```toml
[[objects.heavy_scripts]]
name = "Probe"
```

### Rotating display

Replace the Rust file with this implementation and change the attachment name to `Spin`. The initial speed comes from the schema. Adjust the speed in the editor before Play.

```rust
use rve_sdk::*;

struct Spin(f32);

impl Script for Spin {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        let yaw = &mut ctx.transform.rotation_deg[1];
        *yaw = (*yaw + dt * self.0).rem_euclid(360.0);
    }
}

fn create(params: &Params) -> Result<Box<dyn Script>, String> {
    match params.get("speed") {
        Some(Value::Float(speed)) => Ok(Box::new(Spin(*speed as f32))),
        _ => Err("Expected a floating-point speed".into()),
    }
}

rve_sdk::export_scripts! {
    "Spin" => create {
        speed: f32 = 30.0 (-180.0..=180.0) "Degrees per second",
    }
}
```

## Pitfalls

The factory copies speed into private state. If another script must edit it while running, implement the property hooks or read the default property store on update. Never let a borrowed context escape its callback. Aborting panics terminate the process.

## See also

[SDK index](README.md) · [Lifecycle](../lifecycle.md)
