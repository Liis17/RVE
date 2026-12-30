# Terrain generation

Use **Terrain Generator** to generate relief, paint layers and distribute foliage, then save the result as ordinary terrain chunks. Relief comes from noise, a heightmap or [real-world data](real-world-terrain.md).

An empty terrain can be generated or previewed with an explicit Grid; generation creates missing chunks, and Undo restores the empty terrain. Without chunks or an explicit Grid, generation reports an error. Grid controls initially show 1x1 at 0,0 for empty terrain; edit the grid to set it explicitly. Apply Layers/Foliage requires existing chunks.

MCP set and apply actions cancel an active preview. An active apply or editor modal still rejects these actions.

## Concepts

Stop Play, select an object with a loaded terrain and choose **Terrain Tools → Generate…** in Scene. Opening finishes any brush stroke. Large grids and implicit grids with gaps wait for an explicit **Preview** click. The workflow is **Preview → Generate All → Save**. Editing valid settings creates shared scene Undo entries; dragging a control coalesces edits. Invalid drafts display errors and do not enter the saved settings. Preview itself changes neither chunks nor history. Switching between Noise, Heightmap and Real World retains the window's values of every base. Real World also replaces erosion that still has its defaults with [weaker values](real-world-terrain.md#import-real-world-window).

Preview first shows **Draft** at one sample per 16 cells, without foliage, then replaces it with **Exact** full-resolution relief, layers and foliage. Draft is scheduled after 150 ms and Exact after 1 s of unchanged inputs; these are scheduling delays, not completion promises. Draft shows area classes in layers but not graded roads. Exact previews cover at most 16×16 chunks. On larger grids **Preview Tile X/Z** moves the preview piece by eight chunks and clamps it to the grid. The initial piece is chosen under the Scene camera. Piece boundaries are outlined in Scene. Changes restart preview; an older picture can remain visible until its replacement is ready.

While the preview session is open, brushes and Edit Chunks are blocked. Scene shows the preview for all instances of this terrain. Game normally shows the real terrain, but a large real terrain can disappear temporarily from Game when GPU capacity is needed for preview. **Cancel** or Esc stops preview and keeps the settings window; **Preview** starts it again. Closing the window, changing terrain selection or starting Play closes the session. Text fields and dialogs take priority over preview Esc.

## Reference

### Application and persistence

| Action | Result |
|---|---|
| Generate All | Replaces heights, layers and foliage in the configured grid; creates missing chunks and removes chunks outside it |
| Apply Layers | Replaces layer weights on existing chunks using their current heights; preserves heights, foliage and footprint; requires at least one layer rule |
| Apply Foliage | Replaces foliage on existing chunks using their current heights; preserves heights, layers and footprint; requires at least one foliage rule |

The confirmation lists overwritten, created and removed chunks, estimated working memory and space for versions and Save. With no explicit grid, Generate All covers the bounding rectangle. For example, 64 × 64 occupied coordinates spaced 17 chunks apart expand to 1,149,184 chunks. Choose a smaller rectangle or apply rules to existing chunks if the gaps should stay empty. Confirm with Generate, Apply Layers or Apply Foliage, or Cancel/Esc. Replaced data includes brush edits. Calculation runs in the background with stage and progress; Cancel discards its result. Confirmation, calculation and Uploading block editor commands, shortcuts, scene interaction, file drops, autosave and modifying MCP calls. MCP reads remain available and generation cancellation is allowed during calculation. Closing the application cancels calculation. External changes to input files discard a stale result.

Uploading has no Cancel. It publishes chunks over multiple frames and can report **Waiting for GPU memory**. Unreferenced terrain or hidden viewports can dismiss the modal and defer rendering. GPU failure preserves CPU terrain and Undo; use **Retry** in the generator window to retry publication. Undo/Redo also upload incrementally. Save persists settings and generated chunks together; applying alone does not save them.

