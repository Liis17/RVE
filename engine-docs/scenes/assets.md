# Models, textures and environment maps

Keep source files under `Assets/` and reference them by virtual path. A scene declares each directly referenced path once.

## Concepts

A mesh renderer draws the parts of an FBX or glTF 2.0 model (`.fbx`, `.gltf`, `.glb`) with imported materials, or a [tree model](../rendering/trees.md) with generated bark and foliage. Mesh foliage types of a [terrain](terrain.md) accept the same formats. Use a base-color override for a shared model with different artwork. An environment supplies lighting and can also draw a skybox.

## Reference

### Models

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `model` | path | required | `.fbx`, `.gltf`, `.glb` or `.rvetree` model |
| `texture` | path | imported | Base-color PNG override |
| `materials` | paths | [] | Material slots in model part order, empty string preserves the original material |
| `material` | table | inherited | [Individual property overrides](components.md) |

The importer converts FBX source axes to Y-up; glTF is Y-up already. Skinned vertices keep the four largest influences with normalized weights. FBX animation stacks and glTF animations supply named clips.

`rve-build` converts FBX and glTF models to prebuilt version 3 models. A release keeps the original path, for example `/models/crate.gltf`, and the player detects the prebuilt format by content. A prebuilt model is limited to 256 MiB; the limit does not apply to source files. Models of any other prebuilt version are rejected: rebuild the release with the `rve-build` of the same SDK.

### Automatic mesh LOD

