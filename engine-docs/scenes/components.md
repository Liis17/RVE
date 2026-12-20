# Component catalog

Attach a component with `[objects.component_name]` after its object's properties. Omission leaves the component absent. The values below are defaults unless marked required. Paths must be declared in `[[assets]]`.

## Reference

### Camera and lights

See [Rendering](../rendering/README.md) for camera files, shadows and post-processing.

| Component | Fields |
|---|---|
| `camera` | Optional `settings` (.camerasettings) and `post_process` (.postprocess), `active=false`. In `cursor`, `hide_on_start=false` and `lock_on_start=false` are independent. `screen_shaders=[]` accepts up to four ordered tables with required `shader` path and `stage` (`before_post` or `after_post`), `enabled=true` and `params=[]` (up to 16 finite numbers, zero-filled). |
| `directional_light` | Linear RGB `color=[1,1,1]`, `ambient=[0.15,0.15,0.15]`, `shadows=false`, positive `shadow_distance=100`, `shadow_cascades=4` (1–4). |
| `point_light` | `color=[1,1,1]`, nonnegative `intensity=1`, positive `range=10`, `shadows=false`. |
| `spot_light` | Same as point light plus `inner_angle_deg=20` and `outer_angle_deg=30`. Aim along local −Z. Use 0 < inner ≤ outer ≤ 90 degrees. |
| `environment` | Choose `hdr` (.hdr path) or `procedural` (table). `intensity=1`, `skybox=true`. Procedural requires linear RGB `zenith_color`, `horizon_color`, `ground_color` and numbers `sun_size_deg`, `sun_intensity`. |

### Geometry

`mesh_renderer` requires `model` (FBX). Optional `texture` replaces base color. `materials=[]` assigns material paths in FBX part order. An empty string retains the imported slot. In the optional `material` table, omitted values leave the corresponding property unchanged.

- `base_color` is RGB in 0–1. `emissive` is nonnegative RGB. `metallic`, `roughness`, `wetness`, `opacity` and `occlusion_strength` are scalar factors in 0–1.
- `alpha_mode` selects `opaque`, `mask` or `blend`. Only `mask` accepts `alpha_cutoff` (0–1). `double_sided` is boolean.
- `metallic_roughness_texture`, `normal_texture`, `emissive_texture` and `occlusion_texture` are PNG paths. `normal_scale` and `ripple_strength` adjust normal and ripple strength. Normal scale must be finite and ripple strength must be in 0–1.

`lod_group` requires a mesh renderer. Supply 1–6 `[[objects.lod_group.levels]]` tables with required `model` and positive, strictly increasing `distance` and optional `texture`. The base mesh covers near views. Each threshold switches to another model, with 10% hysteresis to reduce flicker. Optional `cull_distance` must exceed the last threshold.

`terrain` requires a `terrain` path and defaults to `casts_shadow=true`. See [Terrain](terrain.md). `animator` uses the mesh skeleton. See [Animation](animation.md) for all fields.

### Particle emitter

`particle_emitter` produces GPU particles. Use finite numbers, seconds for times and ordered [minimum, maximum] pairs for ranges.

| Fields | Meaning and limits |
|---|---|
| `capacity=256`, `blend="additive"`, `seed=1` | Positive capacity up to 262144 for additive or 65536 for `alpha`. Seed is an unsigned 32-bit integer. |
| `shape={kind="point"}` | `sphere` requires nonnegative `radius`, `cone` requires that radius and `angle` in 0–π/2 radians, `box` requires three nonnegative `half_extents`. |
| `rate=10`, `duration=1`, `looping=true`, `bursts=[]` | Nonnegative particles per second, positive duration. Each burst requires `time` from zero up to but excluding duration and positive integer `count`. |
| `lifetime=[1,2]`, `speed=[0,1]`, `size=[0.1,0.2]` | Positive lifetime, nonnegative speed and size. |
| `rotation=[0,0]`, `angular_velocity=[0,0]`, `gravity=[0,0,0]`, `drag=0` | Initial rotation and spin, acceleration vector and nonnegative drag. |
| `color_over_life=[]`, `size_over_life=[]` | Up to four keys each with strictly increasing normalized `time` in 0–1. Supply `color` (nonnegative RGB plus alpha in 0–1) or nonnegative `size`. |
| Optional `texture`, `flipbook` | PNG atlas. `columns=1` and `rows=1` each accept 1–16. `frames_per_second=0` must be nonnegative. |
| `soft_distance=0`, optional `collision` | Nonnegative fade distance. Collision uses `restitution=0.5` and `friction=0.2` in 0–1, nonnegative `thickness=0.02`. |