Generate All computes global drainage at steps of 16 and 4 terrain cells. Full detail is generated in windows of up to 8 × 8 chunks with neighboring samples for the boundaries. A compatible preview can supply already computed terrain. Partial applications visit the existing footprint and its neighbors without regenerating relief. Large results go to private [editor storage](terrain-tools.md#working-with-large-terrain). If the selected grid exceeds available resources, reduce it or free space and retry.

History holds up to 128 entries. Generation snapshots share a 1 GiB compressed-data budget across Undo/Redo; oldest Undo entries are removed until within budget, keeping the newest generation even if it alone exceeds the budget. Console reports removed entries. Undo restores overwritten brush data only while its entry remains in history.

### Settings file

`Assets/terrain/island.rveterrain` has optional sibling `Assets/terrain/island.rveterraingen` (UTF-8 TOML). A missing file means defaults. Saving changed settings writes this sibling; default-valued fields are omitted, so an empty file is valid. Unknown fields, unsupported versions, invalid ranges and nonfinite numbers are rejected. An invalid file leaves terrain intact with a warning, disables generator editing/application and is not overwritten by terrain Save: repair it externally first.

Rename, move and delete the manifest through Project: the settings sibling and chunk folder follow it. Heightmap and `.rvegeo` references are tracked on asset rename/move. Save before moving assets. External settings edits reload settings and clear history when clean; unsaved settings are retained with a warning. Generator settings and `.rvegeo` areas are editor-only and are not packed into builds; a heightmap used only by the generator is not packed either. Builds use the saved chunks.

All ranges below are inclusive unless stated otherwise. Heights are terrain-local metres; slopes are degrees. Numbers must be finite. Tables describe file defaults; UI limits that are narrower are stated separately. Optional tables can be omitted. Fields inside a present grid or heightmap base marked required have no file default.

| Root field | Default | Valid values and effect |
|---|---|---|
| version | 1 | Integer 1 only |
| seed | 0 | Integer 0–4294967295; seeds noise and rule patches; Randomize chooses a new seed |
| grid | omitted | Existing chunks' bounding rectangle; an empty terrain is rejected |
| geo | omitted | Real-world area and its roads, described below |
| base | noise defaults | Noise, heightmap or real-world source described below |
| erosion | defaults below | Erosion controls |
| layers | [] | Up to eight ordered rules, unique layer IDs |
| foliage | [] | Up to 255 ordered rules; repeated type IDs allowed |

`[grid]`: `origin = [x,z]` (required signed 32-bit integers, chunk coordinates); `size = [width,depth]` (required positive integers). The inclusive last coordinate must fit signed 32-bit. Each chunk spans 256 × Cell Size metres. Generate All fills this entire rectangle, including gaps, and removes everything outside it. Partial applications ignore the requested footprint and operate on existing chunks.

`[base]` selects `kind = "noise"`, `"heightmap"` or `"geo"`. When a base table is supplied, kind is required.

| Noise field | Default | Range, unit and effect |
|---|---|---|
| base_height | 0 | Any finite metres; UI −1000000–1000000; vertical offset |
| amplitude | 120 | 0–4000 m; relief amplitude |
| feature_size | 800 | 10–20000 m; size of major forms |
| octaves | 7 | Integer 1–12; detail levels |
| roughness | 0.5 | 0–1; amplitude of finer detail |
| ridges | 0 | 0–1; sharpen ridged forms |
| plateaus | 0 | 0–1; flatten forms into terraces |
| warp | 0.2 | 0–1; bend the noise domain |

Presets reset all noise fields to defaults, then change only these values: **Hills** amplitude 60 m and feature_size 500 m; **Mountains** ridges 0.6; **Plateaus** plateaus 0.7. They leave seed, grid, erosion and rules unchanged.

| Heightmap field | File default | Range, unit and effect |
|---|---|---|
| path | required | Assets-relative virtual path to .png, .raw or .r16 |
| min_height | required | Any finite metres; mapped black/zero level |
| max_height | required | Any finite metres greater than min_height; mapped white/65535 level |
| detail | 0 | 0–100 m; added noise detail |
| raw_size | omitted | Required for RAW/R16: [width,height], each integer 2–16384 pixels |
| raw_endian | "little" | "little" or "big"; byte order for RAW/R16 u16 samples |

The UI starts heightmap controls at 0–120 m, detail 0, RAW size 257×257, little endian; a source must be selected. UI height controls span −1000000–1000000 m. PNG must be grayscale 8- or 16-bit, without RGB or alpha; both dimensions must be 2–16384. PNG metadata decoding is limited to 16 MiB. The estimate includes the compressed file, the decoded image and the normalized height samples. A 16-bit 16384 × 16384 PNG needs 1 GiB for the two sample buffers alone, even if the file is small. RAW/R16 contains exactly width × height × 2 bytes of unsigned 16-bit samples, without a header. PNG's 16-bit samples use PNG byte order automatically. Row 0 maps to minimum Z and columns increase X. Bicubic interpolation stretches the image over the entire grid, clamps overshoot to [0,1] and continues boundary samples. It is not repeated per chunk. Erosion can change imported heights; disable erosion and set detail to zero to retain the imported shape before terrain quantization.

`kind = "geo"` takes heights from the area in `[geo]`, which becomes required and must contain heights. It has one field.

| Real-world field | Default | Range, unit and effect |
|---|---|---|
| detail | 0 | 0–100 m; added noise detail |

`[geo]` places a `.rvegeo` area on the terrain. It works with every base: rules can use its classes and roads are graded over noise or a heightmap too. The area must cover the generated chunks. [Real-world terrain](real-world-terrain.md) explains import, placement and roads.

| `[geo]` field | Default | Range, unit and effect |
|---|---|---|
| path | required | Assets-relative virtual path to .rvegeo |
| scale | 1 | 0.01–10; terrain metres per real metre |
| height_scale | same as scale | 0.01–10; terrain metres per real metre of height |
| base_height | 0 | −1000000–1000000 real metres; real height placed at Y = 0 |
| offset | [0,0] | Pair of −100000–100000 real metres; point of the area, east and south of its center, placed at the terrain origin |
| roads | defaults below | Road grading |

| `[geo.roads]` field | Default | Range, unit and effect |
|---|---|---|
| enabled | true | Boolean; grade the terrain under roads |
| width_scale | 1 | 0.25–4; multiplies the width of roads, tracks, paths and railways, also in rules |
| smoothing | 40 | 0–500 terrain metres; averaging of the height along a road |
| slope | 34 | 10–60 degrees; steepest roadside slope |
| reach | 48 | 0–128 terrain metres from the road edge; the terrain beyond is unchanged |

| `[erosion]` field | Default | Range, unit and effect |
|---|---|---|
| enabled | true | Boolean; enables erosion |
| strength | 0.5 | 0–1; incision strength |
| duration | 0.5 | 0–1; normalized iteration control, not seconds (1–50 coarse iterations; default 26) |
| rain | 0.5 | 0–1; water incision scale |
| talus_angle | 38 | 5–85 degrees; slope threshold for loose-material sliding |
| thermal | 0.3 | 0–1; amount of thermal exchange |

Each `[[layers]]` rule selects a manifest layer. Rules run in array order; Up/Down changes that order and Remove deletes a rule. Later masks overlay earlier weights: existing weights are multiplied by (1−alpha), then alpha is added to that rule, where alpha is height mask × slope mask × area mask × strength. Falloffs fade inward from band edges. Weights normalize to exactly 255. Uncovered vertices use the first rule's layer, even outside its bands and classes. With no rules, Generate All uses the lowest manifest layer ID.

| Layer rule field | Default | Range, unit and effect |
|---|---|---|
| layer | 0 | Integer 0–254, must exist in manifest; unique across rules |
| height | [−1000000,1000000] | Ordered pair of finite metres; UI within this interval; Any height restores this pair |
| slope | [0,90] | Ordered pair in 0–90 degrees |
| height_falloff | 0 | Nonnegative finite metres; UI up to 1000000; inward height fade |
| slope_falloff | 0 | 0–90 degrees; inward slope fade |
| noise | 0 | 0–1; coherent eight-metre noise perturbs height by up to noise × 8 m and tangent bounds by noise × 0.25 |
| strength | 1 | 0–1; overlay opacity |
| areas | [] | List of area classes; the rule works only inside them; empty means everywhere |
| exclude_areas | [] | List of area classes; the rule does not work inside them |
| area_falloff | 0 | 0–64 terrain metres; fade outside the boundaries of `areas` and `exclude_areas` |

Each `[[foliage]]` rule uses mean height and gradient of the cell's four corners. The last matching rule wins; unmatched cells are empty. Coverage thresholds deterministic patch noise; 0 places nothing, 1 covers all matching cells. Add foliage types in Inspector before referencing them.

| Foliage rule field | Default | Range, unit and effect |
|---|---|---|
| type | 0 | Integer 0–254 identifying an existing manifest foliage type |
| density | 1 | Integer 1–255; assigned cell density |
| height | [−1000000,1000000] | Ordered finite metre pair; same UI limits as layer height |
| slope | [0,90] | Ordered degree pair in 0–90 |
| coverage | 1 | 0–1; patch coverage threshold |
| patch_size | 1 | Positive finite metres; UI 0.01–1000000; spatial patch scale |
| areas | [] | List of area classes; the center of the cell must lie inside one of them; empty means everywhere |
| exclude_areas | [] | List of area classes; the center of the cell must lie outside all of them |

Area classes are `forest`, `scrub`, `grass`, `farmland`, `water`, `wetland`, `sand`, `rock`, `urban`, `building`, `road`, `track`, `path` and `railway`. Nonempty class lists require `[geo]` and an area imported with OpenStreetMap data. The window shows them as **Inside** and **Except**. See [classes and OSM tags](real-world-terrain.md#classes-and-osm-tags).

Files without `[geo]` and class lists read and save as before. An older SDK rejects a file that uses the new fields.

### Determinism and cost

Identical settings, manifest, heightmap and area files produce deterministic chunks independent of worker count. Changing grid changes erosion boundaries and heightmap stretching, so an overlapping region need not stay identical. Rule order affects results. Terrain height quantization and chunk height-span limits still apply.

Indicative Windows measurements on 16 logical cores: 16×16 chunks took about 12 s, 32×32 about 52 s from applying to visible terrain. About 80 KiB per chunk is a disk estimate, not GPU or peak CPU memory. Settings, hardware, caches and preview reuse change timings and sizes.

## Examples

### Minimal noise

Create a terrain, save it as `Assets/terrain/island.rveterrain`, then write this sibling `Assets/terrain/island.rveterraingen` while settings are clean. Reopen Generate…, inspect Preview, choose Generate All, confirm and Save. The initial manifest's layer is used.

```toml
version = 1
[grid]
origin = [0, 0]
size = [1, 1]
```

### Mountains with rock, grass and foliage

In the manifest Inspector prepare grass layer ID 0, rock layer ID 1 and grass foliage type ID 0 with its texture. Save the following as `Assets/terrain/island.rveterraingen`, preview and Generate All, then Save. Grass is the base and steep slopes receive rock; foliage avoids steep slopes. Apply Layers or Apply Foliage can later replace just that data after brush sculpting.

```toml
seed = 42
[grid]
origin = [-2, -2]
size = [4, 4]
[base]
kind = "noise"
ridges = 0.6
[[layers]]
layer = 0
[[layers]]
layer = 1
slope = [28.0, 90.0]
slope_falloff = 8.0
noise = 0.2
[[foliage]]
type = 0
density = 140
height = [-50.0, 100.0]
slope = [0.0, 25.0]
coverage = 0.65
patch_size = 12.0
```

### Minimal PNG import

Put a grayscale PNG at `Assets/maps/height.png`. Replace the sibling settings with this file, preview, Generate All and Save.

```toml
[grid]
origin = [0, 0]
size = [1, 1]
[base]
kind = "heightmap"
path = "maps/height.png"
min_height = 0.0
max_height = 120.0
[erosion]
enabled = false
```

### RAW landscape import

Export a headerless 1025×1025 little-endian u16 map to `Assets/maps/valley.r16`. Use the following sibling settings for an eight-by-eight grid with erosion and small noise detail. Prepare layers 0/1 and foliage type 0 as above, then preview, Generate All and Save.

```toml
seed = 719
[grid]
origin = [-4, -4]
size = [8, 8]
[base]
kind = "heightmap"
path = "maps/valley.r16"
min_height = -30.0
max_height = 260.0
detail = 2.0
raw_size = [1025, 1025]
raw_endian = "little"
[erosion]
strength = 0.3
[[layers]]
layer = 0
[[layers]]
layer = 1
slope = [30.0, 90.0]
slope_falloff = 5.0
[[foliage]]
type = 0
density = 120
slope = [0.0, 22.0]
coverage = 0.7
patch_size = 18.0
```

### Paint imported classes over noise

An area can supply masks and roads without its heights. Import an OSM file to `Assets/maps/village.rvegeo` as described in [Real-world terrain](real-world-terrain.md), prepare layers 0 to 2 and foliage type 0, and use these settings. Rolling hills get graded roads, painted fields and a forest.

```toml
seed = 11
[grid]
origin = [-2, -2]
size = [4, 4]
[geo]
path = "maps/village.rvegeo"
[base]
kind = "noise"
amplitude = 40.0
feature_size = 600.0
[[layers]]
layer = 0
[[layers]]
layer = 1
areas = ["farmland"]
area_falloff = 4.0
[[layers]]
layer = 2
areas = ["road", "track"]
area_falloff = 1.0
[[foliage]]
type = 0
density = 255
areas = ["forest"]
exclude_areas = ["road", "track", "water"]
```

### Agent workflow

See [generation MCP tools](mcp-tools.md#terrain_generate) for minimal and realistic requests, status polling, cancellation and permission rules. Set settings, apply, poll until completion and save the scene through the editor or save_scene. There is no Lua or guest Rust generation API.

## Pitfalls

Saving a 32x32 terrain can take several seconds and blocks the editor (measured 2-8 seconds).

Generate All overwrites brush work and removes out-of-grid chunks. Save first and keep source control copies; history is bounded. Exact describes only the preview piece. A draft has no foliage and does not promise final fine relief. Preview can temporarily hide real terrain in Game. Application is asynchronous: an accepted job is not proof of successful calculation or GPU publication. Check status and errors before saving. Heightmap dimensions and RAW byte order must match the exported file. Changing the bytes of a heightmap or `.rvegeo` area invalidates preview and discards a running calculation. Generate All reports the number of vertices beside roads that are steeper than requested; see [road settings](real-world-terrain.md#road-settings). Windows timings are indicative; macOS performance is not established by those measurements.

## See also

[Real-world terrain](real-world-terrain.md) · [Terrain tools](terrain-tools.md) · [Terrain format](../scenes/terrain.md) · [MCP tools](mcp-tools.md) · [Shortcuts](shortcuts.md)
