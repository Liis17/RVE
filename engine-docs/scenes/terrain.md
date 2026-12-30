# Terrain manifests and chunks

A `.rveterrain` TOML manifest describes a grid of binary `.rvetchunk` files. The scene places the grid using one static root object.

## Concepts

Chunks cover 256 × 256 cells in X and Z. Each stores 257 × 257 vertices, so neighbors share a boundary. Match heights and layer weights along that edge. A cell's surface consists of two triangles split from (0,0) to (1,1). Height sampling interpolates within the triangle containing the sample. Missing chunks leave gaps.

For read-only surface queries in world space, see [Lua](../scripting/lua/terrain.md) and [Rust](../scripting/rust/terrain.md).

### Layer and grass textures

The largest width and largest height across all layer maps determine the shared array dimensions. The builder uses bilinear resampling, normalizes normals and reads the red channel for blend height. Albedo variation uses the mean linear color measured before compression. Missing normal and height maps use neutral values. A missing height map keeps height blending disabled for that layer.

Each rendered terrain has a 512 MiB budget for its three layer arrays combined. The budget includes repeated layers, neutral defaults and every mip at the shared dimensions. Original textures in the editor, loose projects and older archives use RGBA8 for albedo and normals and R8 for blend height. Eight complete 2048×2048 layers fit in about 384 MiB. If the original arrays exceed the budget or the editor reports a GPU size limit, reduce the largest source dimensions or the layer count. Check both axes because different images can supply the largest width and height.

