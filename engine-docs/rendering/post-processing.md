# Post-processing and 3D LUTs

A camera's `post_process` points to a TOML asset. Share it across cameras for a consistent look.

## Concepts

Exposure adjusts brightness in stops. One additional stop doubles brightness. Bloom spreads bright highlights. GTAO uses screen depth to darken nearby surfaces where they meet. Tone mapping compresses HDR highlights for display. The composite combines the image with finishing effects such as grading and grain. Use [screen shaders](screen-shaders.md) for custom passes.

## Reference

All sections are optional. Each accepts Boolean `enabled`, true for exposure and tonemapping, false elsewhere. Values below are defaults. Numbers must be finite, intervals include both endpoints unless indicated, and RGB limits apply per channel. Invalid fields or values fail asset validation even in disabled sections.

### `[exposure]`

Auto requires luminance measurement and adaptation.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | true | Apply this effect |
| mode | string | manual | manual or auto for adaptation |
| ev | number | 0 | −16…16 brightness in stops |
| min_ev | number | -6 | −16…16 lower auto bound |
| max_ev | number | 6 | −16…16 at least min_ev |
| speed_up | number | 3 | Positive upward rate |
| speed_down | number | 1 | Positive downward rate |
| low_percent | number | 10 | 0 to below high_percent. Lower histogram cutoff |
| high_percent | number | 90 | Above low_percent through 100. Upper cutoff |

### `[tonemapping]`

Per-pixel math.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | true | Apply this effect |
| tonemapper | string | aces | aces for filmic compression, neutral or none |

### `[bloom]`

Downsampling and combining multiple resolutions.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| intensity | number | 0.5 | Nonnegative strength |
| threshold | number | 1 | Nonnegative bright pass cutoff |
| knee | number | 0.5 | 0…1 threshold softness |
| scatter | number | 0.7 | 0…1 glow spread |
| tint | RGB | [1,1,1] | Nonnegative glow color |

### `[ambient_occlusion]`

Higher quality increases depth sampling.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| radius | number | 0.5 | Positive scene distance |
| intensity | number | 1 | 0…4 darkening |
| falloff | number | 0.6 | 0…1 distance attenuation |
| quality | string | medium | low, medium or high sampling quality |

### `[color_grading]`

Color math plus a 3D lookup when used.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| temperature | number | 0 | −1…1 white balance |
| tint | number | 0 | −1…1 white balance |
| contrast | number | 1 | 0…2 tonal separation |
| saturation | number | 1 | 0…2 color strength |
| lift | RGB | [0,0,0] | −1…1 shadows |
| gamma | RGB | [1,1,1] | 0.001…4 midtones |
| gain | RGB | [1,1,1] | 0…4 highlights |
| lut | string | absent | Virtual .cube path |
| lut_intensity | number | 1 | 0…1 lookup blend |

### `[vignette]`

Per-pixel mask.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| intensity | number | 0.4 | 0…1 edge darkening |
| smoothness | number | 0.5 | 0…1 transition width |
| roundness | number | 1 | 0…1 mask shape |
| color | RGB | [0,0,0] | 0…1 edge color |

### `[chromatic_aberration]`

Extra color samples.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| intensity | number | 0.3 | 0…1 channel separation |

### `[film_grain]`

Per-pixel noise.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| intensity | number | 0.3 | 0…1 noise strength |
| response | number | 0.8 | 0…1 luminance response |

### `[depth_of_field]`

Neighborhood sampling outside focus.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| focus_distance | number | 10 | Positive scene distance |
| aperture | number | 2.8 | Positive f-number |
| focal_length_mm | number | 50 | Positive focal length in mm |
| max_blur_px | number | 16 | Nonnegative blur cap in pixels |

### `[motion_blur]`

More samples increase reads along motion.

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| enabled | bool | false | Apply this effect |
| shutter_angle_deg | number | 180 | (0,360] exposure angle |
| samples | integer | 12 | 4…32 reads along motion |
| max_blur_px | number | 32 | Nonnegative blur cap in pixels |

### Cube format

| Field | Type | Default | Limits and purpose |
|---|---|---|---|
| TITLE | text | absent | Optional descriptive label |
| LUT_3D_SIZE | integer | required | 2…128 samples per axis |
| DOMAIN_MIN | RGB | [0,0,0] | Only 0 0 0 |
| DOMAIN_MAX | RGB | [1,1,1] | Only 1 1 1 |
| LUT_3D_INPUT_RANGE | pair | 0 1 | Only 0 1 |
| Data row | RGB | required | Three finite numbers separated by whitespace |



Use a text `.cube` with one `LUT_3D_SIZE N` (integer 2…128), then exactly N³ RGB triples, red varying fastest, then green, then blue. Optional header lines include `TITLE "Name"`, `DOMAIN_MIN 0 0 0`, `DOMAIN_MAX 1 1 1` and `LUT_3D_INPUT_RANGE 0 1`. Use # for comments. Other input domains, 1D tables, malformed rows and incorrect counts fail validation. Doubling N multiplies storage by eight.

## Examples

Declare `/cameras/look.postprocess` in the scene’s `[[assets]]`. Set `post_process = "/cameras/look.postprocess"` under `[objects.camera]`. For a fixed exposure put this in `Assets/cameras/look.postprocess`.

```toml
[exposure]
ev = -1.0
```

For an interior with bright windows replace that file with the following.

```toml
[exposure]
mode = "auto"
min_ev = -3.0
max_ev = 2.0

[bloom]
enabled = true
intensity = 0.25

[ambient_occlusion]
enabled = true
quality = "high"

[color_grading]
enabled = true
lut = "/cameras/look.cube"
lut_intensity = 0.6

[tonemapping]
tonemapper = "neutral"

[vignette]
enabled = true
intensity = 0.2

[chromatic_aberration]
enabled = true
intensity = 0.05

[film_grain]
enabled = true
intensity = 0.1

[depth_of_field]
enabled = true
focus_distance = 4.0

[motion_blur]
enabled = true
samples = 8
```

First verify identity with `Assets/cameras/look.cube`.

```text
LUT_3D_SIZE 2
0 0 0
1 0 0
0 1 0
1 1 0
0 0 1
1 0 1
0 1 1
1 1 1
```

Then replace it with a warmer transform that reduces blue in highlights.

```text
TITLE "Warm"
LUT_3D_SIZE 2
0 0 0
1 0 0
0 1 0
1 1 0
0 0 0.9
1 0 0.9
0 1 0.9
1 1 0.9
```

## Pitfalls

A referenced profile takes precedence over legacy camera `[color]`. A missing or invalid dependency can fail the build. Check the virtual path and file contents before tuning strength.

## See also

[Camera settings and scripts](cameras.md) · [Building](../build/README.md)
