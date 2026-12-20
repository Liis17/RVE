# Camera screen shaders

Apply GLSL to the whole camera image. Each enabled slot adds a full-screen draw and reads the preceding image.

## Concepts

`before_post` processes linear HDR before finishing effects. Preserve values above one for bright highlights. `after_post` processes the composite in low dynamic range before final output. Within each stage the camera's list order controls chaining. RVE preserves incoming alpha before post and computes perceptual luminance for FXAA after post.

## Reference

### `[[objects.camera.screen_shaders]]`

Up to four entries per camera, including disabled slots. Invalid paths, stages, counts or values fail validation.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| shader | string | required | Declared virtual .glsl path |
| stage | string | required | before_post or after_post |
| enabled | bool | true | False skips the draw |
| params | number array | zeros | At most 16 finite values. Short lists are padded with zeros |

### `vec3 rve_shade(vec2 uv)`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| uv | vec2 | provided | Normalized content position from 0 to 1 |

Implement this function once. Return RGB for the current pixel. A missing or incompatible definition fails compilation.

### `vec4 rve_sample(vec2 uv)`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| uv | vec2 | required | Normalized coordinates clamped to the content rectangle |

Returns RGBA from mip zero of the previous image. Sampling clamps to texel centers, so offsets outside the picture extend its edge. Each call adds a texture lookup.

### `float rve_param(int index)`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| index | int | required | 0…15 in scene array order |

Returns one scalar. There is no bounds check. Keep dynamic indices in range.

### `rve.params`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve.params | vec4[4] | engine supplied | Four groups of four floats, initially zero unless configured. The first scalar is rve.params[0].x. |

### `rve.resolution`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve.resolution | vec4 | engine supplied | xy is the content size in pixels. zw is its reciprocal, useful for one-pixel offsets. |

### `rve.content`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve.content | vec4 | engine supplied | xy is content size divided by physical image size. zw is reciprocal physical size. rve_sample already applies this scaling. |

### `rve.time`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve.time | vec4 | engine supplied | x is scene time in seconds modulo 3600, y is the frame counter as a float. z and w are zero. |

### `rve_source_image`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve_source_image | texture2D | engine supplied | Previous image, set 0 binding 0. Use rve_sample for content coordinates. |

### `rve_source_sampler`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve_source_sampler | sampler | engine supplied | Sampler at set 0 binding 1 paired with rve_source_image. |

### `rve_in_uv`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve_in_uv | vec2 | engine supplied | Location 0 input passed to rve_shade. |

### `rve_out_color`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| rve_out_color | vec4 | engine supplied | Location 0 output written by the wrapper. Return RGB from rve_shade and let the wrapper supply alpha. |

### `enabled`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | Lua Boolean / Rust u32 | true in scene | Use true or 1 to draw and false or 0 to skip |

Lua preserves an omitted flag. A non-Boolean Lua value raises an error.

### `params`

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| params | Lua array / Rust [f32; 16] | zeros in scene | Finite scalar controls. Lua starts at 1, Rust and GLSL at 0 |

Lua preserves the array if omitted. Supplying a short array clears the remaining elements. Rust writes the entire state. See [camera methods](cameras.md) for return values.

### Validation diagnostics

Build errors include `экранный шейдер /{path}: {error}`. The directive check reports `строка {line}: директивы препроцессора (#version, #extension и т. п.) задаёт движок`. Interface failures use `интерфейс шейдера: {reason}` with these exact reasons.

```text
шейдер должен содержать ровно одну точку входа main
точка входа должна быть fragment-шейдером main
вход шейдера не совпадает с prelude: допустим только rve_in_uv
выход шейдера не совпадает с prelude: допустим только rve_out_color
шейдер объявляет лишнюю глобальную переменную или in/out
шейдер объявляет лишний texture, sampler или буфер
шейдер объявляет лишний буфер или ресурс; разрешён только prelude
ресурсы шейдера не совпадают с prelude: нужны texture, sampler и блок push constants
нет функции vec3 rve_shade(vec2 uv)
rve_shade должна принимать один аргумент vec2 uv
```

Compiler messages vary with the source. Their formats are `строка {line}: {message}`, `ошибка шейдера: {message}`, `проверка шейдера: {message}` and `запись SPIR-V: {message}`. Syntax checks may fail before interface checks.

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

For a pulsing glow, replace `Assets/fx/gain.glsl` with this version. Parameter zero sets the peak increase.

```glsl
vec3 rve_shade(vec2 uv) {
    float pulse = 0.5 + 0.5 * sin(rve.time.x * 6.2831853);
    return rve_sample(uv).rgb * (1.0 + pulse * rve_param(0));
}
```

Declare `/scripts/pulse.lua` in scene assets and attach `Assets/scripts/pulse.lua` as a Lite script. This sets a 30% peak increase and a one-pixel fringe.

```lua
local Script = {}
function Script:on_start()
    local cam = rve.active_camera()
    if cam and (cam:screen_shader_count() or 0) >= 2 then
        cam:set_screen_shader(1, {enabled = true, params = {0.3}})
        cam:set_screen_shader(2, {enabled = true, params = {1.0}})
    end
end
return Script
```

Alternatively call this helper from the Rust guest start callback.

```rust
fn pulse(ctx: &mut rve_sdk::Context<'_>) {
    let Some(cam) = ctx.active_camera() else { return };
    for (i, value) in [(0, 0.3), (1, 1.0)] {
        if let Some(mut state) = cam.screen_shader(ctx, i) {
            state.enabled = 1;
            state.params = [0.0; 16];
            state.params[0] = value;
            cam.set_screen_shader(ctx, i, &state);
        }
    }
}
```

For a low-level sampling check replace `Assets/fx/fringe.glsl` with this pass. It uses the image and sampler directly and reads the first packed scalar. Use a value of 1 for an unchanged image.

```glsl
vec3 rve_shade(vec2 uv) {
    vec2 edge = 0.5 * rve.content.zw;
    vec2 p = clamp(uv * rve.content.xy, edge, rve.content.xy - edge);
    return textureLod(sampler2D(rve_source_image, rve_source_sampler), p, 0.0).rgb
        * rve.params[0].x;
}
```

## Pitfalls

Lua reports `object.set_screen_shader target has no such screen shader slot` for missing slots, `screen shader params accept at most 16 numbers` for long lists, `params must be an array of numbers` for wrong container types and `screen shader params must be finite numbers` for invalid elements.

The build checks UTF-8 GLSL for **both** stages on the CPU. Remove preprocessor directives including `#version`, additional entry points, inputs, outputs, textures, samplers, uniforms and push constants. RVE supplies the wrapper and bindings. Check the reported path and line for syntax errors, undefined helpers or a signature mismatch. There is no additional depth or history input.

## See also

[Changing slots from scripts](cameras.md) · [Post-processing](post-processing.md)
