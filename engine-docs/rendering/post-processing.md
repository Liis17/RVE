# Post-processing and 3D LUTs

A camera's `post_process` points to a TOML asset. Share it across cameras for a consistent look.

## Concepts

Exposure adjusts brightness in stops. Bloom spreads bright highlights. GTAO uses screen depth to darken nearby surfaces where they meet. Tone mapping compresses HDR highlights for display. The composite combines the image with finishing effects such as grading and grain. Use [screen shaders](screen-shaders.md) for custom passes.

## Reference

All sections are optional. Each accepts Boolean `enabled`, true for exposure and tonemapping, false elsewhere. Values below are defaults. Numbers must be finite, intervals include both endpoints unless indicated, and RGB limits apply per channel. Invalid fields or values fail asset validation even in disabled sections.

| TOML section | Fields, limits and effect | Cost |
|---|---|---|
| `[exposure]` | `mode="manual"` or `"auto"`, `ev=0` (one stop doubles brightness), `min_ev=-6`, `max_ev=6`, all −16…16 with min ≤ max. Auto adaptation uses positive `speed_up=3`, `speed_down=1` and histogram percentiles 0 ≤ `low_percent=10` < `high_percent=90` ≤ 100. | Auto requires luminance measurement and adaptation. |
| `[tonemapping]` | `tonemapper="aces"` for filmic compression, `"neutral"` for a more neutral curve or `"none"` for no curve. | Per-pixel math. |
| `[bloom]` | Nonnegative `intensity=0.5`, `threshold=1` (bright pass), RGB `tint=[1,1,1]`. `knee=0.5` softens threshold, `scatter=0.7` spreads glow, both 0…1. | Downsampling and combining multiple resolutions. |
| `[ambient_occlusion]` | `radius=0.5` > 0 in scene units, `intensity=1` in 0…4, `falloff=0.6` in 0…1, `quality="medium"` or `"low"`, `"high"`. | Higher quality increases depth sampling. |
| `[color_grading]` | White balance `temperature=0`, `tint=0` in −1…1. `contrast=1`, `saturation=1` in 0…2. RGB shadows `lift=[0,0,0]` in −1…1, midtones `gamma=[1,1,1]` in 0.001…4, highlights `gain=[1,1,1]` in 0…4. Optional virtual `lut` path, `lut_intensity=1` in 0…1 mixes the transform. | Color math plus a 3D lookup when used. |
| `[vignette]` | Edge darkening `intensity=0.4`, `smoothness=0.5`, `roundness=1`, RGB `color=[0,0,0]`, all 0…1. | Per-pixel mask. |
| `[chromatic_aberration]` | Channel separation `intensity=0.3` in 0…1. | Extra color samples. |
| `[film_grain]` | Noise `intensity=0.3`, luminance `response=0.8`, both 0…1. | Per-pixel noise. |
| `[depth_of_field]` | Positive `focus_distance=10` in scene units, f-number `aperture=2.8`, `focal_length_mm=50`. Nonnegative `max_blur_px=16` caps blur. | Neighborhood sampling outside focus. |
| `[motion_blur]` | `shutter_angle_deg=180` in (0,360], integer `samples=12` in 4…32, nonnegative `max_blur_px=32`. | More samples increase reads along motion. |

### Cube format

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
