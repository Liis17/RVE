# Runtime control of scene rendering

Change existing components from scripts without editing the source scene. For cameras see [camera controls](cameras.md). For `get_fog`, `set_fog` and device-wide fog quality see [volumetric fog](volumetric-fog.md#get_fog--fog).

## Concepts

Resolve IDs in the current scene. Read a component before editing it to preserve unrelated fields. A Lua patch changes only supplied fields. Rust light and environment writes carry complete state.

## Reference

Call Lua methods with `object:method(...)`. Rust methods on `Object` take `ctx: &Context<'_>` for reads or `ctx: &mut Context<'_>` for writes. Missing components generally return nil or None on read. Lua writes return true on success, false for stale objects and can raise errors for missing components or invalid values. Rust component writes return `Result<(), ComponentError>` with `Unavailable` for missing host support or `Rejected` for refused changes.

### get_light / light

`object:get_light()` · `object.light(ctx, kind)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Light table / RveLightState. Lua searches directional, point, then spot. Rust selects LightKind::Directional, Point or Spot. |

Returns the indicated value or `nil` / `None` when unavailable.

### set_light / set_light

`object:set_light(table)` · `object.set_light(ctx, kind, &state)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `table` | Update an existing light of the same kind. Use a Lua patch or a complete RveLightState and matching LightKind. The enabled flag controls the object. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### get_environment / environment

`object:get_environment()` · `object.environment(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Environment table / RveEnvironmentState with intensity and optional procedural sky. |

Returns the indicated value or `nil` / `None` when unavailable.

### set_environment / set_environment

`object:set_environment(table)` · `object.set_environment(ctx, &state)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `table` | Patch nonnegative intensity or procedural sky. Rust takes RveEnvironmentState with has_sky and RveProceduralSky. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### is_visible / mesh_visible

`object:is_visible()` · `object.mesh_visible(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Boolean mesh visibility flag. A visible mesh may still be outside the view. |

Returns the indicated value or `nil` / `None` when unavailable.

### set_visible / set_mesh_visible

`object:set_visible(bool)` · `object.set_mesh_visible(ctx, bool)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `bool` | Boolean. False excludes the mesh from rendering. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### set_material / set_material_path

`object:set_material(path)` · `object.set_material_path(ctx, path)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `path` | String / &str. Declared virtual .rvemat path for every part. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### set_material_params / set_mesh_material_params

`object:set_material_params(table)` · `object.set_mesh_material_params(ctx, &params)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `table` | Lua patch / RveMeshMaterialParams. Supply base_color RGB, metallic or roughness in 0…1 or nonnegative emissive RGB. Set matching Rust has_* flags. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### set_material_params / set_mesh_wetness

`object:set_material_params({wetness=w})` · `object.set_mesh_wetness(ctx, w)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `{wetness=w}` | Finite number / f32 clamped to 0…1. Controls the Lit water film. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### set_material_params / set_mesh_ripple_strength

`object:set_material_params({ripple_strength=r})` · `object.set_mesh_ripple_strength(ctx, r)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `{ripple_strength=r}` | Finite number / f32 clamped to 0…1. Visible on wet Lit surfaces. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### get_lod / lod

`object:get_lod()` · `object.lod(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Table with distances and optional cull_distance / (Vec<f32>, Option<f32>). Rust reads up to 16 levels. |

Returns the indicated value or `nil` / `None` when unavailable. A group with [`mode = "screen_size"`](../scenes/components.md#lod_group) has no distances and also returns `nil` / `None`.

### set_lod_distances / set_lod

`object:set_lod_distances(distances, cull_distance)` · `object.set_lod(ctx, distances, cull_distance)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `distances, cull_distance` | Array / &[f32] of strictly increasing positive finite distances, one per level. Optional cull distance (nil / Option<f32>) must exceed the last. A group in `screen_size` mode rejects the call. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### particles_is_playing / particles_playing

`object:particles_is_playing()` · `object.particles_playing(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Boolean spawning state. Live particles can remain after spawning stops. |

Returns the indicated value or `nil` / `None` when unavailable.

### particles_play / set_particles_playing

`object:particles_play()` · `object.set_particles_playing(ctx, true)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Start spawning. Rust takes a Boolean. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### particles_stop / set_particles_playing

`object:particles_stop()` · `object.set_particles_playing(ctx, false)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Stop spawning and allow existing particles to expire. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### particles_restart / restart_particles

`object:particles_restart()` · `object.restart_particles(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Restart the emitter cycle. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

### particles_emit / emit_particles

`object:particles_emit(count)` · `object.emit_particles(ctx, count)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `count` | Integer / u32 in 1…4096. Emit a burst. |

Lua returns true on success, false for a stale object and can raise on invalid input or missing components. Rust returns `Result<(), ComponentError>` with `Unavailable` or `Rejected` on failure.

The burst starts from the object's place at the end of the current tick, even if the object moves again before the next rendered frame. All bursts of one emitter in one tick share that place: use one line per emitter per tick, or several emitters. Up to 64 different places wait for the next simulation step; further ones are dropped. Particles above the free capacity are dropped too.

## Examples

### A burst between two points

Use the `debris` object from [Debris along a line](../scenes/components.md#debris-along-a-line), without a parent. The segment is one metre long, so `scale.x` is the distance between the points.

```lua
local Script = {}
local function emit_line(object, a, b, count)
    local x, y, z = b.x - a.x, b.y - a.y, b.z - a.z
    local length = math.sqrt(x * x + y * y + z * z)
    if length < 0.001 then return end
    local t = object:get_transform()
    if not t then return end
    t.position = {x = (a.x + b.x) / 2, y = (a.y + b.y) / 2, z = (a.z + b.z) / 2}
    t.rotation = {x = 0, y = math.deg(math.atan(-z, x)), z = math.deg(math.asin(y / length))}
    t.scale = {x = length, y = 1, z = 1}
    object:set_transform(t)
    object:particles_emit(count)
end
function Script:on_start()
    emit_line(self.object, {x = -2, y = 0.1, z = -5}, {x = 2, y = 0.1, z = -7}, 60)
end
return Script
```

```rust
fn emit_line(
    ctx: &mut rve_sdk::Context<'_>,
    object: rve_sdk::Object,
    a: [f32; 3],
    b: [f32; 3],
    count: u32,
) {
    let [x, y, z] = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let length = (x * x + y * y + z * z).sqrt();
    if length < 0.001 {
        return;
    }
    let transform = rve_sdk::Transform {
        position: [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0, (a[2] + b[2]) / 2.0],
        rotation_deg: [0.0, (-z).atan2(x).to_degrees(), (y / length).asin().to_degrees()],
        scale: [length, 1.0, 1.0],
    };
    if object.set_transform(ctx, transform) {
        let _ = object.emit_particles(ctx, count);
    }
}
```

### Lights, weather and effects

Use the [outdoor rig](lighting-and-environment.md). Save the following as `Assets/scripts/night.lua`, declare `/scripts/night.lua` in scene assets and add `[[objects.lite_scripts]]` with `path = "/scripts/night.lua"` to the lamp object.

```lua
local Script = {}
function Script:on_start()
    local lamp = rve.find("lamp")
    if lamp and lamp:get_light() then lamp:set_light({intensity = 50}) end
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
    if sky and sky:get_environment() then sky:set_environment({intensity = 0.3}) end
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

For a reveal, use a mesh named `tower` with one LOD distance, a declared `/materials/gold.rvemat` and an emitter named `fire`. Attach this replacement script or call `reveal(ctx)` at startup.

```lua
local Script = {}
function Script:on_start()
    local t = rve.find("tower")
    if t and t:is_visible() ~= nil then
        t:set_visible(true)
        t:set_material("/materials/gold.rvemat")
        t:set_material_params({metallic = 0.9})
        local lod = t:get_lod()
        if lod and #lod.distances == 1 then t:set_lod_distances({20}, 80) end
    end
    local f = rve.find("fire")
    if f and f:particles_is_playing() ~= nil then
        if f:particles_is_playing() then f:particles_stop() end
        f:particles_restart()
        f:particles_play()
        f:particles_emit(12)
    end
end
return Script
```

```rust
fn reveal(ctx: &mut rve_sdk::Context<'_>) {
    if let Some(t) = ctx.find("tower") {
        if t.mesh_visible(ctx).is_some() {
            let _ = t.set_mesh_visible(ctx, true);
            let _ = t.set_material_path(ctx, "/materials/gold.rvemat");
            let params = rve_sdk::abi::RveMeshMaterialParams {
                has_metallic: true, metallic: 0.9, ..Default::default()
            };
            let _ = t.set_mesh_material_params(ctx, &params);
            if let Some((levels, _)) = t.lod(ctx) {
                if levels.len() == 1 { let _ = t.set_lod(ctx, &[20.0], Some(80.0)); }
            }
        }
    }
    if let Some(f) = ctx.find("fire") {
        if let Some(playing) = f.particles_playing(ctx) {
            if playing { let _ = f.set_particles_playing(ctx, false); }
            let _ = f.restart_particles(ctx);
            let _ = f.set_particles_playing(ctx, true);
            let _ = f.emit_particles(ctx, 12);
        }
    }
}
```

## Pitfalls

Check for nil explicitly when reading visibility or playback. False is a valid state. A material replacement affects every part, so use parameter overrides for a small surface change.

## See also

[Lua](../scripting/lua/README.md) · [Rust](../scripting/rust/README.md) · [Materials](materials.md)
