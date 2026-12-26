# Rendering components

Control meshes, particles, lights, environments, volumetric fog and cameras through object methods.

## Concepts

Attach the script to the object that owns the component being changed. A camera controls projection, render settings and a post-process stack. Camera color and post-process exposure and tonemapping share state. The last write to a shared field wins.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/rendering.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

Component getters return a snapshot or nil. Setters take partial tables unless specified, preserve omitted fields and return success. Check for a live object and the matching component. Unsupported fields, invalid types or component constraints can raise errors.

- `object:is_visible() → boolean?`, `object:set_visible(boolean)`, `object:set_material(path)`, `object:set_material_params(fields)` control meshes. Fields are vectors `base_color`, `emissive` and numbers `metallic`, `roughness`, `wetness`, `ripple_strength`.
- `object:get_lod()` returns `distances` (numeric array) and optional `cull_distance`. `object:set_lod_distances(distances,cull_distance?)` supplies increasing switch distances and optional culling distance. For a group with `mode = "screen_size"` the getter returns nil and the setter raises an error.
- `object:particles_play()`, `object:particles_stop()`, `object:particles_restart()`, `object:particles_emit(count)` control emission (integer count). `object:particles_is_playing() → boolean?` reads playback.
- `object:get_light()`, `object:set_light(fields)` expose `enabled`, `shadows` (booleans), `color` (vector) and read-only `kind`. Directional (`directional`) adds `ambient` vector, `shadow_distance`, `shadow_cascades`. `point` and `spot` add `intensity`, `range`. Spot adds `inner_angle`, `outer_angle` in degrees.
- `object:get_environment()`, `object:set_environment(fields)` expose numeric `intensity` and optional `sky` with vectors `zenith_color`, `horizon_color`, `ground_color` and numbers `sun_size_deg`, `sun_intensity`.
- `object:get_fog()`, `object:set_fog(fields)` expose volumetric fog. Vectors `size`, `color`, `wind`, numbers `edge_softness`, `height_falloff`, `density`, `opacity`, `noise_scale`, `noise_strength`, `turbulence`, `scattering`, `anisotropy`, boolean `receive_shadows` and string `quality` (`global`, `low`, `medium`, `high`) have the limits of the [component](../../scenes/components.md#volumetric_fog).
- `rve.graphics.get_fog_quality() → string`, `rve.graphics.set_fog_quality(quality)` control the device-wide fog level.

### Camera

`object:activate_camera() → boolean` selects a camera. `object:get_camera_settings()`, `object:set_camera_settings(fields)` use sections `projection` (degrees `fov_deg`, `near`, `far`), `render` (`render_scale`, RGB array `clear_color`, `anti_aliasing` of `none`, `fxaa`, `taa`, `fsr`, `dlss`) and `color` (`exposure_ev`, `tonemapper` of `aces`, `neutral`, `none`).

`object:screen_shader_count() → integer?`, `object:screen_shader(index) → table?`, `object:set_screen_shader(index,fields)` address one-based slots. `enabled` is boolean. Replacing `params` takes up to 16 finite numbers and zero-fills the remainder.

`object:get_post_process()`, `object:set_post_process(fields)` use these nested tables. Each has boolean `enabled`. Other fields are numeric unless specified. RGB arrays have exactly three numbers.

| Section | Fields |
|---|---|
| exposure | mode (manual or auto), ev, min_ev, max_ev, speed_up, speed_down, low_percent, high_percent |
| tonemapping | tonemapper as above |
| bloom | intensity, threshold, knee, scatter, tint (RGB) |
| ambient_occlusion | radius, intensity, falloff, quality (low, medium, high) |
| color_grading | temperature, tint, contrast, saturation, lift, gamma, gain (last three RGB) |
| vignette | intensity, smoothness, roundness, color (RGB) |
| chromatic_aberration | intensity |
| film_grain | intensity, response |
| depth_of_field | focus_distance, aperture, focal_length_mm, max_blur_px |
| motion_blur | shutter_angle_deg, samples (integer), max_blur_px |

Omitted settings keep their current values. Use finite numbers within these bounds.

| Section | Limits |
|---|---|
| Projection and render | 0 < fov_deg < 180, 0 < near < far, 0 < render_scale ≤ 1 |
| Directional light | shadow_cascades is an integer from 1 to 4 |
| Exposure | EV values −16 to 16, min_ev ≤ max_ev, positive speeds, 0 ≤ low_percent < high_percent ≤ 100 |
| Bloom | Nonnegative intensity and threshold, knee and scatter 0–1 |
| Ambient occlusion | Positive radius, intensity 0–4, falloff 0–1 |
| Color grading | Temperature, tint and lift −1 to 1, contrast and saturation 0–2, gamma 0.001–4, gain 0–4 |
| Vignette, chromatic aberration and film grain | Numeric fields and RGB channels 0–1 |
| Depth of field | Positive focus distance, aperture and focal length, nonnegative blur radius |
| Motion blur | Shutter angle above 0 through 360 degrees, 4–32 samples, nonnegative blur radius |

## Reference

### object:is_visible

`self.object:is_visible()`

No parameters.

Returns the mesh visibility boolean. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:is_visible())
end
return S
```

### object:get_light

`self.object:get_light()`

No parameters.

Returns settings for the light kind. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local l = self.object:get_light()
  if l then
    rve.log(l.kind,l.color.x,l.shadows)
    if l.kind == "directional" then rve.log(l.ambient.y,l.shadow_distance,l.shadow_cascades)
    else rve.log(l.intensity,l.range) end
    if l.kind == "spot" then rve.log(l.inner_angle,l.outer_angle) end
  end
end
return S
```

