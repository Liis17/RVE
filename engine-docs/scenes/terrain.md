# Terrain manifests and chunks

A `.rveterrain` TOML manifest describes a grid of binary `.rvetchunk` files. The scene places the grid using one static root object.

## Concepts

Chunks cover 256 × 256 cells in X and Z. Each stores 257 × 257 vertices, so neighbors share a boundary. Match heights and layer weights along that edge. A cell's surface consists of two triangles split from (0,0) to (1,1). Height sampling interpolates within the triangle containing the sample. Missing chunks leave gaps.

## Reference

### Manifest

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `version` | integer | required | Format version 2 |
| `cell_size` | number | 1 | Horizontal spacing 0.25–4 |
| `height_step` | number | 0.015625 | Positive vertical increment representable as finite f32 |
| `chunks` | pairs | [] | Unique signed 32-bit [x,z] coordinates including negatives |
| `layers` | tables | required | 1–32 terrain surfaces |
| `foliage_types` | tables | [] | Available foliage IDs |
| `render` | table | absent | Rendering overrides |

### `[[layers]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `id` | integer | required | Unique 0–254 palette reference |
| `name` | string | required | Nonblank layer label |
| `albedo` | path | required | Base color texture |
| `normal` | path | absent | Normal map |
| `height` | path | absent | Height map for layer blending |
| `tiling` | number | 1 | Positive texture repeat factor |
| `roughness` | number | 0.8 | Surface roughness 0–1 |
| `variation` | string | free | Tile variation mode off, offset, quarter_turns or free |

### `[[foliage_types]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `id` | integer | required | Unique 0–254 cell type |
| `name` | string | required | Nonblank type label |

### `[render]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `lod_base_distance` | number | automatic | Minimum 40 × √2 × cell_size, defaults to the larger of this minimum and 60 |
| `height_blend_depth` | number | 0.2 | Layer blending depth 0–1 |
| `triplanar_threshold` | number | 0.7 | Projection threshold 0–1 |
| `variation_projections` | string | all | Apply variation to all projections or top_only |

### Binary storage

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `magic` | bytes | required | ASCII RVTC |
| `version` | u16 | required | Chunk version 1 |
| `x` | i32 | required | Grid column |
| `z` | i32 | required | Grid row |
| `base` | i32 | required | Minimum quantized height |
| `length` | u32 | required | Uncompressed payload size 791570 bytes |
| `payload` | bytes | required | One Zstandard frame |

For `Assets/terrain/hill.rveterrain`, coordinate [−1,2] resolves to `Assets/terrain/hill.chunks/c_-1_2.rvetchunk`. Multi-byte values are little-endian. The 22-byte header contains ASCII `RVTC`, unsigned 16-bit version 1, signed 32-bit X, Z and height base, then unsigned 32-bit decompressed length. One Zstandard frame follows.

### Decompressed payload

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `palette` | u8[8] | required | Layer IDs or 255 for empty slots |
| `heights` | u16[66049] | required | Vertex offsets above base |
| `weights0` | RGBA8[66049] | required | Weights for slots 0–3 |
| `weights1` | RGBA8[66049] | required | Weights for slots 4–7 |
| `foliage` | u8x2[65536] | required | Cell type and density |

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

### Complete chunk files for the adjacent grid

Decode each Base64 block to binary in `Assets/terrain/hill.chunks/`. Both tiles are flat at height zero with full grass weight and empty foliage. Their headers differ in the X coordinate.

Save the first as `c_0_0.rvetchunk`.

```text
UlZUQwEAAAAAAAAAAAAAAAAAEhQMACi1L/2gEhQMAGwAABgA/wACAPT/IAsMYAFsAAAQAP8CAPL7u1wM+MEVTAAACAABAPz/ORACZAAACAACAO/zIAcF+uAKAgAQAGwAABAA/wIA6uu5XByoB1dFAAAI/wEADtQDIQ==
```

Save the second as `c_1_0.rvetchunk`.

```text
UlZUQwEAAQAAAAAAAAAAAAAAEhQMACi1L/2gEhQMAGwAABgA/wACAPT/IAsMYAFsAAAQAP8CAPL7u1wM+MEVTAAACAABAPz/ORACZAAACAACAO/zIAcF+uAKAgAQAGwAABAA/wIA6uu5XByoB1dFAAAI/wEADtQDIQ==
```

## Pitfalls

Terrain cannot be parented, placed inside a prefab or retained with `keep_on_load`. Translation is allowed. Rotation must stay zero and scale must stay one. Listing a coordinate requires its corresponding binary file.

## See also

[Components](components.md) · [Assets](assets.md)