### Physics

See [Physics](../physics/README.md) for contact materials and movement.

- `collider` uses `shape="box"` with `half_extents=[0.5,0.5,0.5]`, `sphere` with `radius=0.5`, `capsule` with radius and `height=1`, or `convex_mesh` / `triangle_mesh` from the mesh renderer. Dimensions must be positive. `offset=[0,0,0]`, `trigger=false`, nonnegative `friction=0.5` and `restitution=0` in 0–1. Optional `material` (.rvephysmat) replaces friction and restitution.
- `rigid_body` requires a collider. `kind="dynamic"` requires a root and excludes triangle meshes. Other kinds are `static` and `kinematic`. Positive `mass=1`, nonnegative `linear_damping=0` and `angular_damping=0.05`, finite `gravity_scale=1`, `lock_rotation=false`.
- `character_controller` replaces collider and rigid body. Positive `radius=0.35` and `height=1.1`, `max_slope_deg=45` strictly between 0 and 90, `use_gravity=false`. Nonnegative `step_height=0.3`, `snap_distance=0.2`, `skin=0.02`, `push_strength=1`, `gravity_scale=1` and `jump_height=1`.

### Sound

See [Audio](../audio/README.md) for mixing and acoustic simulation.

- `audio_source` requires `clip` (.wav, .ogg or .rvesound). `group="effects"`, `volume=1`, `looping=false`, `play_on_start=false`, `spatial_blend=0` (0–1), `min_distance=1`, `max_distance=30`, `rolloff="inverse"` or `linear`, positive `pitch=1`, `force_mono=false`, `stream=false`, `fade_in=0` seconds and numeric event `params={}`.
- `audio_zone` defaults to `shape={kind="box",half_extents=[0.5,0.5,0.5]}`. Alternatives are `sphere` with `radius` and `line` with `start` and `end` vectors. `margin=0` (0–10000), optional `loop` path and `rules=[]` (up to 32). Each rule requires `event`, `per_minute` (up to 600), `burst` (up to 64) and `height` (up to 10000).
- `acoustic_shape` uses the collider's box, sphere or capsule dimensions and offset defaults, up to 10000 per dimension. Optional `material`, empty `group` and optional `role` (`detail` or `proxy`) control acoustic grouping.
- `acoustic_probes` requires `half_extents`, `spacing` and `height`. Maximum 10000 per dimension and 65536 probes.

### Replication, UI and scripts

- `network_identity` sets `authority="server"` or `"owner"` and `always_relevant=false`. `network_transform` requires identity and a non-static object. `sync_position=true`, `sync_rotation=true`, `sync_scale=false`, `send_rate_hz=20` (1–60), `interpolate=true`, `interpolation_delay_ms=100` (0–1000), `snap_distance=5`. See [Networking](../networking/README.md).
- `ui_canvas` requires `document` (.rveui), `visible=true` and optional signed 32-bit `layer` override. See [UI](../ui/README.md).
- Repeat `[[objects.lite_scripts]]` with required Lua `path` or `[[objects.heavy_scripts]]` with registered Rust factory `name`. Both default to `enabled=true` and `params={}`. Parameters support booleans, integers, numbers, strings, object references such as `{object="view"}` and arrays. See [Scripting](../scripting/README.md).

## Examples

Append either block to the [minimal scene](scene-files.md).

### Steady emission

```toml
[[objects]]
id = "dust"
[objects.transform]
position = [0.0, 0.0, -4.0]
[objects.particle_emitter]
rate = 8.0
```

### Flash with a short burst

```toml
[[objects]]
id = "flash"
[objects.transform]
position = [0.0, 0.0, -5.0]
[objects.point_light]
color = [1.0, 0.4, 0.1]
range = 4.0
[objects.particle_emitter]
looping = false
rate = 0.0
bursts = [{ time = 0.0, count = 80 }]
shape = { kind = "sphere", radius = 0.2 }
speed = [1.0, 3.0]
gravity = [0.0, -3.0, 0.0]
size_over_life = [{ time = 0.0, size = 1.0 }, { time = 1.0, size = 0.0 }]
```

## See also

[Scene files](scene-files.md) · [Assets](assets.md)
