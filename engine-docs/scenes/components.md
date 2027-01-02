# Component catalog

Attach a component with `[objects.component_name]` after its object's properties. Omission leaves the component absent. The values below are defaults unless marked required. Paths must be declared in `[[assets]]`.

## Concepts

Each pair shows a minimal declaration followed by a configured alternative. Insert one after the properties of a fresh `[[objects]]` entry with a unique ID. Declare each referenced file under its shown path. Use the camera example in place of the existing camera. Numbers must be finite. Vectors are arrays in XYZ order. Invalid component data rejects the document.

## Reference

### `camera`

Select the initial viewpoint independently of object activity. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `settings` | path | absent | .camerasettings projection and view |
| `far` | number | inherited | [Far clipping distance](../rendering/cameras.md) in scene units. Must be finite and greater than the effective near plane |
| `post_process` | path | absent | .postprocess effects |
| `active` | bool | false | Select exactly one if multiple cameras exist |
| `cursor` | table | {} | Startup cursor policy |
| `cursor.hide_on_start` | bool | false | Hide cursor |
| `cursor.lock_on_start` | bool | false | Lock cursor |
| `screen_shaders` | tables | [] | Up to four passes in order |
| `screen_shaders.shader` | path | required | Shader asset |
| `screen_shaders.stage` | string | required | before_post or after_post |
| `screen_shaders.enabled` | bool | true | Run pass |
| `screen_shaders.params` | numbers | [] | Up to 16 values padded with zeros |

```toml
[objects.camera]
```

```toml
[objects.camera]
far = 250.0
active = true
[objects.camera.cursor]
hide_on_start = true
lock_on_start = true
```

### `directional_light`

Use at most one sun per scene. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `color` | RGB | [1,1,1] | Nonnegative linear light color |
| `ambient` | RGB | [0.15,0.15,0.15] | Nonnegative ambient light |
| `shadows` | bool | false | Cast shadows |
| `shadow_distance` | number | 100 | Positive shadow reach |
| `shadow_cascades` | integer | 4 | 1–4 shadow splits |

```toml
[objects.directional_light]
```

```toml
[objects.directional_light]
shadows = true
shadow_distance = 60.0
shadow_cascades = 3
```

### `point_light`

Emit in all directions. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `color` | RGB | [1,1,1] | Nonnegative linear light color |
| `intensity` | number | 1 | Nonnegative brightness |
| `range` | number | 10 | Positive reach |
| `shadows` | bool | false | Cast shadows |

```toml
[objects.point_light]
```

```toml
[objects.point_light]
color = [1.0,0.5,0.2]
range = 4.0
```

### `spot_light`

Aim along local −Z. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `color` | RGB | [1,1,1] | Nonnegative linear light color |
| `intensity` | number | 1 | Nonnegative brightness |
| `range` | number | 10 | Positive reach |
| `shadows` | bool | false | Cast shadows |
| `inner_angle_deg` | number | 20 | Positive full-strength cone angle up to outer angle |
| `outer_angle_deg` | number | 30 | At most 90 degrees |

```toml
[objects.spot_light]
```

```toml
[objects.spot_light]
inner_angle_deg = 12.0
outer_angle_deg = 25.0
range = 18.0
```

### `projector`

