# Runtime control of scene rendering

Change existing components from scripts without editing the source scene. For cameras see [camera controls](cameras.md).

## Reference

Call Lua methods with `object:method(...)`. Rust methods on `Object` take `ctx: &Context<'_>` for reads or `ctx: &mut Context<'_>` for writes. Missing components generally return nil or None on read. Lua writes return true on success, false for stale objects and can raise errors for missing components or invalid values. Rust component writes return `Result<(), ComponentError>` with `Unavailable` for missing host support or `Rejected` for refused changes.

| Lua | Rust | Data and behavior |
|---|---|---|
| `get_light()`, `set_light(table)` | `light(ctx, kind)`, `set_light(ctx, kind, &state)` | [Light fields](lighting-and-environment.md) plus object `enabled`. Lua returns kind directional, point or spot and uses `inner_angle`, `outer_angle` in degrees. Patch the same kind. Rust uses `LightKind::{Directional, Point, Spot}` and `RveLightState` with degree suffixes. |
| `get_environment()`, `set_environment(table)` | `environment(ctx)`, `set_environment(ctx, &state)` | `intensity` and optional procedural `sky` with sky fields. Rust `RveEnvironmentState.has_sky` controls writing `RveProceduralSky`. |
| `is_visible()`, `set_visible(bool)` | `mesh_visible(ctx)`, `set_mesh_visible(ctx, bool)` | Boolean mesh visibility. Hiding removes the mesh from the frame. |
| `set_material(path)` | `set_material_path(ctx, path: &str)` | Replace every mesh part with a declared virtual `.rvemat` path. |
| `set_material_params(table)` | `set_mesh_material_params(ctx, &params)` | Optional RGB base_color, metallic and roughness in 0…1, nonnegative RGB emissive. Rust `RveMeshMaterialParams` requires corresponding `has_*` flags. |
| `set_material_params({wetness=w, ripple_strength=r})` | `set_mesh_wetness(ctx, w)`, `set_mesh_ripple_strength(ctx, r)` | Finite f32 values clamp to 0…1 on Lit parts. Ripples require wetness. |
| `get_lod()`, `set_lod_distances(distances, cull_distance)` | `lod(ctx)`, `set_lod(ctx, &[f32], Option<f32>)` | Lua table with distances and optional cull_distance, Rust tuple with Vec and Option (read up to 16 levels). One positive finite distance per level, strictly increasing. Optional cull must exceed last distance. |
| `particles_is_playing()`, `particles_play()`, `particles_stop()` | `particles_playing(ctx)`, `set_particles_playing(ctx, bool)` | Boolean spawning state. Existing particles continue after stop. |
| `particles_restart()`, `particles_emit(count)` | `restart_particles(ctx)`, `emit_particles(ctx, count: u32)` | Restart cycle or emit 1…4096 particles in a burst. |

## Examples

Use the [outdoor rig](lighting-and-environment.md). Save the following as `Assets/scripts/night.lua`, declare `/scripts/night.lua` in scene assets and add `[[objects.lite_scripts]]` with `path = "/scripts/night.lua"` to the lamp object.

```lua
local Script = {}
function Script:on_start()
    local lamp = rve.find("lamp")
    if lamp then lamp:set_light({intensity = 50}) end
end
return Script
```

In a Rust guest module call `brighten(ctx)` from the start callback.

```rust
fn brighten(ctx: &mut rve_sdk::Context<'_>) {
    use rve_sdk::LightKind;
    if let Some(lamp) = ctx.find("lamp") {
        if let Some(mut light) = lamp.light(ctx, LightKind::Point) {
            light.intensity = 50.0;
            let _ = lamp.set_light(ctx, LightKind::Point, &light);
        }
    }
}
```

For rain, give a Lit mesh the ID `road` and use this replacement Lua script.

```lua
local Script = {}
function Script:on_start()
    local sky = rve.find("sky")
    if sky then sky:set_environment({intensity = 0.3}) end
    local road = rve.find("road")
    if road then
        road:set_material_params({wetness = 0.9, ripple_strength = 0.5})
    end
end
return Script
```

Call this Rust equivalent from the start callback.

```rust
fn rain(ctx: &mut rve_sdk::Context<'_>) {
    if let Some(sky) = ctx.find("sky") {
        if let Some(mut state) = sky.environment(ctx) {
            state.intensity = 0.3;
            let _ = sky.set_environment(ctx, &state);
        }
    }
    if let Some(road) = ctx.find("road") {
        let _ = road.set_mesh_wetness(ctx, 0.9);
        let _ = road.set_mesh_ripple_strength(ctx, 0.5);
    }
}
```

## See also

[Lua](../scripting/lua/README.md) · [Rust](../scripting/rust/README.md) · [Materials](materials.md)
