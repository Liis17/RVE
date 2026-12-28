# Materials and surface shaders

A mesh's material slots select TOML `.rvemat` assets. Each uses built-in Lit or a custom `.rveshader` that describes editable properties and supplies a GLSL surface function.

## Concepts

Lit combines base color, metalness, roughness, surface detail and emission. Dielectrics such as stone use metallic 0. Metals use 1 and reflect their base color. Low roughness gives sharp highlights. Wetness adds a reflective water film and ripples perturb its reflection. Start with a sky or HDR environment so reflections have something to show.

## Reference

### `.rvemat` root

Declare each material path in the scene’s `[[assets]]`. Set `materials = ["/materials/stone.rvemat", ""]` under an existing object's `[objects.mesh_renderer]`. Entries follow model slot order. Empty strings leave slots without an override.

| Material key | Type and default | Behavior |
|---|---|---|
| `shader` | Optional virtual path, absent selects Lit | Selects the property schema. |
| `alpha_mode` | `"opaque"` | `"mask"` discards below cutoff, `"blend"` uses transparency and increases overdraw. |
| `alpha_cutoff` | Finite number 0…1, default 0.5 | Mask threshold. |
| `double_sided` | Boolean false | Draw back faces too, useful for leaves at extra raster cost. |
| `[properties]` | Empty table | Property names map to numbers, arrays or virtual texture paths. Omitted entries use shader defaults. |
| `[texture_scales]` | Empty table | Texture property name to finite UV multiplier 0.01…100, default 1. Larger values repeat detail more often. |

### `[properties]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| Shader property name | number, vector or path | shader default | Match the declared type and bounds. Texture values are virtual paths |

### `[texture_scales]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| Texture property name | number | 1 | 0.01…100 multiplier on texture coordinates |

### Built-in Lit properties

Use finite numeric factors. The ranges below describe useful shading values. Only the last three scalar controls have explicit Lit schema bounds.

| Property | Default | Meaning |
|---|---|---|
| `base_color` | [1,1,1] | Linear RGB multiplier |
| `metallic`, `roughness` | 0, 1 | 0…1 factors for metal response and highlight spread |
| `emissive` | [0,0,0] | Linear RGB emission multiplier. Bright values can feed bloom. |
| `opacity` | 1 | 0 transparent through 1 opaque with blending |
| `normal_scale` | 1 | Tangent-space normal strength, 0 flattens detail |
| `occlusion_strength` | 1 | 0 ignores the map, 1 applies full occlusion |
| `height_scale` | 0.04 | 0…0.2 parallax depth. Height mapping adds texture reads. |
| `wetness` | 0 | 0…1 film amount, adds reflection work |
| `ripple_strength` | 0 | 0…1 animated disturbance on wet areas, adds normal calculations |

All eight texture overrides are optional. Color images use sRGB decoding. Data maps use linear samples.

| Property | Channels | Fallback |
|---|---|---|
| `base_color_texture` | sRGB color and alpha | White |
| `emissive_texture` | sRGB emission | Black |
| `metallic_roughness_texture` | G roughness, B metallic | White |
| `roughness_texture`, `metallic_texture` | R multiplies the corresponding packed channel | White |
| `occlusion_texture` | R ambient visibility | White |
| `normal_texture` | RGB tangent-space normal | Flat normal |
| `height_texture` | R height | White |

### Surface shader format

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| [shader].lighting | string | lit | lit evaluates lighting, unlit skips light response |

### `[[properties]]`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| name | string | required | Unique GLSL identifier |
| label | string | derived | Display name |
| type | string | required | float, vec2, vec3, vec4, color or texture |
| default | number, array or path | required for numbers | Finite matching value or optional texture path |
| min | number | absent | Finite float lower bound |
| max | number | absent | Finite float upper bound at least min |
| color_space | string | srgb | Texture decoding, srgb or linear |
| fallback | string | white | Texture substitute, white, black or normal |

Start with TOML `[shader]`, optional `lighting="lit"` (default) or `"unlit"` for a light-independent surface. Add zero or more `[[properties]]` tables. A line containing only `---` separates the header from GLSL.