Shine a picture or a video through the `spot_light` of the same object. The light keeps its color, intensity, range, angles and shadows. An object without `spot_light` fails validation. To mark a surface without light use [`decal`](#decal).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | "cone" / "rect" | cone | Beam cross-section. `cone` is a round spot, the picture fills it and its corners are cut. `rect` has the proportions of the picture or video and fits inside the outer cone |
| `image` | path | absent | Declared `.png`. Without `image` and `video` the beam is white, and `rect` is a square |
| `video` | path | absent | Declared `.mp4`, `.m4v` or `.mov`, played without sound. Cannot be combined with `image` |
| `loop` | bool | true | Repeat the video. With `false` the last frame stays |
| `playing` | bool | true | Run the video. With `false` it stands on the current frame, at first on the opening one |

The top of the picture faces local +Y. Rotate the object around its local Z to roll the picture.

```toml
[[assets]]
path = "/textures/slide.png"

[[objects]]
id = "projector"
[objects.transform]
position = [0.0, 2.0, 5.0]
[objects.spot_light]
intensity = 60.0
range = 12.0
inner_angle_deg = 24.0
outer_angle_deg = 25.0
shadows = true
[objects.projector]
shape = "rect"
image = "/textures/slide.png"
```

To play a video, declare the file and set `video` instead of `image`:

```toml
[objects.projector]
shape = "rect"
video = "/video/clip.mp4"
loop = false
```

A prefab override replaces the whole component. See [projectors](../rendering/lighting-and-environment.md#objectsprojector) for limits and rendering details.

### `environment`

Choose exactly one sky source. Only one environment is allowed. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `hdr` | path | absent | Radiance .hdr panorama |
| `procedural` | table | absent | Generated sky |
| `intensity` | number | 1 | Nonnegative environment brightness |
| `skybox` | bool | true | Draw background |
| `procedural.zenith_color` | RGB | required | Overhead color |
| `procedural.horizon_color` | RGB | required | Horizon color |
| `procedural.ground_color` | RGB | required | Lower hemisphere |
| `procedural.sun_size_deg` | number | required | Sun angle above zero up to 180 degrees |
| `procedural.sun_intensity` | number | required | Nonnegative sun brightness |

```toml
[objects.environment]
hdr = "/skies/studio.hdr"
```

```toml
[objects.environment]
[objects.environment.procedural]
zenith_color = [0.1,0.3,0.8]
horizon_color = [0.7,0.8,1.0]
ground_color = [0.2,0.2,0.2]
sun_size_deg = 2.0
sun_intensity = 4.0
```

### `mesh_renderer`

Prepare [models and textures](assets.md) before assignment. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `model` | path | required | [FBX, glTF](assets.md#models) or [tree model](../rendering/trees.md) |
| `texture` | path | absent | PNG base color |
| `materials` | paths | [] | One per part in import order, empty string retains slot |
| `material` | table | absent | Override individual properties |
| `material.base_color` | RGB | inherited | Albedo in 0–1 |
| `material.emissive` | RGB | inherited | Nonnegative emission |
| `material.metallic` | number | inherited | 0–1 metallic factor |
| `material.roughness` | number | inherited | 0–1 roughness factor |
| `material.wetness` | number | inherited | 0–1 wetness factor |
| `material.ripple_strength` | number | inherited | 0–1 ripple strength factor |
| `material.opacity` | number | inherited | 0–1 opacity factor |
| `material.occlusion_strength` | number | inherited | 0–1 occlusion strength factor |
| `material.alpha_mode` | string | inherited | opaque, mask or blend |
| `material.alpha_cutoff` | number | inherited | 0–1 mask threshold only |
| `material.double_sided` | bool | inherited | Draw back faces |
| `material.normal_scale` | number | inherited | Normal map strength |
| `material.normal_texture` | path | inherited | PNG normal map |
| `material.metallic_roughness_texture` | path | inherited | PNG metallic roughness map |
| `material.emissive_texture` | path | inherited | PNG emissive map |
| `material.occlusion_texture` | path | inherited | PNG occlusion map |

```toml
[objects.mesh_renderer]
model = "/models/cube.fbx"
```

```toml
[objects.mesh_renderer]
model = "/models/cube.fbx"
[objects.mesh_renderer.material]
base_color = [0.8,0.2,0.1]
roughness = 0.6
```

### `lod_group`

The base mesh covers near views and `levels` replace it one after another as the object gets smaller. Returning to a finer level needs a 10% margin past the threshold, so an object on a boundary does not flicker. See [rendering](../rendering/README.md).

`mode` selects the metric:

- `distance` compares the distance from the camera to the object position, divided by the largest world scale and corrected for the field of view. A threshold is the distance for an object of scale 1 and a 45 degree camera.
- `screen_size` compares the size of the base model on screen: `radius / (distance × tan(fov / 2))`. The sphere surrounds the bounding box of the base model, `distance` goes to the center of the sphere and `fov` is the narrower field of view. The value is the fraction of the narrower viewport side that the sphere covers, so 0.5 means half of the view. The model pivot does not matter. A camera inside the sphere always sees the base mesh.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `mode` | string | `distance` | `distance` or `screen_size` |
| `levels` | tables | required | 1–6 increasingly distant models |
| `levels.model` | path | required | Replacement FBX, glTF or [tree model](../rendering/trees.md) |
| `levels.distance` | number | required in `distance` mode | Positive strictly increasing threshold. The level starts at this distance |
| `levels.screen_size` | number | required in `screen_size` mode | Positive strictly decreasing threshold. The level starts below this size |
| `levels.texture` | path | absent | PNG replacement |
| `cull_distance` | number | absent | `distance` mode. Hide at this distance and beyond. Must exceed the last threshold |
| `cull_screen_size` | number | absent | `screen_size` mode. Hide below this positive size. Must be less than the last threshold |

Thresholds of the other mode are an error, and the scene does not load. The sphere uses the base model in its bind pose and does not follow animation. Scripts cannot read or change `screen_size` thresholds.

```toml
[objects.mesh_renderer]
model = "/models/cube.fbx"
[objects.lod_group]
[[objects.lod_group.levels]]
model = "/models/far.fbx"
distance = 20.0
```

```toml
[objects.mesh_renderer]
model = "/models/cube.fbx"
[objects.lod_group]
cull_distance = 100.0
[[objects.lod_group.levels]]
model = "/models/far.fbx"
distance = 20.0
[[objects.lod_group.levels]]
model = "/models/distant.fbx"
distance = 60.0
```

```toml
[objects.mesh_renderer]
model = "/models/cube.fbx"
[objects.lod_group]
mode = "screen_size"
cull_screen_size = 0.01
[[objects.lod_group.levels]]
model = "/models/far.fbx"
screen_size = 0.3
[[objects.lod_group.levels]]
model = "/models/distant.fbx"
screen_size = 0.1
```

### `terrain`

Use a static root with identity rotation and scale. `parent`, `keep_on_load`, collider, rigid body and character controller are forbidden. Declare the terrain and optional physical material in `[[assets]]`. Invalid paths, undeclared resources or an invalid material reject loading. See [Terrain](terrain.md) and [Terrain collision](../physics/terrain-collision.md) for file formats, queries and limits.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `terrain` | path | required | Declared `.rveterrain` grid |
| `stream_distance` | finite float > 0 | automatic | Full chunk radius in metres. Invalid values reject the scene. Values below eight times the resolved LOD base distance are raised to that minimum with a warning. See [Chunk streaming](terrain.md#chunk-streaming). |
| `casts_shadow` | bool | true | Include in shadow pass |
| `collides` | bool | true | One static collision body per chunk of an active object; omitted when true on save |
| `physics_material` | path | absent | Declared `.rvephysmat`; all chunks use it. Without it: friction 0.5, bounciness 0 |

The scene allows at most 4,096 active terrain chunk bodies in total. Repeated terrain objects each count their chunks. `collides = false` disables collision without hiding the surface. No inline friction or bounciness fields are supported here. Terrain data is frozen for physics until a new scene preparation or Play restart.

Create Ground in the editor to obtain `Assets/Ground.rveterrain`, chunks and its layer texture. Save this minimal noncolliding scene as `Assets/scenes/scenery.rvescene` and register it in the project:

```toml
[[assets]]
path = "/Ground.rveterrain"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ground"
static = true
[objects.terrain]
terrain = "/Ground.rveterrain"
collides = false
```

For a colliding ground with a material, first save `Assets/ground.rvephysmat`:

```toml
static_friction = 0.7
dynamic_friction = 0.6
bounciness = 0.0
```

Save this complete scene as `Assets/scenes/ground.rvescene` and register it. The ball uses the ground's physical material when contacting the surface.

```toml
[[assets]]
path = "/Ground.rveterrain"
[[assets]]
path = "/ground.rvephysmat"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "ground"
static = true
[objects.terrain]
terrain = "/Ground.rveterrain"
stream_distance = 640.0
collides = true
physics_material = "/ground.rvephysmat"
[[objects]]
id = "ball"
[objects.transform]
position = [2.0, 3.0, 2.0]
[objects.collider]
shape = "sphere"
radius = 0.5
[objects.rigid_body]
kind = "dynamic"
mass = 1.0
```

### `animator`

Requires a non-static skinned mesh. See [Animation](animation.md) for nested fields.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `clips` | paths | [] | Additional `.fbx`, `.gltf` or `.glb` motions with distinct stems |
| `default_motion` | string | absent | Nonempty startup motion |
| `play_on_start` | bool | true | Start automatically |
| `looping` | bool | true | Repeat playback |
| `speed` | number | 1 | Nonnegative playback rate |
| `blend_trees` | tables | [] | Named parameter blends |
| `matching` | tables | [] | Motion matching definitions |
| `markers` | tables | [] | Timed clip events |
| `marker_min_weight` | number | 0.5 | 0–1 minimum event weight |

```toml
[objects.mesh_renderer]
model = "/models/worm.fbx"
[objects.animator]
```

```toml
[objects.mesh_renderer]
model = "/models/worm.fbx"
[objects.animator]
clips = ["/anims/worm_curl.fbx"]
default_motion = "worm_curl"
looping = false
```

### `particle_emitter`

Pairs specify ordered minimum and maximum values. See [rendering](../rendering/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `render_mode` | string | billboard | billboard draws camera-facing quads; mesh draws the model of the same object's `mesh_renderer`. Omitted when billboard. See [mesh particles](#mesh-particles) |
| `casts_shadow` | bool | true | Shadows of mesh particles; billboards never cast shadows |
| `capacity` | integer | 256 | 1–262144 additive or 1–65536 alpha particles; 1–4096 in mesh mode |
| `blend` | string | additive | additive or alpha |
| `seed` | u32 | 1 | Random sequence |
| `shape` | table | point | Spawn geometry |
| `shape.kind` | string | required | point, sphere, cone, box or segment |
| `shape.radius` | number | required | Nonnegative for sphere and cone |
| `shape.angle` | number | required | Cone or segment spread half-angle around +Y, 0–π/2 radians |
| `shape.length` | number | required | Nonnegative segment length along local X, centred on the object |
| `shape.half_extents` | vec3 | required | Nonnegative box half sizes |
| `rate` | number | 10 | Nonnegative particles per second |
| `wind_influence` | number | 0 | Finite scene wind multiplier, 0–4 inclusive; omitted when zero. Invalid values fail loading with the field name |
| `duration` | number | 1 | Positive cycle seconds |
| `looping` | bool | true | Repeat cycle |
| `bursts` | tables | [] | Scheduled emissions |
| `bursts.time` | number | required | From zero to below duration |
| `bursts.count` | u32 | required | Positive particle count |
| `lifetime` | pair | [1,2] | Positive seconds |
| `speed` | pair | [0,1] | Nonnegative initial speed |
| `size` | pair | [0.1,0.2] | Nonnegative initial size: quad width in metres, or the model scale in mesh mode |
| `rotation` | pair | [0,0] | Initial angle |
| `angular_velocity` | pair | [0,0] | Spin rate |
| `gravity` | vec3 | [0,0,0] | Acceleration |
| `drag` | number | 0 | Nonnegative damping |
| `color_over_life` | tables | [] | Up to four color keys |
| `color_over_life.time` | number | required | Strictly increasing 0–1 |
| `color_over_life.color` | RGBA | required | Nonnegative RGB and alpha 0–1 |
| `size_over_life` | tables | [] | Up to four size keys |
| `size_over_life.time` | number | required | Strictly increasing 0–1 |
| `size_over_life.size` | number | required | Nonnegative size |
| `texture` | path | absent | PNG atlas |
| `flipbook` | table | {} | Atlas playback |
| `flipbook.columns` | integer | 1 | 1–16 across |
| `flipbook.rows` | integer | 1 | 1–16 down |
| `flipbook.frames_per_second` | number | 0 | Nonnegative playback rate |
| `soft_distance` | number | 0 | Nonnegative intersection fade distance |
| `collision` | table | absent | Enable collisions |
| `collision.restitution` | number | 0.5 | Bounce 0–1 |
| `collision.friction` | number | 0.2 | Sliding resistance 0–1 |
| `collision.thickness` | number | 0.02 | Nonnegative contact thickness |

```toml
[objects.particle_emitter]
```

```toml
[objects.particle_emitter]
rate = 0.0
looping = false
bursts = [{time=0.0,count=40}]
speed = [1.0,3.0]
```

For a segment, the object scale has separate roles: `scale.x` multiplies the length and `scale.y` multiplies the speed. Rotation sets the direction of the line and of the spread cone. Other shapes keep scaling speed with the whole matrix.

#### Mesh particles

`render_mode = "mesh"` turns the emitter into a source of lit debris: blocks, shards or shell cases.

- The model and materials come from `mesh_renderer` of the same object, including later `set_material` and `set_material_params` calls. The object does not draw the model itself; use a second object to show it. `set_visible(false)` hides the debris while the simulation continues. Destroying the object removes its debris at once.
- The mode requires `mesh_renderer` and rejects `animator` and `lod_group` on the same object. A skinned model is drawn in its bind pose.
- Lit materials with the Opaque or Mask blend mode are supported. Parts with a Blend, custom shader or tree material are skipped with one warning per object and material.
- `rotation` and `angular_velocity` turn each piece around its own random axis. The RGB part of `color_over_life` multiplies the base color. `size_over_life` scales the piece and is the way to make it disappear.
- `blend`, `texture`, `flipbook`, `soft_distance` and the alpha part of `color_over_life` have no effect.
- Pieces write depth and motion vectors, so they work with TAA and upscaling. Their shadows lag one simulation step behind.

With `collision`, pieces bounce, lose spin through `friction` and freeze after contact at low speed until the end of their life. Collision uses the depth image of the camera that owns the simulation, so it has limits:

- A piece in flight that is off screen or behind another object collides with nothing.
- Pieces do not collide with each other or with physics bodies, and push nothing.
- A piece is treated as a sphere of its smallest half extent: it does not settle on a face and can sink slightly into the ground.
- A frozen piece stays in place when its support moves or disappears, including a moving character it landed on.
- The result differs between clients and views. A server has no particles; do not base gameplay on them.

Use models of tens to a few hundred triangles: automatic model LOD does not apply to pieces, they always use the full mesh. Every piece is drawn again for each shadow cascade and shadowed local light, so set `casts_shadow = false` for small crumbs.

### `decal`

Project a marking onto opaque meshes or terrain inside an oriented box. The box follows the object's full transform, including its parents. Projection points along local −Z. The top of the image faces local +Y.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `size` | vec3 | required | Full local width, height and depth. Each value must be positive |
| `material` | path | required | Declared `.rvemat` using built-in Lit |
| `order` | i32 | 0 | Higher values draw last. Ties use the full object ID in ascending order |
| `layer_mask` | u32 | 4294967295 | Bit n enables receiver layer n. Zero disables projection |

```toml
[objects.decal]
size = [1.0, 1.0, 0.1]
material = "/materials/mark.rvemat"
```

```toml
[objects.decal]
size = [2.0, 0.5, 0.1]
material = "/materials/stripe.rvemat"
order = 2
layer_mask = 5
```

The stripe example affects layers 0 and 2. To leave gaps in the stripe, use a base color texture with transparent pixels. The projector multiplies the texture RGB by `base_color` and blends the result into the receiver's albedo using texture alpha. Without a texture the color covers the whole box. The material's `texture_scales.base_color_texture` controls UV scale.

Decals affect lighting and screen-space reflections. Only static projectors contribute to reflection probe captures. Masked and transparent surfaces, particles and separately rendered terrain foliage do not receive decals.

- **Limits.** One receiver, a model part or a terrain patch, takes up to 16 projectors with up to 4 different textures. Projectors without a texture do not use a texture slot. The count includes every projector in view whose mask matches and whose box touches the receiver's bounds, so a floor made of one large mesh counts all the marks on it. Above either limit the receiver loses all its decals, and the log repeats a warning while this lasts.
- **Depth.** The object sits at the center of the box, so half of `size.z` reaches to each side of the surface. Surfaces are not rejected by angle: a side face inside the box gets a stretched image, and a deep box can mark the back of a thin wall. Keep the depth just large enough for the bumps of the surface.
- **Layers.** The mask tests the `layer` of the object that owns the mesh or terrain. Children do not inherit it. By default a decal also marks characters and debris inside its box.
- **Temporary marks.** Do not set `static = true` on marks that appear and disappear. In a scene with reflection probes, adding, changing or removing a static projector captures all probes again.

To place marks from a script, see [Leave a crack at the impact point](../physics/scripting.md#leave-a-crack-at-the-impact-point).

### `volumetric_fog`

Fills a box centered on the object. The object's rotation and scale affect the box. See [volumetric fog](../rendering/volumetric-fog.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `size` | vec3 | [10,4,10] | Full box dimensions in meters, each 0.01–10000. Y is the height |
| `edge_softness` | number | 1 | Nonnegative distance in meters over which density rises from the faces |
| `height_falloff` | number | 0 | Nonnegative exponential thinning per meter above the bottom face. Zero keeps density equal at all heights |
| `color` | RGB | [1,1,1] | Linear fog color, channels 0–1 |
| `density` | number | 0.15 | Nonnegative light extinction per meter |
| `opacity` | number | 1 | Largest share of the background the fog can cover, 0–1 |
| `noise_scale` | number | 3 | Billow size in meters, at least 0.01 |
| `noise_strength` | number | 0.6 | Noise contrast 0–1. Zero removes the billows |
| `wind` | vec3 | [0.3,0,0.1] | Billow velocity along world axes in meters per second |
| `turbulence` | number | 0.1 | Nonnegative speed of shape changes in meters per second |
| `scattering` | number | 0.5 | Nonnegative brightness of sun and local light inside the fog |
| `anisotropy` | number | 0.3 | Scattering direction −0.9 to 0.9. Positive values glow toward the light |
| `receive_shadows` | bool | true | Apply light shadows inside the fog at Medium and High quality |
| `quality` | string | global | global, low, medium or high. global uses `FogQuality` from [startup settings](../project/startup.md#fogquality) |

```toml
[objects.volumetric_fog]
```

```toml
[objects.volumetric_fog]
size = [40.0, 6.0, 40.0]
height_falloff = 0.5
density = 0.1
opacity = 0.8
quality = "low"
```

### `collider`

Mesh shapes require a mesh renderer. See [physics](../physics/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | string | box | box, sphere, capsule, convex_mesh or triangle_mesh |
| `half_extents` | vec3 | [0.5,0.5,0.5] | Positive box half sizes |
| `radius` | number | 0.5 | Positive sphere or capsule radius |
| `height` | number | 1 | Positive capsule height |
| `offset` | vec3 | [0,0,0] | Local center |
| `trigger` | bool | false | Report overlap only |
| `friction` | number | 0.5 | Nonnegative contact friction |
| `restitution` | number | 0 | Bounce 0–1 |
| `material` | path | absent | .rvephysmat replaces both coefficients |

```toml
[objects.collider]
```

```toml
[objects.collider]
shape = "sphere"
radius = 0.75
trigger = true
```

### `rigid_body`

Dynamic bodies require a root and exclude triangle meshes. Static objects allow only static bodies. See [physics](../physics/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | dynamic | dynamic, static or kinematic |
| `ccd` | string | auto | [Continuous collision detection](../physics/simulation.md#continuous-collision-detection) accepts auto, off or on. Scene and prefab writers omit auto. |
| `mass` | number | 1 | Positive body mass |
| `linear_damping` | number | 0 | Nonnegative translation damping |
| `angular_damping` | number | 0.05 | Nonnegative spin damping |
| `gravity_scale` | number | 1 | Signed gravity multiplier |
| `lock_rotation` | bool | false | Prevent rotation |

```toml
[objects.collider]
[objects.rigid_body]
```

```toml
[objects.collider]
[objects.rigid_body]
mass = 8.0
linear_damping = 0.1
lock_rotation = true
```

### `joint`

Requires a collider on this object and on the connected one, and a dynamic body on at least one of them. See [joints](../physics/joints.md) for the kinds and their behavior.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | fixed | fixed, ball_socket, hinge, distance or spring |
| `connected` | object ID | absent | Second object. Absent anchors to the world |
| `anchor` | vec3 | [0,0,0] | Local point of this object |
| `connected_anchor` | vec3 | absent | Local point of the second object or a world position. Absent uses the starting place of `anchor` |
| `axis` | vec3 | [0,1,0] | Nonzero local hinge axis |
| `limits_deg` | pair | absent | Hinge range, −180 ≤ min ≤ max ≤ 180 |
| `motor_speed_deg` | number | 0 | Signed hinge speed in degrees per second |
| `motor_max_torque` | number | 0 | Nonnegative motor torque in N·m. Zero turns it off |
| `min_distance` | number | 0 | Nonnegative, at most `max_distance`, in metres |
| `max_distance` | number | 1 | Largest distance in metres |
| `rest_length` | number | 1 | Nonnegative spring length in metres |
| `stiffness` | number | 100 | Nonnegative spring stiffness in N/m |
| `damping` | number | 1 | Nonnegative spring damping in N·s/m |
| `collide_connected` | bool | false | Allow contacts between the two objects |
| `break_force` | number | absent | Positive force in newtons that breaks the joint |
| `break_torque` | number | absent | Positive torque in N·m that breaks the joint |

```toml
[objects.collider]
[objects.rigid_body]
[objects.joint]
kind = "ball_socket"
anchor = [0.0, 1.0, 0.0]
```

```toml
[objects.collider]
[objects.rigid_body]
[objects.joint]
kind = "hinge"
connected = "post"
anchor = [-0.5, 0.0, 0.0]
limits_deg = [0.0, 100.0]
break_force = 400.0
```

### `spline`

Describe a curve for scripts in the local space of the object. See [splines](splines.md) for the kinds and queries.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | catmull_rom | linear, catmull_rom or bezier |
| `closed` | bool | false | Join the last point to the first |
| `points` | tables | [] | Up to 1024 entries with `position` and optional `in_tangent` and `out_tangent` vectors |

```toml
[objects.spline]
points = [{ position = [0.0, 0.0, 0.0] }, { position = [4.0, 0.0, 0.0] }]
```

```toml
[objects.spline]
kind = "bezier"
closed = true
[[objects.spline.points]]
position = [-2.0, 0.0, 0.0]
in_tangent = [0.0, 0.0, 1.5]
out_tangent = [0.0, 0.0, -1.5]
[[objects.spline.points]]
position = [2.0, 0.0, 0.0]
in_tangent = [0.0, 0.0, -1.5]
out_tangent = [0.0, 0.0, 1.5]
```

### `spline_mesh`

Draw a flat strip along the `spline` of the same object, which is required. See [ribbons and trails](ribbons.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `material` | path | absent | Declared `.rvemat`. Absent gives white Lit |
| `visible` | bool | true | Draw the strip |
| `width` | number | 1.0 | Above 0, world metres |
| `segment_length` | number | 0.25 | 0.02–10 metres between cross-sections |
| `tile_length` | number | 1.0 | Metres per texture repeat, 0 stretches |
| `color` | vec4 | [1,1,1,1] | Linear RGBA multiplier |

```toml
[objects.spline]
points = [{ position = [0.0, 0.0, 0.0] }, { position = [4.0, 0.0, 0.0] }]
[objects.spline_mesh]
width = 2.0
```

### `trail_renderer`

Draw a trail through contact points from a script or between two points of a blade. See [ribbons and trails](ribbons.md#trail-renderer-component) for every limit.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `source` | string | points | points or blade |
| `blade_start`, `blade_end` | vec3 | [0,0,0], [0,1,0] | Local ends of the blade |
| `material` | path | absent | Declared `.rvemat`. Absent gives white Lit |
| `emitting` | bool | true | Accept new points |
| `width` | number | 0.05 | Metres, for points |
| `surface_offset` | number | 0.005 | Lift along the normal, for points |
| `min_distance` | number | 0.05 | 0.001–10 metres between points |
| `break_distance` | number | 2.0 | Longer jumps start a new section |
| `lifetime` | number | 8.0 | Seconds |
| `fade_time` | number | 2.0 | 0 to `lifetime` seconds |
| `max_points` | integer | 256 | 2–1024 |
| `tile_length` | number | 0.5 | Metres per texture repeat, 0 stretches |
| `color` | vec4 | [1,1,1,1] | Linear RGBA multiplier |

```toml
[objects.trail_renderer]
width = 0.04
min_distance = 0.03
```

```toml
[objects.trail_renderer]
source = "blade"
blade_end = [0.0, 1.2, 0.0]
lifetime = 0.12
fade_time = 0.1
```

### `character_controller`

Use on a non-static root without a collider or rigid body. See [physics](../physics/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `radius` | number | 0.35 | Positive capsule radius |
| `height` | number | 1.1 | Positive height of the straight section |
| `step_height` | number | 0.3 | Nonnegative step limit |
| `max_slope_deg` | number | 45 | Walkable slope strictly between 0 and 90 degrees |
| `snap_distance` | number | 0.2 | Nonnegative ground snap |
| `skin` | number | 0.02 | Nonnegative contact margin |
| `push_strength` | number | 1 | Nonnegative body push |
| `use_gravity` | bool | false | Apply gravity |
| `gravity_scale` | number | 1 | Nonnegative gravity multiplier |
| `jump_height` | number | 1 | Nonnegative jump height |

```toml
[objects.character_controller]
```

```toml
[objects.character_controller]
use_gravity = true
step_height = 0.25
jump_height = 1.4
```

### `player_controller` and `npc_controller`

Add one role to a root with `character_controller`. Both support a `locomotion` table and a `profile` linking a child model. The player also requires a separate camera child. See [native characters](characters.md#inspector-and-scene-fields) for fields and defaults.

### `vision` and `hearing`

These [independent sensors](characters.md#independent-sensors) work on objects with or without a controller.

### `audio_source`

Place the source at the object origin. See [audio](../audio/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `clip` | path | required | WAV, Ogg or .rvesound |
| `group` | string | effects | music, effects or ambient bus |
| `volume` | number | 1 | Gain 0–4 |
| `looping` | bool | false | Repeat clip |
| `play_on_start` | bool | false | Start on load |
| `spatial_blend` | number | 0 | 0 for 2D through 1 for positional sound |
| `min_distance` | number | 1 | Positive near distance |
| `max_distance` | number | 30 | Far distance above minimum |
| `rolloff` | string | inverse | inverse or linear attenuation |
| `pitch` | number | 1 | Playback multiplier above 0 through 4 |
| `force_mono` | bool | false | Mix to mono |
| `stream` | bool | false | Stream audio |
| `fade_in` | number | 0 | Fade duration 0–60 seconds |
| `params` | table | {} | Numeric parameters for .rvesound only |

```toml
[objects.audio_source]
clip = "/audio/hum.wav"
```

```toml
[objects.audio_source]
clip = "/audio/wind.ogg"
group = "ambient"
looping = true
play_on_start = true
fade_in = 2.0
```

### `audio_zone`

Use the default half-unit box or supply all dimensions for the chosen shape. See [audio](../audio/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | table | box | Local region |
| `shape.kind` | string | required | box, sphere or line |
| `shape.half_extents` | vec3 | [0.5,0.5,0.5] | Box half sizes 0–10000 when using default shape |
| `shape.radius` | number | required | Sphere radius 0–10000 |
| `shape.start` | vec3 | required | Line start |
| `shape.end` | vec3 | required | Line end |
| `margin` | number | 0 | Border width 0–10000 |
| `loop` | path | absent | Looping audio |
| `rules` | tables | [] | Up to 32 scattered events |
| `rules.event` | path | required | .rvesound event |
| `rules.per_minute` | number | required | Rate 0–600 |
| `rules.burst` | integer | required | Count 0–64 |
| `rules.height` | number | required | Vertical placement 0–10000 |

```toml
[objects.audio_zone]
```

```toml
[objects.audio_zone]
shape = {kind="sphere", radius=12.0}
loop = "/audio/wind.ogg"
rules = [{event="/audio/birds.rvesound", per_minute=8.0, burst=2, height=1.5}]
```

### `acoustic_shape`

Dimensions cannot exceed 10000. See [audio](../audio/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | string | box | box, sphere or capsule |
| `half_extents` | vec3 | [0.5,0.5,0.5] | Positive box half sizes |
| `radius` | number | 0.5 | Positive sphere or capsule radius |
| `height` | number | 1 | Positive capsule height |
| `offset` | vec3 | [0,0,0] | Local center |
| `material` | path | absent | .rveacoustic surface |
| `group` | string | empty | Acoustic group name |
| `role` | string | absent | detail or proxy, requires group and defaults to detail when grouped |

```toml
[objects.acoustic_shape]
```

```toml
[objects.acoustic_shape]
half_extents = [2.0,3.0,0.2]
group = "building"
role = "proxy"
```

### `acoustic_probes`

Limit the XZ grid to 65536 probes. Each axis has ceil(full size / spacing) + 1 samples. See [audio](../audio/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `half_extents` | vec3 | required | Positive volume half sizes up to 10000 |
| `spacing` | number | required | Positive grid interval up to 10000 |
| `height` | number | required | Probe height 0–10000 |

```toml
[objects.acoustic_probes]
half_extents = [1.0,1.0,1.0]
spacing = 1.0
height = 1.0
```

```toml
[objects.acoustic_probes]
half_extents = [12.0,3.0,8.0]
spacing = 1.5
height = 1.2
```

### `network_identity`

Identify an object for replication. See [networking](../networking/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `authority` | string | server | server or owner controls updates |
| `always_relevant` | bool | false | Keep relevant regardless of distance |

```toml
[objects.network_identity]
```

```toml
[objects.network_identity]
authority = "owner"
always_relevant = true
```

### `network_transform`

Requires identity and a non-static object. See [networking](../networking/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `sync_position` | bool | true | Replicate translation |
| `sync_rotation` | bool | true | Replicate orientation |
| `sync_scale` | bool | false | Replicate scale |
| `send_rate_hz` | integer | 20 | 1–60 updates per second |
| `interpolate` | bool | true | Smooth incoming transforms |
| `interpolation_delay_ms` | integer | 100 | Buffer 0–1000 ms |
| `snap_distance` | number | 5 | Positive teleport threshold |

```toml
[objects.network_identity]
[objects.network_transform]
```

```toml
[objects.network_identity]
[objects.network_transform]
send_rate_hz = 30
interpolation_delay_ms = 80
sync_scale = true
```

### `ui_canvas`

Attach a UI document. See [ui](../ui/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `document` | path | required | .rveui layout |
| `visible` | bool | true | Show initially |
| `layer` | i32 | inherited | Override document draw layer |

```toml
[objects.ui_canvas]
document = "/ui/hud.rveui"
```

```toml
[objects.ui_canvas]
document = "/ui/menu.rveui"
visible = false
layer = 10
```

### `lite_scripts`

Repeat the array entry for each Lua script. See [scripting](../scripting/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | path | required | Lua source |
| `enabled` | bool | true | Run script |
| `params` | table | {} | Named booleans, integers, floats, strings, object references such as `{object="view"}` or arrays |

```toml
[[objects.lite_scripts]]
path = "/scripts/rotate.lua"
```

```toml
[[objects.lite_scripts]]
path = "/scripts/rotate.lua"
params = {speed=24.0}
```

### `heavy_scripts`

Register [Intro](animation.md) or [Marker](prefabs.md) in the project library. See [scripting](../scripting/README.md).

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `name` | string | required | Registered Rust factory |
| `enabled` | bool | true | Run script |
| `params` | table | {} | Named booleans, integers, floats, strings, object references such as `{object="view"}` or arrays |

```toml
[[objects.heavy_scripts]]
name = "Intro"
```

```toml
[[objects.heavy_scripts]]
name = "Marker"
enabled = true
```

## Examples

Append either block to the [minimal scene](scene-files.md).

The examples also store `wind_influence`: zero preserves existing motion; nonzero configures the scene wind multiplier. GPU particles receive world-space acceleration from the scene wind direction, strength and spatially varying gusts, multiplied by `wind_influence`, before drag. Wind displacement uses average velocity over the step. Bounds reserve strength 50 and gust strength 1, so changing wind while particles are alive remains safe. See [scene wind](scene-files.md#wind).

### Steady emission

```toml
[[objects]]
id = "dust"
[objects.transform]
position = [0.0, 0.0, -4.0]
[objects.particle_emitter]
rate = 8.0
wind_influence = 0.0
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
wind_influence = 1.5
bursts = [{ time = 0.0, count = 80 }]
shape = { kind = "sphere", radius = 0.2 }
speed = [1.0, 3.0]
gravity = [0.0, -3.0, 0.0]
size_over_life = [{ time = 0.0, size = 1.0 }, { time = 1.0, size = 0.0 }]
```

### Debris along a line

Declare `/models/block.fbx` in scene assets. A script places the object and emits a burst; see [a burst between two points](../rendering/scene-controls.md#a-burst-between-two-points).

```toml
[[objects]]
id = "debris"
[objects.transform]
position = [0.0, 0.1, -5.0]
[objects.mesh_renderer]
model = "/models/block.fbx"
[objects.particle_emitter]
render_mode = "mesh"
capacity = 512
looping = false
rate = 0.0
shape = { kind = "segment", length = 1.0, angle = 0.4 }
lifetime = [6.0, 8.0]
speed = [3.0, 6.0]
size = [0.5, 1.0]
rotation = [0.0, 6.28]
angular_velocity = [-8.0, 8.0]
gravity = [0.0, -9.81, 0.0]
size_over_life = [{ time = 0.0, size = 1.0 }, { time = 0.9, size = 1.0 }, { time = 1.0, size = 0.0 }]
collision = { restitution = 0.3, friction = 0.4, thickness = 0.02 }
```

## Pitfalls

A new table changes the destination of following keys. Put object flags before components and component settings before nested tables. Declare files once even when several objects share them.

## See also

[Scene files](scene-files.md) · [Assets](assets.md)