Place a UTF-8 TOML file beside an FBX, GLB or glTF model. Append `.lod.toml` to the full filename. The editor, project player and release builder read this file automatically. Only the model belongs in the scene asset list. Remove the file to disable generation. A manual [LOD group](components.md#lod_group) always takes priority, including when a model is used as a manual level.

The required `levels` array contains 1 to 8 tables. All fields are required finite numbers. Unknown fields, invalid values and malformed TOML fail model import.

| Field | Range | Meaning |
|---|---|---|
| `screen_size` | Positive, strictly decreasing | Switch below this fraction of the shorter view dimension, using the level 0 bounding sphere and 10% return hysteresis |
| `ratio` | Greater than 0 and less than 1, strictly decreasing | Target fraction of the original triangle count per part, rounded down with a minimum of one triangle |
| `max_error` | 0 to 1 inclusive | Maximum relative simplification error, including vertex attributes. Smaller values favor fidelity |

Parts keep their order, material slots and skin weights. Joint boundaries, topology and the error limit can prevent reaching a target. Import warns when a part misses its target and discards levels that do not reduce the total triangle count. Each retained level keeps its own screen threshold. With no usable levels the original model remains visible. Physics and navigation use level 0. Automatic selection applies to scene mesh renderers. Trees use manual levels only.

### glTF 2.0

Export `.gltf` with separate files, `.gltf` with embedded data or `.glb`. The scene, `lod_group`, foliage and `animator.clips` use the model path the same way as for FBX.

| Feature | Behavior |
|---|---|
| Scene | The default scene, otherwise the first one. A file without scenes is loaded whole |
| Primitives | Triangles, strips and fans. Points and lines are skipped. Parts follow file node order, then primitive order; `materials` uses this order |
| Node transforms | Baked into the parts. Mirrored nodes keep front faces and normal maps correct. See [collapsed scale](#collapsed-scale) for nodes with zero scale |
| Normals and tangents | Read from the file. Missing normals become flat; missing tangents are generated when the part has UVs |
| Accessors | Sparse and normalized integer accessors are supported |
| Skins | All `JOINTS_n`/`WEIGHTS_n` sets, reduced to the four largest influences. The transform of the skinned mesh node is ignored, as the specification requires |
| Animations | Translation, rotation and scale. STEP and CUBICSPLINE are converted to linear keys, CUBICSPLINE at 60 keys per second |
| Names | Unnamed nodes and animations become `node_N` and `animation_N` with the file index. Repeated names get `_1`, `_2` and so on. Clips bind to bones by these names |
| Material | Base color, metallic-roughness, normal with `scale`, occlusion with `strength`, emissive, `doubleSided` |
| Alpha | `OPAQUE`, `MASK` with `alphaCutoff` (0.5 by default) and `BLEND` |
| Images | PNG and JPEG from files, data URIs or buffer views |
| Extensions | `KHR_texture_transform`, `KHR_materials_emissive_strength` |

These cases stop the import with an error that names the model:

- `extensionsRequired` lists any other extension, for example Draco or meshopt compression.
- A URI is absolute, has a scheme other than `data:` or leaves `Assets/`. Use a path relative to the model with `/` separators.
- A buffer is missing or shorter than declared, an accessor leaves its buffer, or the node hierarchy has a cycle.
- Textures of one material use different UV sets or different `KHR_texture_transform` values. The engine stores one UV set per vertex.
- A sampler uses `CLAMP_TO_EDGE` or `MIRRORED_REPEAT` and the UVs leave the 0–1 range. The engine always repeats textures. Inside 0–1 these modes are accepted.
- A factor or `alphaCutoff` is outside 0–1. `emissiveFactor` is checked before `emissiveStrength` multiplies it, so HDR emission needs `KHR_materials_emissive_strength`. A negative `emissiveStrength` is also an error.
- A `matrix` of a skeleton or animated node has shear and cannot be split into translation, rotation and scale.

These features are ignored without an error: vertex colors, morph targets, cameras, lights, nearest filtering and optional extensions such as clearcoat or unlit.

The editor watches external buffers and images and reloads the model when they change. If a buffer is missing, adding it triggers a retry even if its name has no extension or ends in `.dat`. Renaming or moving a file in the Project panel with **Update references** rewrites the URIs inside `.gltf` and `.glb`; moving the model itself recalculates them. **Convert to PNG** also changes the `mimeType` of the converted image when the file sets it. A release contains the prebuilt model and its external PNG files. Buffers and JPEG images are stored inside the prebuilt model, JPEG as lossless PNG.

A `.gltf` or `.glb` that cannot be parsed, for example a truncated download, can refer to files in any folder. While such a file is in `Assets/`, moving assets and **Convert to PNG** stop without changes and Console names the file. Repair or delete it, then repeat the action. Rename only warns in Console and leaves the references of the unreadable file as they are.

#### Collapsed scale

A rigid mesh node can have a scale of 0 on one or more axes in the rest pose. A prop revealed by animation is one example. The result depends on whether the model contains a skin or animations.

- With a skeleton the importer bakes the geometry using 1 for collapsed axes of the node and its parents. With an `animator` the part is collapsed in the rest pose and any clip can scale it up. Without an `animator` the part is drawn in full size at its place, and model bounds and mesh colliders use the same full size. Remove the node from the file if the part must not appear there.
- Without a skeleton nothing can restore the scale, so the part stays collapsed.

For a degenerate world transform, the importer replaces local scales smaller than 0.000001 in absolute value when baking vertices. If the result is still degenerate, bounds, colliders and rendering without an animator use mesh-local coordinates. A node that stores a collapsed transform as `matrix` instead of `scale` cannot be split into translation, rotation and scale and stops the import of a model with a skeleton.

### PNG textures

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `image` | PNG | required | RGB, RGBA, grayscale, grayscale with alpha or indexed palette |
| `metallic_roughness_texture` | path | inherited | Green stores roughness and blue stores metallic |
| `normal_texture` | path | inherited | Surface normals |
| `emissive_texture` | path | inherited | Emission map |
| `occlusion_texture` | path | inherited | Ambient occlusion map |

The decoder expands indexed images and converts pixels to RGBA with a 512 MiB budget. JPEG is accepted only as an image of a glTF model; scene and material fields need PNG. Embed PNG data in the FBX or keep external files beside it or in the relative directories used by the exporter. On failure check the paths reported by the loader.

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

### Add one automatic level

For an existing mesh renderer referencing `/models/rock.glb`, save `Assets/models/rock.glb.lod.toml` and leave the object without a `lod_group`.

```toml
[[levels]]
screen_size = 0.25
ratio = 0.5
max_error = 0.02
```

### Reduce a multi-part character

For a character already using `/models/hero.fbx`, save `Assets/models/hero.fbx.lod.toml`. Keep the animator and material overrides on the original mesh renderer. Rebuild the release after changing either target.

```toml
[[levels]]
screen_size = 0.45
ratio = 0.65
max_error = 0.015

[[levels]]
screen_size = 0.12
ratio = 0.25
max_error = 0.08
```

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

### Write a minimal glTF model

Save this self-contained triangle as `Assets/models/sail.gltf`.

```json
{
  "asset": { "version": "2.0" },
  "scene": 0,
  "scenes": [{ "nodes": [0] }],
  "nodes": [{ "name": "Sail", "mesh": 0 }],
  "meshes": [{
    "primitives": [{
      "attributes": { "POSITION": 0, "TEXCOORD_0": 1 },
      "indices": 2,
      "material": 0
    }]
  }],
  "materials": [{
    "name": "Canvas",
    "doubleSided": true,
    "pbrMetallicRoughness": {
      "baseColorFactor": [0.9, 0.3, 0.1, 1.0],
      "metallicFactor": 0.0,
      "roughnessFactor": 0.8
    }
  }],
  "accessors": [
    { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-1, 0, 0], "max": [1, 1.5, 0] },
    { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" },
    { "bufferView": 2, "componentType": 5123, "count": 3, "type": "SCALAR" }
  ],
  "bufferViews": [
    { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
    { "buffer": 0, "byteOffset": 36, "byteLength": 24 },
    { "buffer": 0, "byteOffset": 60, "byteLength": 6 }
  ],
  "buffers": [{
    "byteLength": 66,
    "uri": "data:application/octet-stream;base64,AACAvwAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAwD8AAAAAAAAAAAAAgD8AAIA/AACAPwAAAD8AAAAAAAABAAIA"
  }]
}
```

Save this scene as `Assets/scenes/main.rvescene`.

```toml
[[assets]]
path = "/models/sail.gltf"
[[objects]]
id = "view"
[objects.camera]
[[objects]]
id = "sail"
[objects.transform]
position = [0.0, -0.5, -4.0]
[objects.mesh_renderer]
model = "/models/sail.gltf"
```

### Use an exported glTF character with separate files

Export the character as **glTF Separate** so that the folder looks like this:

```text
Assets/models/hero/hero.gltf
Assets/models/hero/hero.bin
Assets/models/hero/skin.jpg
Assets/models/hero/skin_normal.png
Assets/anims/run.glb
```

`hero.gltf` contains a skin and an animation named `Idle`; `run.glb` contains one animation for the same bone names. Declare only the models: buffers and images are found through the URIs. The material override changes only the alpha test; other imported values stay.

```toml
[[assets]]
path = "/models/hero/hero.gltf"
[[assets]]
path = "/anims/run.glb"
[[objects]]
id = "view"
[objects.transform]
position = [0.0, 1.0, 4.0]
[objects.camera]
[[objects]]
id = "hero"
[objects.mesh_renderer]
model = "/models/hero/hero.gltf"
[objects.mesh_renderer.material]
alpha_mode = "mask"
alpha_cutoff = 0.4
[objects.animator]
clips = ["/anims/run.glb"]
default_motion = "Idle"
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

Keep the source model for editing. Replacing a texture does not require changing the scene's model path. A missing external image can prevent a prebuilt model from loading.

## See also

[Components](components.md) · [Animation](animation.md) · [Rendering](../rendering/README.md)
