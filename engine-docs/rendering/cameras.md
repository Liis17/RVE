# Cameras and rendering scripts

A camera views the scene from its object's world transform. Use separate assets for perspective and [post-processing](post-processing.md).

## Concepts

A scene requires a camera. A single camera is selected automatically. With multiple cameras exactly one must have `active=true`.

## Reference

### `[objects.camera]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| active | bool | false | Initial selection |
| settings | string | absent | Declared .camerasettings path |
| far | number | inherited | Per-camera far clipping distance in scene units. Must be finite and greater than projection.near. Invalid values prevent loading the scene or applying its settings |
| post_process | string | absent | Declared .postprocess path |
| screen_shaders | array | empty | Up to four [slots](screen-shaders.md) |

In **Inspector → Camera**, edit **Far** to override the assigned projection for this camera only. **Reset** restores the asset value or 1000 without an asset. Runtime scripts can still change the projection. With **Scene → Overlays → Cameras and Lights** enabled, select the camera to see its frustum at full scale from the near plane to the far plane. Move back in Scene to see the distant corners.

For example, set **Far** to 25 for a room camera. For two cameras sharing a settings asset with a far plane of 500, set **Far** to 80 on the interior camera and leave the outdoor camera at 500. Changing the asset later affects only cameras that inherit its far plane.

### `[objects.camera.cursor]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| hide_on_start | bool | false | Hide pointer at startup |
| lock_on_start | bool | false | Request pointer lock at startup |

Under `[objects.camera]` set optional virtual paths `settings` and `post_process`. Both default to absent. Set `active=true` to select the initial camera (default false). Optional `[objects.camera.cursor]` has Boolean `hide_on_start` and `lock_on_start`, both false. The [screen shader list](screen-shaders.md) starts empty.

A `.camerasettings` file is TOML. Omitted fields use these defaults. Nonfinite numbers, unknown fields, invalid enum names and out-of-range values fail validation.

### `[projection]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| fov_deg | number | 60 | 0 < angle < 180 on the narrow side |
| near | number | 0.1 | Positive near clip distance |
| far | number | 1000 | Greater than near. Longer distances can include more objects |

### `[render]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| render_scale | number | 1 | (0,1] scales pixel work |
| clear_color | RGB | [0.1,0.1,0.12] | Nonnegative linear background |
| anti_aliasing | string | fxaa | none, fxaa, taa, fsr or dlss. See [costs](renderer-settings.md) |

### `[color]`

Legacy fallback without a post-process asset.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| exposure_ev | number | 0 | −16…16 stops |
| tonemapper | string | aces | aces, neutral or none for display mapping |

### Script controls

Lua calls use an object receiver. Rust calls use an `Object` and take `ctx: &Context<'_>` for reads or `ctx: &mut Context<'_>` for writes. Missing reads return Lua nil or Rust None. Writes return Boolean success. Invalid Lua arguments can raise errors. Changes affect runtime state.

### active_camera / active_camera

`rve.active_camera()` · `ctx.active_camera()`

| Input | Type, default and limits |
|---|---|
| Context | Current script context. Required. |
| Result or action | Active camera object / Object. |

Returns the indicated value or `nil` / `None` when unavailable.

### activate_camera / activate_camera

