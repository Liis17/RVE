# Cameras and rendering scripts

A camera views the scene from its object's world transform. Use separate assets for perspective and [post-processing](post-processing.md).

## Reference

A scene requires a camera. A single camera is selected automatically. With multiple cameras exactly one must have `active=true`.

Under `[objects.camera]` set optional virtual paths `settings` and `post_process`. Both default to absent. Set `active=true` to select the initial camera (default false). Optional `[objects.camera.cursor]` has Boolean `hide_on_start` and `lock_on_start`, both false. The [screen shader list](screen-shaders.md) starts empty.

A `.camerasettings` file is TOML. Omitted fields use these defaults. Nonfinite numbers, unknown fields, invalid enum names and out-of-range values fail validation.

| Section | Settings | Effect |
|---|---|---|
| `[projection]` | `fov_deg=60` strictly between 0 and 180, `near=0.1`, `far=1000`, 0 < near < far | FOV on the narrow side. Wider views and longer clip distances can include more objects. Keep near away from zero for depth precision. |
| `[render]` | `render_scale=1` in (0,1], `clear_color=[0.1,0.1,0.12]` nonnegative linear RGB, `anti_aliasing="fxaa"` | Background clear and [resolution and AA options](renderer-settings.md). Color alone adds no pass. |
| Legacy `[color]` | `exposure_ev=0` in −16…16, `tonemapper="aces"`, `"neutral"` or `"none"` | Manual exposure and curve when no post-process asset is assigned. |

### Script controls

Lua calls use an object receiver. Rust calls use an `Object` and take `ctx: &Context<'_>` for reads or `ctx: &mut Context<'_>` for writes. Missing reads return Lua nil or Rust None. Writes return Boolean success. Invalid Lua arguments can raise errors. Changes affect runtime state.

| Lua | Rust | Result |
|---|---|---|
| `rve.active_camera()` | `ctx.active_camera()` | Optional camera object |
| `cam:activate_camera()` | `cam.activate_camera(ctx)` | Select this camera |
| `cam:get_camera_settings()` | `cam.camera_settings(ctx)` | Nested settings table or optional flat `CameraSettings` |
| `cam:set_camera_settings(table)` | `cam.set_camera_settings(ctx, settings)` | Patch Lua sections or supply a complete Rust value |
| `cam:get_post_process()` | `cam.post_process(ctx)` | Effect table or optional `RvePostProcessSettings` |
| `cam:set_post_process(table)` | `cam.set_post_process(ctx, &post)` | Update effects. Rust uses flattened fields such as `bloom_enabled` (0/1) and `bloom_intensity`. |
| `cam:screen_shader_count()` | `cam.screen_shader_count(ctx)` | Optional slot count (Rust u32) |
| `cam:screen_shader(i)` | `cam.screen_shader(ctx, i)` | Optional table or `RveScreenShaderState` |
| `cam:set_screen_shader(i, state)` | `cam.set_screen_shader(ctx, i, &state)` | Replace enabled and params for an existing slot. Lua uses Boolean and numeric array, Rust uses u32 0/1 and [f32; 16]. |

## Examples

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
```

Save `Assets/cameras/portrait.camerasettings`.

```toml
[projection]
fov_deg = 40.0
far = 150.0
[render]
anti_aliasing = "taa"
```

Declare `/scripts/look.lua` in `[[assets]]`. With the [two example slots](screen-shaders.md), attach `Assets/scripts/look.lua` as a Lite script to a scene object. This widens the view, adds bloom and disables the fringe.

```lua
local Script = {}
function Script:on_start()
    local cam = rve.active_camera()
    if not cam then return end
    cam:set_camera_settings({projection = {fov_deg = 72}})
    cam:set_post_process({bloom = {enabled = true, intensity = 0.25}})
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
    if let Some(mut settings) = cam.camera_settings(ctx) {
        settings.fov_deg = 72.0;
        cam.set_camera_settings(ctx, settings);
    }
    if let Some(mut post) = cam.post_process(ctx) {
        post.bloom_enabled = 1;
        post.bloom_intensity = 0.25;
        cam.set_post_process(ctx, &post);
    }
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
