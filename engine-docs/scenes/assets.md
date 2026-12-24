# Models, textures and environment maps

Keep source files under `Assets/` and reference them by virtual path. A scene declares each directly referenced path once.

## Concepts

A mesh renderer draws FBX parts with imported materials or [tree models](../rendering/trees.md) with generated bark and foliage. Mesh foliage types of a [terrain](terrain.md) accept the same two model formats. Use a base-color override for a shared model with different artwork. An environment supplies lighting and can also draw a skybox.

## Reference

### FBX geometry and materials

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `model` | path | required | FBX mesh or .rvetree model |
| `texture` | path | imported | Base-color PNG override |
| `materials` | paths | [] | Material slots in model part order, empty string preserves the original material |
| `material` | table | inherited | [Individual property overrides](components.md) |

The importer converts source axes to Y-up. Skinned vertices keep the four largest influences with normalized weights. Animation stacks supply named clips. Prebuilt version 1 models use the same reference and are detected by content. Their 256 MiB limit does not apply to source FBX.

### PNG textures

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `image` | PNG | required | RGB, RGBA, grayscale, grayscale with alpha or indexed palette |
| `metallic_roughness_texture` | path | inherited | Green stores roughness and blue stores metallic |
| `normal_texture` | path | inherited | Surface normals |
| `emissive_texture` | path | inherited | Emission map |
| `occlusion_texture` | path | inherited | Ambient occlusion map |

The decoder expands indexed images and converts pixels to RGBA with a 512 MiB budget. Embed PNG data in the FBX or keep external files beside it or in the relative directories used by the exporter. On failure check the paths reported by the loader.

### Radiance HDR environments

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `hdr` | path | required | .hdr panorama for an image-based environment |
| `intensity` | number | 1 | Nonnegative lighting multiplier |
| `skybox` | bool | true | Draw the panorama as background |

### Radiance header

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `signature` | text | required | #?RADIANCE or #?RGBE |
| `FORMAT` | text | required | 32-bit_rle_rgbe followed by a blank line |
| `resolution` | text | required | Axis order and dimensions such as -Y 1024 +X 2048 |

HDR data decodes to linear RGB within a 512 MiB limit. Invalid headers and unsupported encodings fail import.

## Examples

### Use the template cube

Replace `Assets/scenes/main.rvescene` in the new project.

```toml
[[assets]]
path = "/models/cube.fbx"
[[objects]]
id = "view"
[objects.camera]
[[objects]]
id = "box"
[objects.transform]
position = [0.0, 0.0, -4.0]
[objects.mesh_renderer]
model = "/models/cube.fbx"
```

### Minimal panorama and texture override

With the same additional assets as the studio example, use this scene to check the sky and base color before changing material settings.

```toml
[[assets]]
path = "/models/cube.fbx"
[[assets]]
path = "/textures/paint.png"
[[assets]]
path = "/skies/studio.hdr"
[[objects]]
id = "view"
[objects.camera]
[[objects]]
id = "sky"
[objects.environment]
hdr = "/skies/studio.hdr"
[[objects]]
id = "cube"
[objects.transform]
position = [0.0,0.0,-4.0]
[objects.mesh_renderer]
model = "/models/cube.fbx"
texture = "/textures/paint.png"
```

### Preview a textured cube under an HDR sky

Add `Assets/textures/paint.png` and `Assets/skies/studio.hdr` and use this scene in the same location.

```toml
[[assets]]
path = "/models/cube.fbx"
[[assets]]
path = "/textures/paint.png"
[[assets]]
path = "/skies/studio.hdr"
[[objects]]
id = "view"
[objects.camera]
[[objects]]
id = "studio"
[objects.environment]
hdr = "/skies/studio.hdr"
intensity = 0.8
skybox = true
[[objects]]
id = "painted"
[objects.transform]
position = [0.0, 0.0, -4.0]
[objects.mesh_renderer]
model = "/models/cube.fbx"
texture = "/textures/paint.png"
[objects.mesh_renderer.material]
metallic = 0.2
roughness = 0.45
```

## Pitfalls

Keep the source FBX for editing. Replacing a texture does not require changing the scene's model path. A missing external image can prevent a prebuilt model from loading.

## See also

[Components](components.md) · [Animation](animation.md) · [Rendering](../rendering/README.md)
