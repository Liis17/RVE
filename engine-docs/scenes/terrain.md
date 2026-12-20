# Terrain manifests and chunks

A `.rveterrain` TOML manifest describes a grid of binary `.rvetchunk` files. The scene places the grid using one static root object.

## Concepts

Chunks cover 256 × 256 cells in X and Z. Each stores 257 × 257 vertices, so neighbors share a boundary. Match heights and layer weights along that edge. A cell's surface consists of two triangles split from (0,0) to (1,1). Height sampling interpolates within the triangle containing the sample. Missing chunks leave gaps.

## Reference

### Manifest

| Field | Default and constraints |
|---|---|
| `version` | Required integer 2. |
| `cell_size` | 1, horizontal spacing in 0.25–4. |
| `height_step` | 0.015625, positive finite vertical increment representable as a 32-bit float. |
| `chunks` | Empty by default. Unique pairs of signed 32-bit integers [x,z]. Negative coordinates are valid. |
| `[[layers]]` | 1–32 entries. Required unique `id` (0–254), nonblank `name` and `albedo` texture path. Optional `normal` and `height` maps. Positive `tiling=1`, `roughness=0.8` (0–1), `variation="free"` or `off`, `offset`, `quarter_turns`. |
| `[[foliage_types]]` | Empty by default. Required unique `id` (0–254) and nonblank `name`. |
| `[render]` | Optional. Minimum `lod_base_distance` is 40 × √2 × cell size, default the larger of this minimum and 60. `height_blend_depth=0.2` and `triplanar_threshold=0.7` each accept 0–1. `variation_projections="all"` or `"top_only"`. |

### Binary storage

For `Assets/terrain/hill.rveterrain`, coordinate [−1,2] resolves to `Assets/terrain/hill.chunks/c_-1_2.rvetchunk`. Multi-byte values are little-endian. The 22-byte header contains ASCII `RVTC`, unsigned 16-bit version 1, signed 32-bit X, Z and height base, then unsigned 32-bit decompressed length. One Zstandard frame follows.

1. Eight palette bytes hold unique layer IDs, with 255 for unused slots. At least one layer is required.
2. Each vertex stores an unsigned 16-bit height offset. The minimum offset must be zero. Base plus offset must fit a signed 32-bit integer. Multiply by `height_step` and add the scene object's Y position for world height.
3. Store four weight bytes per vertex for slots 0–3, then a second plane for slots 4–7. Each vertex totals 255, with zero for unused slots.
4. Each cell stores a foliage type byte and density byte. Reserve type 255 for empty cells.

A mismatched coordinate, invalid palette, inconsistent height data or incorrect weight sum rejects the chunk. Grid regions use inclusive minima and exclusive maxima, at most 4096 per side and 1048576 elements total.

## Examples

### Start with an empty grid

Save as `Assets/terrain/hill.rveterrain` with `Assets/textures/grass.png`. The empty grid has no visible surface.

```toml
version = 2
[[layers]]
id = 0
name = "Grass"
albedo = "textures/grass.png"
```

Append this to the [minimal scene](scene-files.md) for either manifest.

```toml
[[assets]]
path = "/terrain/hill.rveterrain"
[[objects]]
id = "hill"
static = true
[objects.terrain]
terrain = "/terrain/hill.rveterrain"
casts_shadow = true
```

### Two adjacent chunks

Use this replacement manifest with `hill.chunks/c_0_0.rvetchunk` and `hill.chunks/c_1_0.rvetchunk` using layers 0 and 1. Supply both PNG files under `Assets/textures/`.

```toml
version = 2
cell_size = 0.5
height_step = 0.01
chunks = [[0,0], [1,0]]
[render]
lod_base_distance = 80.0
variation_projections = "top_only"
[[layers]]
id = 0
name = "Grass"
albedo = "textures/grass.png"
[[layers]]
id = 1
name = "Rock"
albedo = "textures/rock.png"
tiling = 2.0
variation = "quarter_turns"
[[foliage_types]]
id = 0
name = "Meadow"
```

## Pitfalls

Terrain cannot be parented, placed inside a prefab or retained with `keep_on_load`. Translation is allowed. Rotation must stay zero and scale must stay one. Listing a coordinate requires its corresponding binary file.

## See also

[Components](components.md) · [Assets](assets.md)
