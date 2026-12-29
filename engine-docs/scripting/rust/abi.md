# Rust library compatibility

Use the SDK export macros to expose a heavy script library to the player, editor and server.

## Concepts

The package version identifies a release. The ABI version identifies the binary contract used to load a dynamic library. This SDK emits script ABI 43. ABI 38 appends nullable `physics_get_ccd` and `physics_set_ccd` callbacks to `RveHost`. Codes 0, 1 and 2 mean auto, off and on. The script descriptor retains its ABI 37 layout and the rigid body value is unchanged. The loader accepts versions 3 through 43 inclusive. ABI 34 appends the fog callbacks in the order `fog_get`, `fog_set`, `fog_get_quality`, `fog_set_quality`. ABI 35 appends `scene_wind` and `scene_set_wind` after that prefix. Rebuild wind scripts with ABI 35 or newer. ABI 36 appends `nav_find_path`, which writes up to `RVE_NAV_MAX_POINTS` (256) points and returns an `RVE_NAV_*` code. ABI 37 appends `physics_get_joint`, `physics_set_joint` and `physics_remove_joint` to the host table and the `joint_break` callback to the script descriptor. Libraries built with ABI 36 or older keep working without joints. ABI 39 appends `spline_get`, `spline_set`, `spline_remove`, `spline_edit_point`, `spline_length` and `spline_sample` to the host table and leaves the descriptor unchanged. Libraries built with ABI 37 through 40 keep working, including `joint_break`. Versions 28 through 36 share the same descriptor layout. Save migration uses a separate ABI, version 1.

ABI 40 appends nullable `terrain_sample` and `terrain_is_loaded` callbacks immediately after `spline_sample`. The ABI 39 host prefix and ABI 37 script descriptor are unchanged. To use [terrain queries](terrain.md), build with `rve-sdk` 0.40.0 and update the runtime together. Older loaders reject ABI 40 libraries. Missing callbacks yield `TerrainError::Unavailable`.

Both functions take the call context, object handle and two `f64` world coordinates. The sample function also takes `u32` flags (bit 0 allows approximation) and a writable `RveTerrainSample` pointer. It only writes on success. The output contains `f64` height, three `f64` normal components, `u32` flags (bit 0 marks approximation), a `u32` count and eight inline `RveTerrainLayer` slots (`u32` ID and `f64` weight). Read only the counted prefix. Status codes are 0 success, 1 outside, 2 not loaded, 3 invalid object, 4 invalid point, 5 unavailable and 6 invalid argument. The readiness query maps missing and outside data to false.

ABI 41 appends nullable `spline_mesh_get`, `spline_mesh_set`, `trail_get`, `trail_set`, `trail_add_point` and `trail_command` after `terrain_is_loaded` and leaves the descriptor unchanged. To use [ribbons and trails](ribbons.md), build with `rve-sdk` 0.41.0 or newer and update the runtime together. Older loaders reject ABI 41 libraries. Missing callbacks yield `RibbonError::Unavailable`.

SDK 0.42.0 emits ABI 42. It adds 15 nullable callbacks after `trail_command` for [object positions and spawn](world-and-objects.md#precise-positions-in-metres), contact points, paths, physics queries, spline samples, trails, clip playback and voice placement. Existing payloads, the by-value collision event and script descriptor retain their layouts. A missing callback returns the method’s unavailable result. Older hosts reject ABI 42 at load time. Rebuild new modules with a matching SDK and runtime. Save migration remains ABI 1.

New C payloads use `RveSpawnOptions64`, `RveRaycastHit64`, `RveSplineSample64` and `RveAudioPlayExParams64`. Local and world positions use three doubles. Directions and dimensions remain single precision. Ray hit and overlap buffers report the full count and write at most the supplied capacity. A null buffer is valid for a zero-capacity count query. Navigation requires a writable buffer and count, and returns `RVE_NAV_PATH_TOO_LONG` without writing a partial path when capacity is insufficient.

ABI 43 appends nullable `character_command`, `emit_noise`, `character_frame`, `npc_status`, `observation` and `character_event` after `audio_set_voice_position64`. The ABI 42 host prefix and ABI 37 descriptor are unchanged. ABI 42 libraries still load. To use [native characters and sensors](characters.md), build with `rve-sdk` 0.43.0 and use a runtime that accepts ABI 43. Older loaders reject ABI 43 libraries. Missing callbacks yield `CharacterError::Unavailable`.

**Rebuild experimental character libraries that reported ABI 42** with `rve-sdk` 0.43.0 before loading them. Their character callbacks occupied the slots assigned to precise position queries in ABI 42. The version number alone cannot distinguish those builds.

**Rebuild experimental spline libraries that reported ABI 38** with `rve-sdk` 0.39.0 before loading them. Those builds placed spline callbacks in the slots used by CCD in the released ABI 38 layout. The loader cannot distinguish the two layouts by version number.

**Rebuild experimental terrain libraries that reported ABI 39** with `rve-sdk` 0.40.0 before loading them. Those builds put terrain queries in the first two slots reserved for splines in the published ABI 39. The loader cannot distinguish these layouts by version number. Published ABI 39 spline libraries remain compatible.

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

### Copy borrowed strings and parameters

Use these helpers in a custom ABI adapter when script data must outlive the callback. Place them alongside Probe in `Scripts/src/lib.rs`.

```rust
use rve_sdk::abi::{RveParamEntry, RveParams, RveStr, RveValue};
use rve_sdk::{Params, Value, ValueError};

fn copy_label(label: &str) -> Result<String, std::str::Utf8Error> {
    let raw = RveStr::from_str_ref(label);
    // SAFETY: label stays readable until the copy completes.
    unsafe { raw.to_str().map(str::to_owned) }
}

fn default_texture() -> Result<Value, ValueError> {
    let asset = RveValue::static_asset("textures/marker.png");
    // SAFETY: the constructor sets the tag and the path is static.
    unsafe { asset.into_owned() }
}

fn marker_defaults() -> Result<Params, ValueError> {
    let entries = [
        RveParamEntry { key: RveStr::from_static("visible"), value: RveValue::boolean(true) },
        RveParamEntry { key: RveStr::from_static("opacity"), value: RveValue::float(0.8) },
        RveParamEntry { key: RveStr::from_static("label"), value: RveValue::static_string("Exit") },
    ];
    let raw = RveParams { entries: entries.as_ptr(), len: entries.len() };
    // SAFETY: entries live through the call, tags match and all strings are static.
    unsafe { raw.into_owned() }
}
```

## Pitfalls

If loading fails with `script library has no rve_script_module entry point`, check the selected library and export invocation. For `script ABI version … is unsupported`, rebuild with the SDK shipped with the target runtime and replace the deployed library. Changing a version number by hand cannot make incompatible layouts safe.

## See also

[Getting started](getting-started.md) · [Script callbacks](script-trait.md)