`object:activate_camera()` · `object.activate_camera(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Select the receiver as the active view. |

Rust returns false on rejection. Lua returns false for stale handles and can raise on rejected writes. Both return true on success.

### get_camera_settings / camera_settings

`object:get_camera_settings()` · `object.camera_settings(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Nested settings table / flat CameraSettings. |

Returns the indicated value or `nil` / `None` when unavailable.

### set_camera_settings / set_camera_settings

`object:set_camera_settings(table)` · `object.set_camera_settings(ctx, settings)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `table` | Patch projection, render or color in Lua. Supply a complete CameraSettings by value in Rust. Use the asset limits above. |

Rust returns false on rejection. Lua returns false for stale handles and can raise on rejected writes. Both return true on success.

### get_post_process / post_process

`object:get_post_process()` · `object.post_process(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Nested effect table / RvePostProcessSettings with flat fields. |

Returns the indicated value or `nil` / `None` when unavailable.

### set_post_process / set_post_process

`object:set_post_process(table)` · `object.set_post_process(ctx, &post)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `table` | Lua effect patch / complete RvePostProcessSettings. Use the [profile limits](post-processing.md) and 0 or 1 for Rust effect flags. |

Rust returns false on rejection. Lua returns false for stale handles and can raise on rejected writes. Both return true on success.

### screen_shader_count / screen_shader_count

`object:screen_shader_count()` · `object.screen_shader_count(ctx)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| Result or action | Slot count including disabled shaders, integer / u32 from 0 to 4. |

Returns the indicated value or `nil` / `None` when unavailable.

### screen_shader / screen_shader

`object:screen_shader(i)` · `object.screen_shader(ctx, i)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `i` | Slot table / RveScreenShaderState. Use an existing integer index (Lua 1…4, Rust u32 0…3). |

Returns the indicated value or `nil` / `None` when unavailable.

### set_screen_shader / set_screen_shader

`object:set_screen_shader(i, state)` · `object.set_screen_shader(ctx, i, &state)`

| Input | Type, default and limits |
|---|---|
| Receiver | Live object with the relevant component. Required. |
| `i, state` | Existing slot (Lua 1…4, Rust u32 0…3). Lua preserves omitted fields and zero-fills a supplied partial array. Rust replaces the whole state. Supply enabled (Boolean / u32 0 or 1) and params (up to 16 finite numbers / [f32; 16]) in a table / RveScreenShaderState. |

Rust returns false on rejection. Lua returns false for stale handles and can raise on rejected writes. Both return true on success.

## Examples

For a default view save this complete alternative as `Assets/cameras/portrait.camerasettings`.

```toml
[projection]
fov_deg = 60.0
```

For a minimal scene camera add `[[objects]]`, then `id = "camera"` and an empty `[objects.camera]` table on separate lines. For a portrait view use this scene entry instead.

```toml
[[assets]]
path = "/cameras/portrait.camerasettings"

[[objects]]
id = "camera"
[objects.transform]
position = [0.0, 1.5, 5.0]
[objects.camera]
active = true
settings = "/cameras/portrait.camerasettings"
[objects.camera.cursor]
hide_on_start = true
lock_on_start = true
```

Save `Assets/cameras/portrait.camerasettings`.

```toml
[projection]
fov_deg = 40.0
far = 150.0
[render]
anti_aliasing = "taa"
[color]
exposure_ev = -0.5
tonemapper = "neutral"
```

Declare `/scripts/look.lua` in `[[assets]]`. With the [two example slots](screen-shaders.md), attach `Assets/scripts/look.lua` as a Lite script to a scene object. This widens the view, adds bloom and disables the fringe.

```lua
local Script = {}
function Script:on_start()
    local cam = rve.active_camera()
    if not cam then return end
    if not cam:activate_camera() then return end
    if not cam:get_camera_settings() or not cam:get_post_process() then return end
    cam:set_camera_settings({projection = {fov_deg = 72}})
    cam:set_post_process({bloom = {enabled = true, intensity = 0.25}})
    if (cam:screen_shader_count() or 0) < 2 then return end
    local slot = cam:screen_shader(2)
    if slot then
        slot.enabled = false
        cam:set_screen_shader(2, slot)
    end
end
return Script
```

In a Rust guest module call `apply_look(ctx)` from the start callback.

```rust
fn apply_look(ctx: &mut rve_sdk::Context<'_>) {
    let Some(cam) = ctx.active_camera() else { return };
    if !cam.activate_camera(ctx) { return; }
    if let Some(mut settings) = cam.camera_settings(ctx) {
        settings.fov_deg = 72.0;
        cam.set_camera_settings(ctx, settings);
    }
    if let Some(mut post) = cam.post_process(ctx) {
        post.bloom_enabled = 1;
        post.bloom_intensity = 0.25;
        cam.set_post_process(ctx, &post);
    }
    if cam.screen_shader_count(ctx).unwrap_or(0) < 2 { return; }
    if let Some(mut slot) = cam.screen_shader(ctx, 1) {
        slot.enabled = 0;
        cam.set_screen_shader(ctx, 1, &slot);
    }
}
```

## Pitfalls

The LUT path and LUT intensity are asset settings outside the script post-process table. Lua slots start at 1, Rust slots at 0. A missing slot returns nil or None on read. Lua can raise an error on write and Rust returns false. Assign the shader and stage in the scene before trying to change parameters.

## See also

[Lua reference](../scripting/lua/README.md) · [Rust reference](../scripting/rust/README.md) · [Scenes](../scenes/README.md)