* Required `name` is a unique GLSL identifier. Avoid reserved words, engine symbols and collisions with generated samplers. Optional `label` defaults to the name with underscores converted to spaces.
* Required `type` accepts `"float"`, `"vec2"`, `"vec3"`, `"vec4"`, `"color"` (vec3) or `"texture"`. Up to 16 numeric and 8 texture properties. Numeric `default` is required, a finite scalar or an array of the declared length. Only float supports optional finite `min` and `max` bounds.
* Texture `default` is an optional virtual path. Texture-only `color_space` is `"srgb"` (default) or `"linear"`. Texture-only `fallback` is `"white"` (default), `"black"` or `"normal"`. Call `sample_NAME(vec2 uv)` for a vec4 sample, replacing NAME with the property name.
### `surface`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| s | inout Surface | provided | Read geometry and write shading properties for this fragment |

Returns no value. Invalid GLSL fails compilation. Implement `void surface(inout Surface s)`. Read `vec2 uv`, `vec3 position` and `vec3 geometric_normal`. Set `vec3 albedo`, `normal`, `emissive` and float `opacity`, `metallic`, `roughness`, `occlusion` as needed. Numeric properties are available by name. Extra samples and per-fragment calculations affect every covered pixel.

`s.position` is the absolute world position in metres, stored as 32-bit floats. It suits patterns tied to the world, but 10 000 km from the origin its step is 1 m. Use `rve_camera_relative_position()` for distances and directions from the camera.

### `rve_camera_relative_position`

`vec3 rve_camera_relative_position()` returns the vector from the camera to the fragment in world axes and metres. It takes no arguments and stays exact at any distance from the origin. For example, `length(rve_camera_relative_position())` is the distance to the camera, and a fade that starts at 20 m and ends at 40 m is `1.0 - smoothstep(20.0, 40.0, length(rve_camera_relative_position()))`.

### `sample_NAME`

`vec4 sample_NAME(vec2 uv)` returns RGBA for the named texture or its fallback. An undeclared helper fails compilation.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| uv | vec2 | required | Mesh texture coordinates, scaled by the material |

## Examples

Save this as `Assets/materials/stone.rvemat` and assign the first slot as above.

```toml
[properties]
base_color = [0.4, 0.38, 0.35]
```

For wet pavement replace that file with this material and put a seamless tangent-space normal map at `Assets/textures/stone.png`.

```toml
[properties]
base_color = [0.18, 0.2, 0.22]
roughness = 0.65
normal_texture = "/textures/stone.png"
wetness = 0.85
ripple_strength = 0.4

[texture_scales]
normal_texture = 3.0
```

For a solid marker save `Assets/shaders/marker.rveshader`.

```glsl
[shader]
lighting = "unlit"
---
void surface(inout Surface s) {
    s.albedo = vec3(1.0, 0.2, 0.0);
}
```

Replace the material contents with `shader = "/shaders/marker.rveshader"`. To turn the marker into a tinted sign replace the shader with the following and supply `Assets/textures/sign.png`.

```glsl
[shader]
lighting = "lit"

[[properties]]
name = "tint"
type = "color"
default = [1.0, 1.0, 1.0]

[[properties]]
name = "albedo"
type = "texture"
color_space = "srgb"
fallback = "white"
---
void surface(inout Surface s) {
    vec4 paint = sample_albedo(s.uv);
    s.albedo = paint.rgb * tint;
    s.opacity = paint.a;
    s.roughness = 0.6;
}
```

Use this matching material.

```toml
shader = "/shaders/marker.rveshader"
alpha_mode = "mask"
double_sided = true
[properties]
tint = [0.9, 0.6, 0.2]
albedo = "/textures/sign.png"
```

## Pitfalls

Invalid cutoff, scale, shader header or property declarations can prevent loading. Unknown material properties can generate warnings and have no effect. Check property spelling and types when a default appears instead of an override. A surface function shades a mesh.

Names other than those listed here, including the `frame` block, its matrices and the `in_world_position` input, are internal. Matrices and vertex positions belong to one view and are measured from a point near its camera. A shader that multiplied `s.position` by `frame.view` or `frame.view_projection` no longer gets a correct result and must be rewritten with `rve_camera_relative_position()`. `distance(s.position, frame.camera_position.xyz)` still works near the origin, but loses precision far away: replace it with `length(rve_camera_relative_position())`.

For image filters use [screen shaders](screen-shaders.md).

## See also

[Lighting](lighting-and-environment.md) · [Scene assets](../scenes/README.md)
