# Lighting, shadows and environment

Use a directional light for sunlight, point lights for bulbs and spots for focused beams. An environment supplies image-based lighting and an optional visible sky.

## Concepts

A scene allows at most one directional light and one environment. Declare any HDR path in `[[assets]]`. Add the following tables under scene objects. Use finite nonnegative linear RGB triples and finite numbers. Invalid ranges fail validation.

[Volumetric fog](volumetric-fog.md) scatters this light inside a box.

Up to 1024 local lights are selected for rendering. Local shadows share 32 layers. Requests that cannot fit can leave a light unshadowed. A range below 0.001 scene units also disables local shadows.

## Reference

### `[objects.directional_light]`

Rotation aims parallel rays. More cascades require more shadow views.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| color | RGB | [1,1,1] | Nonnegative direct light |
| ambient | RGB | [0.15,0.15,0.15] | Nonnegative fill |
| shadows | bool | false | Render cascades |
| shadow_distance | number | 100 | Positive coverage distance. Larger values spread detail over more ground |
| shadow_cascades | integer | 4 | 1…4 shadow views |

### `[objects.point_light]`

Radiates from the world position. Shadows consume six layers.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| color | RGB | [1,1,1] | Nonnegative linear light color |
| intensity | number | 1 | Nonnegative brightness |
| range | number | 10 | Positive radius. Larger radii affect more pixels |
| shadows | bool | false | Request shadow rendering |

### `[objects.spot_light]`

Aims along transformed −Z. Shadows consume one layer.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| color | RGB | [1,1,1] | Nonnegative linear light color |
| intensity | number | 1 | Nonnegative brightness |
| range | number | 10 | Positive radius. Larger radii affect more pixels |
| shadows | bool | false | Request shadow rendering |
| inner_angle_deg | number | 20 | Positive full-strength cone angle up to outer_angle_deg |
| outer_angle_deg | number | 30 | At least inner_angle_deg and at most 90. Falloff ends here |

### `[objects.projector]`

Turns the spot light of the same object into a projector of a picture or a video.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| shape | "cone" / "rect" | cone | Round spot or a rectangle with the proportions of the picture or video, inscribed in the outer cone |
| image | string | absent | Declared virtual PNG path. Without `image` and `video` the beam is white |
| video | string | absent | Declared virtual `.mp4`, `.m4v` or `.mov` path. Cannot be combined with `image` |
| loop | bool | true | Repeat the video. With `false` the last frame stays |
| playing | bool | true | Run the video. With `false` it stands on the current frame |

- **Color.** The light is multiplied by the RGB of the picture and by its alpha. Black and transparent pixels give no light. Overlapping projections add up.
- **Soft edge.** The inner and outer angles set it for both shapes. In `rect` the rectangle replaces the round falloff. Keep the angles close for a sharp frame.
- **Widest beam.** Cone angles of a projector stop at about 89.7 degrees, the limit of shadow coverage.
- **Resolution.** Every picture is resampled to 1024 × 1024 pixels.
- **Limit.** Up to 8 different sources light the scene at once. Every active projector counts, including those out of view. Projectors with the same PNG share one picture, every video counts separately. The light of a ninth source is off and the log shows one warning.
- **Loading.** A missing or broken PNG stops the scene or prefab from loading, like a particle texture. In the editor the beam stays dark until the PNG is ready. A broken file leaves an error in Console, and a picture loaded before it stays in use.
- **Reflection probes.** A capture includes the projected pictures. Moving a projector does not start a new capture.
- **Fog.** The picture is visible in [volumetric fog](volumetric-fog.md) at High quality.

Video follows the same rules with these differences:

- **Codecs.** The operating system decodes the file: Media Foundation on Windows, AVFoundation on macOS. Supported codecs depend on the system. H.264 in MP4 is the safe choice.
- **Sound.** There is none. Play a separate clip with an [audio source](../scenes/components.md#audio_source).
- **Time.** Videos run in simulation time, so `rve.time.scale` and a game pause affect them. Every projector plays on its own, even with a shared file. Deactivating the object stops the video, and it starts over after activation.
- **Editor.** Outside Play every video shows its first frame. A video file changed on disk is read again.
- **Limit.** Up to 4 videos run at once. The next one stays dark until a place is free, and the log shows one warning. Videos take their places from the same 8 sources as pictures. A finished video without `loop` needs no place among the 4.
- **Resolution.** Frames larger than 1024 pixels on the longer side are reduced to that size.
- **Frame rate.** Up to 1080p at 30 frames per second is recommended. Files at 1080p60 may skip frames.
- **Errors.** Unlike a PNG, a missing or broken video does not stop the scene from loading. Its beam stays dark and the log shows one warning with the path. The beam is also dark until the first frame is ready.

### `[objects.environment]`

Choose exactly one source. Preparing the environment and sampling reflections add GPU work.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| hdr | string | absent | Declared virtual Radiance HDR panorama path |
| procedural | table | absent | Generated gradient and sun |
| intensity | number | 1 | Nonnegative illumination multiplier |
| skybox | bool | true | Show the background. False retains lighting |

### `[objects.environment.procedural]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| zenith_color | RGB | required | Nonnegative overhead color |
| horizon_color | RGB | required | Nonnegative horizon color |
| ground_color | RGB | required | Nonnegative lower hemisphere |
| sun_size_deg | number | required | (0,180] disc size |
| sun_intensity | number | required | Nonnegative disc brightness |

Lua uses `inner_angle` and `outer_angle` in degrees. Rust uses degree suffixes. Pass the current script context by shared reference for reads and mutable reference for writes.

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

## Examples

Add this minimal sun to a scene.

```toml
[[objects]]
id = "sun"
[objects.directional_light]
```

For outdoor lighting replace it with this rig.

```toml
[[objects]]
id = "sun"
[objects.transform]
rotation = [-35.0, 30.0, 0.0]
[objects.directional_light]
color = [1.0, 0.95, 0.82]
shadows = true
shadow_distance = 80.0
shadow_cascades = 3

[[objects]]
id = "sky"
[objects.environment]
intensity = 0.7
[objects.environment.procedural]
zenith_color = [0.18, 0.32, 0.58]
horizon_color = [0.68, 0.74, 0.82]
ground_color = [0.12, 0.11, 0.10]
sun_size_deg = 1.0
sun_intensity = 1.0

[[objects]]
id = "lamp"
[objects.transform]
position = [-2.4, 2.2, 1.2]
[objects.point_light]
color = [1.0, 0.42, 0.16]
intensity = 35.0
range = 9.0

[[objects]]
id = "beam"
[objects.transform]
position = [2.4, 3.2, 1.5]
rotation = [-32.0, -38.0, 0.0]
[objects.spot_light]
intensity = 48.0
range = 11.0
inner_angle_deg = 14.0
outer_angle_deg = 28.0
shadows = true
```

To light the same scene from a captured panorama put it in `Assets/skies/courtyard.hdr` and replace both environment tables with this one.

```toml
[objects.environment]
hdr = "/skies/courtyard.hdr"
skybox = false
```

For a dusk transition attach `Assets/scripts/dusk.lua` as a Lite script after declaring `/scripts/dusk.lua` in scene assets. Use the outdoor rig above.

```lua
local Script = {}
function Script:on_start()
    local lamp = rve.find("lamp")
    local sky = rve.find("sky")
    if lamp and lamp:get_light() then lamp:set_light({intensity = 50}) end
    if sky and sky:get_environment() then sky:set_environment({intensity = 0.3}) end
end
return Script
```

Or call `dusk(ctx)` from the Rust start callback.

```rust
fn dusk(ctx: &mut rve_sdk::Context<'_>) {
    use rve_sdk::LightKind;
    if let Some(lamp) = ctx.find("lamp") {
        if let Some(mut state) = lamp.light(ctx, LightKind::Point) {
            state.intensity = 50.0;
            let _ = lamp.set_light(ctx, LightKind::Point, &state);
        }
    }
    if let Some(sky) = ctx.find("sky") {
        if let Some(mut state) = sky.environment(ctx) {
            state.intensity = 0.3;
            let _ = sky.set_environment(ctx, &state);
        }
    }
}
```

## Pitfalls

Five shadowed point lights consume 30 layers, leaving room for two spots. If a light illuminates objects but casts no shadow, check its range and the shared layer budget. When switching to HDR, remove the procedural table.

## See also

[Runtime controls](scene-controls.md) · [Materials](materials.md) · [Scenes](../scenes/README.md)