The headless server validates each distinct layer PNG once per scene and keeps its dimensions. It selects [full loading or CPU streaming](../physics/terrain-collision.md#dedicated-server) for the whole scene. Both modes validate all source chunks before startup and skip render arrays, so the array budget does not apply. Individual PNG decode limits still apply.

[Player archives](../build/archives.md#terrain-data) store albedo and grass cards as BC7 sRGB with linear alpha, blend heights as BC4 and tangent normals as BC5 XY. The shader reconstructs positive Z before rotation. A negative Z after resampling keeps the whole terrain normal array on the original RGBA path. Every compressed texture includes mips down to 1×1. Terrain geometry, elevation, weights, foliage placement, far data and mesh billboards are unchanged.

### Chunk streaming

The player and separate-process Play load full chunks around the active camera. Far data starts with a 65 × 65 grid per chunk with sampled heights, normals and layer weights. Regional builds can combine these pages into coarser levels at a distance. Only full chunks draw foliage. After a teleport you may briefly see the coarser grid. The editor and embedded Play use a bounded set of full chunks for large terrain. The dedicated server [streams larger scenes](../physics/terrain-collision.md#dedicated-server) from source chunks around bodies and connected players, independently of cameras and far data.

The default radius is the larger of eight times the resolved `lod_base_distance` and the longest `max_distance` among drawable foliage types. On a one-metre grid with default LOD settings and 300 m foliage, the radius is 480 m. A tree visible for 2 km can therefore increase memory use substantially. To limit the radius, enable **Custom Stream Distance** in the Terrain Inspector and set **Stream Distance** (initially 500 m, minimum 1 m in the Inspector). Foliage beyond the loaded chunks disappears even when its own draw distance is greater.

Distance is measured horizontally to the nearest point on each chunk. Loading adds half a chunk width to the radius. Unloading requires another full width beyond that. Objects sharing a manifest use the largest radius and combine their regions. If additional instances exceed the available full slots, the closest chunks win and the player logs a warning. [Terrain collision](../physics/terrain-collision.md) also follows moving bodies independently of the camera.

## Reference

### Derived far data

Keep the manifest and every listed source chunk. For `Assets/terrain/hill.rveterrain` the editor saves `Assets/terrain/hill.chunks/far.rvetfar` (RVTF v1) through 1,024 chunks. Above that threshold it writes only occupied regional files (RVTF v2). Save removes files from the previous layout in the same journaled transaction. Opening a manifest alone never changes its layout. Keep valid regions for large loose projects that you want to run directly. If a region is missing or stale, reopen the project and use **Save Terrain** to rebuild from the source chunks. A [graphical export](../build/archives.md#terrain-data) builds its own far data from source chunks and checks shared edges and corners, including diagonal neighbors.

#### Regional exports

A normal export stores `/terrain/hill.chunks/far/r_<rx>_<rz>.rvetfar` (RVTF v2) for each occupied 16 × 16 region. Divide each signed chunk coordinate by 16 and round down. Chunk [−1, 2] belongs to `r_-1_0.rvetfar`. Empty coverage creates no region files. Each file has a 64-byte header followed by a 120-byte entry per occupied chunk and one independently compressed page per entry. The player reads the header and index together, then requests page ranges as needed.

The builder selects one format for every scene sharing a manifest. For up to 1,024 chunks it switches that manifest to v1 if any scene exceeds a regional budget. The graphical player requires RVTF v2 for larger terrain in both loose projects and archives. Remove explicit legacy dependencies and reduce placements, layer map sizes or foliage if a regional budget fails. The check accounts for distinct paths including empty terrain, every placement including inactive objects, layer maps, foliage buffers and level distances. The renderer also checks device limits at runtime.

Exact script queries use full chunks. With v2, an approximate query only sees resident L0 pages, up to 64 per terrain snapshot. A distant point may be unavailable even inside coverage. A query never starts a load. For up to 1,024 chunks, to retain approximate coverage of the whole terrain, add the exact legacy path to a scene that declares the manifest. The builder regenerates the file even when it is absent.

```toml
[[assets]]
path = "/terrain/hill.rveterrain"

[[assets]]
path = "/terrain/hill.chunks/far.rvetfar"
```

At up to 1,024 chunks the player gives v1 priority when it exists and can rebuild missing or stale data in memory at startup in a loose project. Above that size the player ignores stray v1 files, rejects explicit v1 dependencies and requires valid regional data. Save the terrain in the editor to refresh the derived file. A missing or corrupt required archive region at startup fails scene loading (exit code 2). A later read failure can leave a chunk pending until scene reload. Rebuild a damaged export. See [Lua sampling](../scripting/lua/terrain.md) and [Rust sampling](../scripting/rust/terrain.md).

#### Legacy file layout

All multi-byte fields are little-endian. A 26-byte header stores ASCII `RVTF`, version 1 (`u16`), `cell_size` and `height_step` (two `f64` values matching the manifest), and the record count (`u32`, at most 1,024). One Zstandard frame contains records sorted by X then Z with no duplicate coordinates. Each record contains these fields in order.

| Field | Storage | Meaning |
|---|---|---|
| Coordinates | 2 × `i32` | Chunk X and Z |
| Height range and base | 3 × `i32` | Full minimum, full maximum and encoding base in height quanta |
| Palette | 8 × `u8` | Layer IDs, with 255 for unused slots |
| Content hash | 32 bytes | BLAKE3 of X, Z, base and the uncompressed chunk payload |
| Heights hash | 32 bytes | BLAKE3 of ASCII `RVE terrain chunk heights v1`, one zero byte and all 257 × 257 absolute heights as `i32` quanta |
| File length | `u64` | Size of the complete source chunk file in bytes |
| Heights | 65 × 65 × `u16` | Every fourth vertex, relative to the base |
| Normals | 65 × 65 × 2 × `i8` | X and Z components sampled from the full surface |
| Weights | 65 × 65 × 8 × `u8` | Palette weights summing to 255 per vertex |

### Generator settings

The optional sibling `.rveterraingen` contains editor-only [generator settings](../editor/terrain-generation.md#settings-file), not runtime terrain data. The settings can use a `.rvegeo` [real-world area](../editor/real-world-terrain.md). Move it with the manifest and chunk folder through Project. Builds pack saved terrain chunks, not generator settings, `.rvegeo` areas or heightmaps used only for generation.

### Manifest

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `version` | integer | required | Format version 2 |
| `cell_size` | number | 1 | Horizontal spacing 0.25–4 |
| `height_step` | number | 0.015625 | Positive vertical increment representable as finite f32 |
| `chunks` | pairs | [] | Unique signed [x,z] coordinates. Graphical builds require each local coordinate to be in −32,767…32,767. |
| `layers` | tables | required | 1–32 terrain surfaces |
| `foliage_types` | tables | [] | Up to 255 types with unique IDs 0–254 |
| `render` | table | absent | Rendering overrides |

Move distant terrain with the scene object’s translation. Local chunk coordinates still have to fit the range above. Each chunk must fit a 65,535-quantum height span and produce finite heights. Legacy uploads must also fit their one-vertex neighbor border in that span and keep the far base plus 65,535 within signed 32-bit range. If a shared manifest switches to v1, a seam that was valid with v2 may exceed these bounds. Adjust heights or `height_step` and save the chunks together.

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
| `kind` | string | absent | card or mesh; absent types are not rendered |
| `density` | number | 1 | Finite 0-64 instances per square metre at density byte 255 |
| `scale` | number pair | [1, 1] | Finite 0.01-100; min <= max |
| `random_yaw` | bool | true | Random Y rotation |
| `align_to_normal` | number | 0 | Finite 0-1 |
| `max_distance` | number | card/unset: 80, mesh: 300 | Finite 1-2000 metres |
| `fade_distance` | number | 10% of max_distance | Finite 0-max_distance metres |
| `casts_shadow` | bool | card/unset: false, mesh: true | Shadow participation |
| `wind_bend` | number | card/unset: 1, mesh: 0.3 | Finite 0-4; dimensionless wind response (see below). No effect on `.rvetree` models |
| `texture` | path | required for card | Card only; PNG with sRGB color and alpha |
| `alpha_cutoff` | number | 0.5 | Card only; finite 0-1 |
| `width, height` | number | 1 | Card only; finite 0.01-20 metres |
| `model` | path | required for mesh | Mesh only; static `.fbx`, `.gltf`, `.glb` or `.rvetree` |
| `materials` | path array | [] | Mesh only; .rvemat overrides per model part |
| `billboard_distance` | number | `.rvetree`: 60, other models: 0 | Mesh only; finite 0–2000 metres. Farther instances are drawn as billboards (see below). 0 or a value of at least `max_distance` turns billboards off |

Paths are validated as virtual paths without loading resources. Unknown fields, incompatible fields, missing required paths and invalid ranges reject the manifest with a type and field error. Default values are omitted when saving.

Wind bends foliage in the scene wind direction. With effective gust strength `S`, the
horizontal tip offset is `0.5 * H * R / (1 + R)`, where `R = wind_bend * S`
and `H` is the scaled card height or mesh bounding-box height. Interior vertices
use squared normalized height. The base stays fixed; vertical coordinates stay
unchanged. The offset stays below half the instance height even at maximum wind.
All depth, lighting and shadow passes use the same deformation.

For example, a 1 m card with `wind_bend = 1` in steady 1 m/s wind has a
0.25 m tip offset. A 0.6 m card with `wind_bend = 0.8` in steady 3 m/s wind
has about 0.212 m tip offset; instance scale multiplies both height and offset.
Zero wind or zero bend leaves foliage unchanged.

A `.rvetree` model ignores `wind_bend`. It moves by its own [wind settings](../rendering/trees.md), like the same tree in a Mesh Renderer.

With billboards, an instance farther from the camera than `billboard_distance` is drawn as two crossed vertical planes with pictures of the model from the front and from the side. The model and the billboard dissolve into each other over the next 10 m. The pictures are made while the terrain loads and are not stored on disk. `max_distance` and `fade_distance` apply to both forms. See [Trees in terrain foliage](../rendering/trees.md#trees-in-terrain-foliage) for appearance limits and performance advice.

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

A graphical build, including `--with-server`, accepts a complete chunk file of at most 2 MiB (2,097,152 bytes, including the header) for both far data versions. Server-only builds apply the same limit to every path used in at least one streamed scene. Paths used only by fully loaded server scenes retain the previous file size rules.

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

### Minimal card palette

Save as `Assets/terrain/cards.rveterrain`; provide both PNGs under `Assets/textures/`. This empty grid declares a palette without placing cells.

```toml
version = 2
[[layers]]
id = 0
name = "Ground"
albedo = "textures/ground.png"
[[foliage_types]]
id = 0
name = "Grass"
kind = "card"
texture = "textures/grass.png"
```

### Card and mesh palette

Save as `Assets/terrain/meadow.rveterrain`. Supply the referenced files under `Assets/`, then add chunks in the terrain editor to paint the palette.

```toml
version = 2
cell_size = 0.5
[[layers]]
id = 0
name = "Ground"
albedo = "textures/ground.png"
[[foliage_types]]
id = 0
name = "Flowers"
kind = "card"
texture = "textures/flowers.png"
density = 4.0
scale = [0.8, 1.2]
width = 0.5
height = 0.7
max_distance = 100.0
fade_distance = 15.0
[[foliage_types]]
id = 1
name = "Bush"
kind = "mesh"
model = "models/bush.fbx"
materials = ["materials/bush.rvemat"]
density = 0.1
scale = [0.9, 1.4]
wind_bend = 0.2
```

### Forest palette

Save as `Assets/terrain/forest.rveterrain`. Supply the PNG files and FBX, and create `Assets/trees/oak.rvetree` as described in [Tree models](../rendering/trees.md). Oaks are visible up to 1.5 km and become billboards after 80 m. The FBX rock has billboards turned on explicitly.

```toml
version = 2
[[layers]]
id = 0
name = "Forest floor"
albedo = "textures/forest-floor.png"
[[foliage_types]]
id = 0
name = "Oak"
kind = "mesh"
model = "trees/oak.rvetree"
density = 0.04
scale = [0.8, 1.2]
max_distance = 1500.0
billboard_distance = 80.0
[[foliage_types]]
id = 1
name = "Boulder"
kind = "mesh"
model = "models/boulder.fbx"
density = 0.01
max_distance = 800.0
billboard_distance = 150.0
wind_bend = 0.0
```

## Pitfalls

Wind displacement is limited to half the scaled card or model bounding-box height. Increasing `wind_bend` approaches that limit; it does not increase the height or move the base.

The player skips an individual foliage type if its PNG, FBX, glTF, `.rvetree`, or material cannot be loaded. Skinned models, Blend materials, and custom surface shaders are unsupported for foliage. One warning identifies the terrain resource and type; other types and the terrain surface remain available.


The builder validates foliage `texture`, `model` and `materials` dependencies and packages them with the terrain, including textures referenced by models and materials. Missing or invalid dependencies fail the build with exit code 2.

Format version remains 2. Older SDKs reject new fields because unknown fields are forbidden. Files with only foliage id and name remain readable with unchanged output. Types without kind are not rendered. Manifests written before `billboard_distance` existed read without changes and keep drawing FBX models at every distance. An older SDK rejects `billboard_distance` and does not support `.rvetree` foliage models.


Terrain cannot be parented, placed inside a prefab or retained with `keep_on_load`. Translation is allowed. Rotation must stay zero and scale must stay one. Listing a coordinate requires its corresponding binary file.

## See also

[Tree models](../rendering/trees.md) · [Terrain tools](../editor/terrain-tools.md) · [Components](components.md) · [Assets](assets.md)