### object:get_environment

`self.object:get_environment()`

No parameters.

Returns the environment intensity and optional procedural sky. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local e = self.object:get_environment()
  if e and e.sky then
    local s = e.sky
    rve.log(s.zenith_color.x,s.horizon_color.y,s.ground_color.z,s.sun_size_deg,s.sun_intensity)
  end
end
return S
```

### object:get_fog

`self.object:get_fog()`

No parameters.

Returns every volumetric fog field. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local f = self.object:get_fog()
  if f then
    rve.log(f.size.x,f.size.y,f.size.z,f.edge_softness,f.height_falloff)
    rve.log(f.color.x,f.density,f.opacity,f.quality,f.receive_shadows)
    rve.log(f.wind.x,f.turbulence,f.noise_scale,f.noise_strength,f.scattering,f.anisotropy)
  end
end
return S
```

### rve.graphics.get_fog_quality

`rve.graphics.get_fog_quality()`

No parameters.

Returns the device-wide fog level, `"off"`, `"low"`, `"medium"` or `"high"`. A change made earlier in the same callback is visible.

```lua
local S = {}
function S:on_start()
  rve.log(rve.graphics.get_fog_quality())
end
return S
```

### object:get_lod

`self.object:get_lod()`

No parameters.

Returns the switch array and optional culling distance. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local l = self.object:get_lod()
  if l then rve.log(#l.distances,l.cull_distance) end
end
return S
```

### object:particles_is_playing

`self.object:particles_is_playing()`

No parameters.

Returns the particle playback flag. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:particles_is_playing())
end
return S
```

### object:get_camera_settings

`self.object:get_camera_settings()`

No parameters.

Returns projection, render and color tables. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local c = self.object:get_camera_settings()
  if c then
    rve.log(c.projection.fov_deg,c.projection.near,c.projection.far)
    rve.log(c.render.render_scale,c.render.clear_color[1],c.render.anti_aliasing)
    rve.log(c.color.exposure_ev,c.color.tonemapper)
  end
end
return S
```

### object:get_post_process

`self.object:get_post_process()`

No parameters.

Returns all effect tables including disabled ones. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local p = self.object:get_post_process()
  if p then
    local e = p.exposure
    rve.log(e.mode,e.ev,e.min_ev,e.max_ev,e.speed_up,e.speed_down,e.low_percent,e.high_percent)
    rve.log(p.tonemapping.tonemapper,p.chromatic_aberration.intensity)
    local b = p.bloom
    rve.log(b.threshold,b.knee,b.scatter,b.tint[1])
    local a = p.ambient_occlusion
    rve.log(a.radius,a.falloff,a.quality)
    local g = p.color_grading
    rve.log(g.temperature,g.tint,g.contrast,g.saturation,g.lift[1],g.gamma[1],g.gain[1])
    rve.log(p.vignette.smoothness,p.vignette.roundness,p.film_grain.response)
    local d = p.depth_of_field
    rve.log(d.focus_distance,d.aperture,d.focal_length_mm,d.max_blur_px)
    rve.log(p.motion_blur.samples,p.motion_blur.shutter_angle_deg)
  end
end
return S
```

### object:screen_shader_count

`self.object:screen_shader_count()`

No parameters.

Returns the integer slot count. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:screen_shader_count())
end
return S
```

### object:screen_shader

`self.object:screen_shader(index)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| index | integer | Required | One-based slot |

Returns enabled and params or nil for an absent slot. Invalid index types raise errors. Returns nil for a dead object or missing component.

```lua
local S = {}
function S:on_start()
  local s = self.object:screen_shader(1)
  if s then rve.log(s.enabled,s.params[1]) end
end
return S
```

### object:set_visible

`self.object:set_visible(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Returns true after changing mesh visibility. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_visible(false)
end
return S
```

