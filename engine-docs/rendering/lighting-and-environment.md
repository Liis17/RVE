# Lighting, shadows and environment

Use a directional light for sunlight, point lights for bulbs and spots for focused beams. An environment supplies image-based lighting and an optional visible sky.

## Reference

A scene allows at most one directional light and one environment. Declare any HDR path in `[[assets]]`. Add the following tables under scene objects. Use finite nonnegative linear RGB triples and finite numbers. Invalid ranges fail validation.

| Component | Fields and defaults | Visual effect and cost |
|---|---|---|
| `[objects.directional_light]` | `color=[1,1,1]`, `ambient=[0.15,0.15,0.15]`, `shadows=false`, positive `shadow_distance=100`, integer `shadow_cascades=4` in 1…4 | Rotation aims parallel light. Ambient fills dark areas. More cascades render more shadow views. Increasing distance spreads detail over more ground. |
| `[objects.point_light]` | `color=[1,1,1]`, nonnegative `intensity=1`, positive `range=10`, `shadows=false` | Radiates from world position. Larger ranges affect more pixels. Shadows need six faces. |
| `[objects.spot_light]` | Same local fields plus 0 < `inner_angle_deg=20` ≤ `outer_angle_deg=30` ≤ 90 | Cone along transformed −Z. Intensity fades between angles. One shadow view. |
| `[objects.environment]` | Nonnegative `intensity=1`, Boolean `skybox=true`. Specify exactly one of `hdr` (virtual Radiance HDR panorama path) or `procedural` (table below). | Intensity scales illumination. Disable skybox to hide the background while retaining lighting. Environment preparation and reflection sampling cost GPU work. |
| `[objects.environment.procedural]` | All required. RGB `zenith_color`, `horizon_color`, `ground_color`, `sun_size_deg` in (0,180], nonnegative `sun_intensity` | Sky gradient from overhead to below the horizon and a sun disc. |

Up to 1024 local lights are selected for rendering. Local shadows share 32 layers. Requests that cannot fit can leave a light unshadowed. A range below 0.001 scene units also disables local shadows.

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

## See also

[Runtime controls](scene-controls.md) · [Materials](materials.md) · [Scenes](../scenes/README.md)
