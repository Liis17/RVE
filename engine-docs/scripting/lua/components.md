# Rendering components

Control meshes, particles, lights, environments and cameras through object methods.

## Reference

Component getters return a snapshot or nil. Setters take partial tables unless specified, preserve omitted fields and return success. Check for a live object and the matching component. Unsupported fields, invalid types or component constraints can raise errors.

- `object:is_visible() → boolean?`, `object:set_visible(boolean)`, `object:set_material(path)`, `object:set_material_params(fields)` control meshes. Fields are vectors `base_color`, `emissive` and numbers `metallic`, `roughness`, `wetness`, `ripple_strength`.
- `object:get_lod()` returns `distances` (numeric array) and optional `cull_distance`. `object:set_lod_distances(distances,cull_distance?)` supplies increasing switch distances and optional culling distance.
- `object:particles_play()`, `object:particles_stop()`, `object:particles_restart()`, `object:particles_emit(count)` control emission (integer count). `object:particles_is_playing() → boolean?` reads playback.
- `object:get_light()`, `object:set_light(fields)` expose `enabled`, `shadows` (booleans), `color` (vector) and read-only `kind`. Directional (`directional`) adds `ambient` vector, `shadow_distance`, `shadow_cascades`. `point` and `spot` add `intensity`, `range`. Spot adds `inner_angle`, `outer_angle` in degrees.
- `object:get_environment()`, `object:set_environment(fields)` expose numeric `intensity` and optional `sky` with vectors `zenith_color`, `horizon_color`, `ground_color` and numbers `sun_size_deg`, `sun_intensity`.

### Camera

`object:activate_camera() → boolean` selects a camera. `object:get_camera_settings()`, `object:set_camera_settings(fields)` use sections `projection` (degrees `fov_deg`, `near`, `far`), `render` (`render_scale`, RGB array `clear_color`, `anti_aliasing` of `none`, `fxaa`, `taa`, `fsr`, `dlss`) and `color` (`exposure_ev`, `tonemapper` of `aces`, `neutral`, `none`).

`object:screen_shader_count() → integer`, `object:screen_shader(index) → table?`, `object:set_screen_shader(index,fields)` address one-based slots. `enabled` is boolean. Replacing `params` takes up to 16 finite numbers and zero-fills the remainder.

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

## Examples

Save as `Assets/scripts/components1.lua` and attach [as a lite script](lifecycle.md). Attach to a mesh.

```lua
local S = {}
function S:on_start()
  self.object:set_visible(true)
end
return S
```

Save as `Assets/scripts/components2.lua` and attach [as a lite script](lifecycle.md). Attach to a camera to enable bloom.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