### object:set_material

`self.object:set_material(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| path | string | Required | Virtual .rvemat path |

Returns true after assigning a material asset. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_material("/materials/gold.rvemat")
end
return S
```

### object:set_material_params

`self.object:set_material_params(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after patching mesh material values. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_material_params({emissive={x=0,y=0,z=0},metallic=0.5,roughness=0.4,wetness=0.5,ripple_strength=0.75,base_color={x=0.2,y=0.4,z=0.6}})
end
return S
```

### object:set_light

`self.object:set_light(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after updating a light. This example targets a point light. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_light({intensity=3,color={x=0,y=1,z=0},enabled=true})
end
return S
```

### object:set_environment

`self.object:set_environment(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after updating environment or sky settings. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_environment({intensity=2,sky={sun_size_deg=2}})
end
return S
```

### object:set_fog

`self.object:set_fog(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after updating volumetric fog. Dead objects return false. Missing components, unknown fields or invalid settings raise errors and change nothing.

```lua
local S = {}
function S:on_start()
  self.object:set_fog({density=0.3,wind={x=1.5,y=0,z=0},quality="low"})
end
return S
```

### rve.graphics.set_fog_quality

`rve.graphics.set_fog_quality(quality)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| quality | string | Required | off, low, medium or high |

Changes the device-wide fog level until the player exits or editor Play stops. Off hides every volume. Returns no value. Other names raise errors. See [volumetric fog](../../rendering/volumetric-fog.md#fogquality).

```lua
local S = {}
function S:on_start()
  rve.graphics.set_fog_quality("low")
end
return S
```

### object:set_lod_distances

`self.object:set_lod_distances(distances, cull_distance)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| distances | number[] | Required | Increasing finite switch distances |
| cull_distance | number | nil | Beyond final switch |

Returns true after replacing the switches. This example uses two levels. Dead objects return false. Missing components, a group with `mode = "screen_size"` or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_lod_distances({20},80)
end
return S
```

### object:particles_play

`self.object:particles_play()`

No parameters.

Requests playback and returns true. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:particles_play()
end
return S
```

### object:particles_stop

`self.object:particles_stop()`

No parameters.

Requests a stop and returns true. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:particles_stop()
end
return S
```

### object:particles_restart

`self.object:particles_restart()`

No parameters.

Requests a restart and returns true. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:particles_restart()
end
return S
```

### object:particles_emit

`self.object:particles_emit(count)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| count | integer | Required | 1–4096 |

Queues a burst from the object's place at the end of the current tick and returns true. See [a burst between two points](../../rendering/scene-controls.md#a-burst-between-two-points) for a line of debris. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:particles_emit(32)
end
return S
```

### object:activate_camera

`self.object:activate_camera()`

No parameters.

Selects the active camera and returns true on success. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:activate_camera()
end
return S
```

### object:set_camera_settings

`self.object:set_camera_settings(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after patching camera sections. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_camera_settings({projection={fov_deg=70,near=0.1,far=500},render={render_scale=0.8,clear_color={0,0,0},anti_aliasing="fxaa"},color={exposure_ev=1,tonemapper="aces"}})
end
return S
```

### object:set_post_process

`self.object:set_post_process(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after applying effect patches. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_post_process({bloom={enabled=true,intensity=2},exposure={ev=1.5}})
end
return S
```

### object:set_screen_shader

`self.object:set_screen_shader(index, fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| index | integer | Required | One-based slot |
| fields | table | Required | Partial update using the fields above |

Returns true after patching an existing slot. Dead objects return false. Missing components or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  if (self.object:screen_shader_count() or 0)>0 then
    self.object:set_screen_shader(1,{enabled=false,params={0.25,0.75}})
  end
end
return S
```

## Examples

Save as `Assets/scripts/rendering1.lua` and attach [as a lite script](lifecycle.md). Attach to a mesh.

```lua
local S = {}
function S:on_start()
  self.object:set_visible(true)
end
return S
```

Save as `Assets/scripts/rendering2.lua` and attach [as a lite script](lifecycle.md). Attach to a camera to enable bloom.

```lua
local S = {}
function S:on_start()
  local c = self.object
  if c:get_post_process() then
    c:set_post_process({bloom={enabled=true,intensity=0.2}})
    c:activate_camera()
  end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let obj = ctx.object();
        if let Some(v) = obj.mesh_visible(ctx) {
            if let Err(e) = obj.set_mesh_visible(ctx, !v) {
                ctx.log_warn(e.to_string());
            }
        }
    }
}
```

## Pitfalls

Scene light and sky colors use x, y and z. Camera clear color and post-process RGB fields use three-element arrays. Preserve all shader parameters you still need when replacing the array. For LOD, provide the complete switch list for the existing levels.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
