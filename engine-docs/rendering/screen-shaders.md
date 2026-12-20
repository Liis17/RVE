# Camera screen shaders

Apply GLSL to the whole camera image. Each enabled slot adds a full-screen draw and reads the preceding image.

## Concepts

`before_post` processes linear HDR before finishing effects. Preserve values above one for bright highlights. `after_post` processes the composite in low dynamic range before final output. Within each stage the camera's list order controls chaining. RVE preserves incoming alpha before post and computes perceptual luminance for FXAA after post.

## Reference

Add up to four `[[objects.camera.screen_shaders]]` entries total, including disabled slots. Each requires a virtual `shader` path and a `stage` string from the two above. Boolean `enabled` defaults to true. Optional `params` contains up to 16 finite numbers, zero-filled to 16. Excess slots or parameters invalidate the scene.

Supply GLSL 450 function `vec3 rve_shade(vec2 uv)` returning RGB. The engine provides the following interface.

| Expression | Meaning |
|---|---|
| `vec4 rve_sample(vec2 uv)` | Sample previous image at normalized content coordinates, clamped to valid texel centers. |
| `float rve_param(int index)` | Read index 0…15 from `vec4 rve.params[4]`. Stay in bounds. |
| `rve.resolution.xy`, `.zw` | Content width and height in pixels, then reciprocals. |
| `rve.content.xy`, `.zw` | Content divided by physical image dimensions, then reciprocal physical dimensions. |
| `rve.time.x`, `.y` | Scene seconds modulo 3600 and frame number. |

## Examples

In a scene add this camera or add the same asset declarations and copy its slots beneath an existing camera.

```toml
[[assets]]
path = "/fx/gain.glsl"
[[assets]]
path = "/fx/fringe.glsl"

[[objects]]
id = "camera"
[objects.camera]
active = true

[[objects.camera.screen_shaders]]
shader = "/fx/gain.glsl"
stage = "before_post"
params = [1.25]

[[objects.camera.screen_shaders]]
shader = "/fx/fringe.glsl"
stage = "after_post"
params = [2.0]
```

Save `Assets/fx/gain.glsl` to brighten the scene before bloom.

```glsl
vec3 rve_shade(vec2 uv) {
    return rve_sample(uv).rgb * rve_param(0);
}
```

Save `Assets/fx/fringe.glsl` to offset red and blue by a pixel distance that grows toward the edges.

```glsl
vec3 rve_shade(vec2 uv) {
    vec2 delta = (2.0 * uv - 1.0) * rve.resolution.zw * rve_param(0);
    return vec3(rve_sample(uv + delta).r,
                rve_sample(uv).g,
                rve_sample(uv - delta).b);
}
```

For a neutral test use gain 1 and fringe 0. To skip the draws set both slots' `enabled = false`.

## Pitfalls

The build checks UTF-8 GLSL for **both** stages on the CPU. Remove preprocessor directives including `#version`, additional entry points, inputs, outputs, textures, samplers, uniforms and push constants. RVE supplies the wrapper and bindings. Check the reported path and line for syntax errors, undefined helpers or a signature mismatch. There is no additional depth or history input.

## See also

[Changing slots from scripts](cameras.md) · [Post-processing](post-processing.md)
