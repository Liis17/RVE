# Models, textures and environment maps

Keep source files under `Assets/` and reference them by virtual path. A scene declares each directly referenced path once.

## Concepts

A mesh renderer draws FBX parts with their imported materials. Use a base-color override for a shared model with different artwork. An environment supplies lighting and can also draw a skybox.

## Reference

| Input | Import behavior |
|---|---|
| `.fbx` | Supply geometry and material assignments. The importer converts source axes to Y-up. For skinned vertices it keeps the four largest influences and normalizes weights. Animation stacks provide named clips. |
| Embedded or external PNG | Embedded PNG data can travel with the FBX. Keep external files beside the model or preserve relative directories from the exporter. Missing texture errors identify the paths searched. A shared metallic/roughness map uses green for roughness and blue for metallic. |
| `.png` | RGB, RGBA, grayscale and grayscale with alpha are converted to RGBA. Indexed images expand through their palette. The PNG decoder has a 512 MiB budget. |
| `.hdr` | Radiance panorama with `#?RADIANCE` or `#?RGBE`, `FORMAT=32-bit_rle_rgbe`, blank line and resolution such as `-Y 1024 +X 2048`. Decodes to linear RGB with a 512 MiB limit. |
| Prebuilt model | Prepared data uses the same model reference. The loader detects it from the file contents. Version 1 has a 256 MiB limit, which does not apply to source FBX. External textures still resolve when loaded. |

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
