# MCP tool reference

Use these names in `tools/call`. Each signature describes the complete arguments object. Read successful JSON values from `result.structuredContent`. The text item repeats that JSON. A tool failure sets `result.isError`. A protocol error has a top-level `error` instead.

## Concepts

A question mark marks an optional key. Omit it to use the default. Empty parentheses mean `{}`. Arrays use brackets, alternatives use a slash, and quoted values are exact strings. Objects reject additional keys in the advertised schema. Component data and script parameters depend on the project. Read their schema before writing.

Examples are independent. Assume an open starter scene unless the example specifies another state. Empty lists illustrate empty folders, logs or scenes. File operations assume the named inputs exist and destinations are free. For the prefab examples use an owned object named lamp with ID lamp, then an instance with pending overrides. Generated IDs depend on existing objects. Each pair shows a POST body and the decoded reply, without HTTP or event framing.

## Reference

### terrain_generate

An empty terrain can be generated or previewed with an explicit Grid; generation creates missing chunks, and Undo restores the empty terrain. Without chunks or an explicit Grid, generation reports an error. Grid controls initially show 1x1 at 0,0 for empty terrain; edit the grid to set it explicitly. Apply Layers/Foliage requires existing chunks.

MCP set and apply actions cancel an active preview. An active apply or editor modal still rejects these actions.


`terrain_generate(path?: string, object?: string, action: "set"/"apply"/"apply_layers"/"apply_foliage", settings?: object)`

Requires `edit_scene`, stopped Play, an open project and scene. Supply exactly one `path` (terrain manifest relative to Assets, must resolve to an existing file) or `object` (scene object ID with a loaded terrain). The path target is loaded into the scene's terrain registry if needed. No additional arguments are allowed. New calls reject an active apply worker or editor modal. Apply actions also reject a running [real-world import](#terrain_geo_import) of any terrain. A preview worker is cancelled before applying.

`set` requires `settings`, a partial JSON object using the complete [generator settings reference](terrain-generation.md#settings-file). Nested objects merge recursively, arrays replace entirely (empty arrays clear rules), and `grid: null` restores the current chunks' bounding rectangle. Changing `base.kind` replaces the base object rather than retaining fields from the previous kind; noise uses defaults, heightmap requires path, min_height and max_height, and geo requires the `geo` section with an imported area. `geo: null` removes the area, which fails while the base or a rule uses it, and `geo.height_scale: null` makes heights follow `geo.scale`. Setting `base.kind` to geo does not change erosion, unlike the window and `terrain_geo_import`; set weaker erosion yourself. A `set` during a real-world import of the same terrain is accepted, but then the import leaves the settings alone. Unknown fields, invalid ranges and IDs absent from the terrain manifest reject the entire update. A successful edit creates one Undo step and returns `{"settings": object}` with the accepted settings. It does not save files.

`apply` starts Generate All; `apply_layers` and `apply_foliage` require at least one corresponding rule. Apply uses current settings; supply a separate set call first (settings on an apply call is unused). No confirmation is shown. Success returns `job_id` (monotonically increasing integer), `overwritten`, `created`, `removed` (integer chunk counts) and `estimated_bytes` (integer, 80 KiB per output chunk). The additional `working_bytes` and `staging_bytes` estimates cover base computation and disk staging. The worker also checks input files, retained previews and available space. Acceptance is asynchronous; poll status before saving. Partial applies preserve existing heights and footprint.

Errors set `result.isError`: missing permissions, project or scene, invalid target/path/object or action, Play, active apply/modal, invalid settings file, invalid update, missing rules, unsupported grid or a running import. Failures to read or decode the heightmap or the `.rvegeo` area appear in status. Later worker and GPU errors appear in status. Invalid settings files must be repaired externally before set/apply.

Minimal: with a loaded terrain object `ground`, generate using its current defaults:

```json
{"jsonrpc":"2.0","id":110,"method":"tools/call","params":{"name":"terrain_generate","arguments":{"object":"ground","action":"apply"}}}
```

Realistic: prepare grass layer 0, rock layer 1 and foliage type 0 in Inspector. Set mountains with ordered rules, then apply, poll status and save with save_scene once successful:

```json
{"jsonrpc":"2.0","id":111,"method":"tools/call","params":{"name":"terrain_generate","arguments":{"path":"terrain/island.rveterrain","action":"set","settings":{"seed":42,"grid":{"origin":[-2,-2],"size":[4,4]},"base":{"kind":"noise","ridges":0.6},"layers":[{"layer":0},{"layer":1,"slope":[28,90],"slope_falloff":8}],"foliage":[{"type":0,"density":140,"slope":[0,25],"coverage":0.65,"patch_size":12}]}}}}
```

```json
{"jsonrpc":"2.0","id":112,"method":"tools/call","params":{"name":"terrain_generate","arguments":{"path":"terrain/island.rveterrain","action":"apply"}}}
```

For PNG import use this complete replacement base; the source must exist in Assets. This can be followed by the same apply/status/save sequence:

```json
{"jsonrpc":"2.0","id":113,"method":"tools/call","params":{"name":"terrain_generate","arguments":{"object":"ground","action":"set","settings":{"base":{"kind":"heightmap","path":"maps/height.png","min_height":0,"max_height":120},"erosion":{"enabled":false}}}}}
```

For an imported area, set the relief, roads and rules by class. `ground` needs layers 0–2 and foliage type 0:

```json
{"jsonrpc":"2.0","id":119,"method":"tools/call","params":{"name":"terrain_generate","arguments":{"object":"ground","action":"set","settings":{"geo":{"path":"terrain/town.rvegeo","scale":0.5,"roads":{"smoothing":60,"reach":64}},"base":{"kind":"geo","detail":1.5},"erosion":{"strength":0.1,"duration":0.2,"rain":0.3,"thermal":0.1},"layers":[{"layer":0},{"layer":1,"areas":["forest"],"area_falloff":6},{"layer":2,"areas":["road"],"area_falloff":1}],"foliage":[{"type":0,"density":255,"areas":["forest"],"exclude_areas":["road","water"]}]}}}}
```

### terrain_generate_status

`terrain_generate_status(path?: string, object?: string)`

Requires `read`. Target arguments and errors for project/scene/path/object resolution are the same as terrain_generate; exactly one target is required, no additional fields. Available during editor modals and Play. Reading may load a path target into the terrain registry.

| Response field | Meaning |
|---|---|
| settings | Effective settings object, or null if the settings file is invalid; includes resolved grid when validation succeeds |
| grid | Resolved `{origin:[x,z],size:[width,depth]}`, or null on input validation failure |
| state | idle, previewing, preview_ready, running, uploading, done or failed |
| stage | idle, preview, draft, coarse, tile, roads, chunks, cached chunks, prepare, snapshots, layers, foliage, cancelling, uploading, done, failed or validation, as applicable |
| progress | Number clamped to 0–1 for the current stage; not elapsed-time prediction; cancellation reports 0 |
| last_error | Error string or null, including validation, worker and GPU errors; import errors are in geo_import |
| steep_road_vertices | Number of vertices beside graded roads that are steeper than `geo.roads.slope`, for the current preview or finished generation; 0 for a draft, null otherwise |
| geo_import | null, or the running or last real-world import of this terrain, described below |
| last_apply | null for a terrain without a tracked last apply, otherwise `{job_id: integer, finished: boolean, result: null/"done"/"failed"/"cancelled", steep_road_vertices: integer}` |

| geo_import field | Meaning |
|---|---|
| job_id | Integer returned by terrain_geo_import; import jobs are numbered separately from generation jobs |
| output | Path of the `.rvegeo` file relative to Assets |
| state | running, cancelling, cancelled, failed or done |
| progress | Number 0–1; 1 when done, 0 after cancellation or failure |
| error | Error string when failed, otherwise null |
| report | Only when done: `{filled_percent: number, skipped: integer, objects: {class: integer, ...}}` with all 14 classes |
| settings_error | Only when done: null, or the reason why the file was saved but the generator settings were left alone |
| attribution | Only when done: `"© OpenStreetMap contributors"` for OSM data, otherwise null. Credit it in the game |

GPU failure reports state failed, stage uploading, preserving CPU data and Undo. A cancelled job can return to idle with last_apply.result cancelled. Only the most recent tracked apply is retained, not a history of job IDs. Hidden/unreferenced terrain may finish before deferred GPU publication.

Minimal status request:

```json
{"jsonrpc":"2.0","id":114,"method":"tools/call","params":{"name":"terrain_generate_status","arguments":{"object":"ground"}}}
```

Realistic polling request during the apply modal (repeat until last_apply.finished, then check result and last_error):

```json
{"jsonrpc":"2.0","id":115,"method":"tools/call","params":{"name":"terrain_generate_status","arguments":{"path":"terrain/island.rveterrain"}}}
```

### terrain_generate_cancel

`terrain_generate_cancel(path?: string, object?: string)`

Requires `edit_scene`, stopped Play and the same exactly-one-target arguments, with no additional fields. Available during the generation calculation modal; permission is rechecked before this modal exception. It cancels a running real-world import of the terrain first, otherwise the tracked running/cancelling calculation of that terrain. An import that is already writing its file cannot be cancelled and returns an error; a cancelled import writes no file. Returns `{"cancel_requested": true, "job_id": integer}`. Poll status to observe completion. Finished work and GPU uploading fail with an error; cancellation is not Undo. Other failures include missing permission/project/scene, invalid target and Play. Other modifying tools remain blocked by modals.

Minimal cancellation while ground is calculating:

```json
{"jsonrpc":"2.0","id":116,"method":"tools/call","params":{"name":"terrain_generate_cancel","arguments":{"object":"ground"}}}
```

Realistic cancellation after status shows running for the path target, followed by a status poll:

```json
{"jsonrpc":"2.0","id":117,"method":"tools/call","params":{"name":"terrain_generate_cancel","arguments":{"path":"terrain/island.rveterrain"}}}
```

```json
{"jsonrpc":"2.0","id":118,"method":"tools/call","params":{"name":"terrain_generate_status","arguments":{"path":"terrain/island.rveterrain"}}}
```

### terrain_geo_import

`terrain_geo_import(path?: string, object?: string, output: string, files?: [string], osm?: string, center?: {lat: number, lon: number}, size_km?: number, overwrite?: boolean)`

Start a background import of GeoTIFF heights and OpenStreetMap objects into a `.rvegeo` file. Requires both `assets` and `edit_scene`, stopped Play, an open project and scene. Supply exactly one of `path` and `object`, as in terrain_generate. [Real-world terrain](real-world-terrain.md) describes supported files, classes and the resulting settings.

| Field | JSON type and limits | Default |
|---|---|---|
| `output` | `string`, a `.rvegeo` path relative to Assets in an existing folder | required |
| `files` | `[string]`, at most 16 absolute paths of GeoTIFF files in one coordinate system; where files overlap, the first one with data wins | none; `osm` is required then |
| `osm` | `string`, absolute path of an `.osm` or `.osm.pbf` file, at most 2 GiB | none; `files` is required then |
| `center` | `{lat, lon}` in WGS84 degrees, lat −80–84, lon −180–180 | Center of the height files; required without `files` |
| `size_km` | `number` 1–200, side of the square area | Covers the terrain grid at the current `geo.scale` and `geo.offset` |
| `overwrite` | `boolean`; allow replacing an existing file. Undo does not restore its old content | `false` |

Returns `job_id` (integer) and `output` (string). Acceptance is asynchronous: poll `geo_import` in terrain_generate_status until its state is done, failed or cancelled, and cancel with terrain_generate_cancel. Source files are read in place and not copied.

On success one Undo step sets `geo.path`. With heights it also sets `geo.base_height` to the lowest height of the area and `base.kind` to geo, and replaces erosion that still has its defaults with weaker values. If the scene, the terrain or its generator settings changed meanwhile, the file is kept and `settings_error` tells why the settings were left alone. The import saves no scene and generates nothing: call terrain_generate and save_scene next.

Errors set `result.isError`: missing permission, project or scene, invalid target, Play, an active job, import or editor modal, no source files, a relative or missing source path, a symbolic link, center or size out of range, an output outside Assets or without the `.rvegeo` extension, and an existing output without `overwrite`. Errors in the contents of files appear in status.

Minimal: import heights for the object `ground`. Center and size are chosen automatically.

```json
{"jsonrpc":"2.0","id":120,"method":"tools/call","params":{"name":"terrain_geo_import","arguments":{"object":"ground","files":["/data/dem.tif"],"output":"ground.rvegeo"}}}
```

Realistic: import a town with roads and land use, replacing an earlier import, then poll, set rules with the terrain_generate example above, apply and save.

```json
{"jsonrpc":"2.0","id":121,"method":"tools/call","params":{"name":"terrain_geo_import","arguments":{"path":"terrain/town.rveterrain","files":["/data/dem-west.tif","/data/dem-east.tif"],"osm":"/data/town.osm.pbf","center":{"lat":46.5,"lon":8.25},"size_km":4.1,"output":"terrain/town.rvegeo","overwrite":true}}}
```

```json
{"jsonrpc":"2.0","id":122,"method":"tools/call","params":{"name":"terrain_generate_status","arguments":{"path":"terrain/town.rveterrain"}}}
```

### terrain_brush

Apply one undoable terrain stroke. Requires `edit_scene`, an open editable scene and a loaded terrain object. Any pending UI stroke is committed first, including before request validation. See [Terrain tools](terrain-tools.md) for falloff, per-dab formulas, warnings and publication behavior.

| Argument | JSON type, requiredness and limits | Default |
|---|---|---|
| `object` | Required string, scene object ID with loaded terrain | None |
| `tool` | Required string: `raise`, `lower`, `smooth`, `flatten`, `noise`, `paint_layer`, `paint_foliage`, `erase_foliage` | None |
| `points` | Required array of 1–1,024 finite number pairs `[x, z]` in world metres; object X/Z translation is subtracted | None |
| `radius` | Required finite number, 0.1–min(128, 128 × Cell Size), metres | None |
| `strength` | Required finite number, 0–1 | None |
| `hardness` | Optional finite number, 0–1 | 0.5 |
| `spacing` | Optional finite number, 0.05–2, fraction of radius between dabs | 0.25 |
| `target_height` | Finite number required for `flatten`; terrain-local metres, subject to quantization and height-span limits | None |
| `noise_scale` | Optional finite number greater than zero, metres | 10 |
| `layer_id` | Integer required for `paint_layer`, 0–255 syntactically; must identify an existing layer (valid manifest IDs are 0–254) | None |
| `foliage_type_id` | Integer required for `paint_foliage`, 0–255 syntactically; must identify an existing type (valid manifest IDs are 0–254) | None |
| `density` | Integer 1–255 required for `paint_foliage`; optional for other tools | 255 for other tools |

Supplied numeric options are validated even when unused by the tool. No additional arguments are advertised. Returns `{"changed_chunks": integer, "warnings": [string, ...]}`: the number of distinct changed chunks and any skipped-chunk warning. A no-op returns zero and adds no Undo entry. A changed request adds one entry.

The whole path is checked before painting: at most 4,096 dabs and 64 intersected chunks. A segment cannot exceed 4,096 dab intervals. A dab grid is limited to 4,096 samples per axis and 1,048,576 samples total. Points outside the footprint produce no edits when their brush footprint does not overlap terrain. The limits apply to the request regardless of the size of the terrain. If a listed source or necessary neighbor cannot be read, the entire request rolls back.

Failures set `result.isError`: Play active, no scene, missing permission, object without loaded terrain, unknown tool/layer/type, missing required argument, wrong JSON type, nonfinite or out-of-range numbers, invalid path or work budget. Budget/path preflight rejection leaves this request unapplied. If a dab fails after painting starts, the entire request is rolled back without an Undo entry. Height-span or layer-palette overflow instead skips affected chunks and shared vertices and returns a warning. `target_height` is local even though path points are world coordinates.

Minimal raise: create a terrain object with ID `ground`, stop Play and target a point on its surface.

```json
{"jsonrpc":"2.0","id":90,"method":"tools/call","params":{"name":"terrain_brush","arguments":{"object":"ground","tool":"raise","points":[[10,10]],"radius":2,"strength":0.5}}}
```

Realistic foliage path: add a type in Inspector, use its displayed ID (0 here), and paint a meadow with overlapping dabs. This example assumes Ground covers these world coordinates.

```json
{"jsonrpc":"2.0","id":91,"method":"tools/call","params":{"name":"terrain_brush","arguments":{"object":"ground","tool":"paint_foliage","points":[[10,10],[25,12],[40,18]],"radius":8,"strength":0.8,"hardness":0.6,"spacing":0.25,"foliage_type_id":0,"density":180}}}
```

### Read

Folders default to the corresponding root. Asset paths start below Assets. Project file paths include Assets when applicable. Listing is nonrecursive unless requested. Omit kind or level for all. File access can fail on hidden or restricted paths, invalid UTF-8 or oversize files. The project and scene in status can be null. Hierarchy rows include id, name, parent, children, component kinds and prefab origin. Source defaults to edit. Play inspection requires an embedded session. Missing IDs, components and invalid settings produce tool errors. Console reads start at zero-based sequence 0 by default, include that sequence and return up to 100 entries by default. Each entry has sequence, level and message. Script entries can have a null schema when declarations are unavailable. Feed next_since back as since to continue.

### editor_status

`editor_status()`

Current editor, project, scene, selection, and permissions. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `versions,project,scene,dirty,playing,permissions,selection,panel_sizes`. **Possible failure** — Session expired.

With no project open.

```json
{"id":2,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"editor_status"}}
```

```json
{"id":2,"jsonrpc":"2.0","result":{"content":[{"text":"{\"dirty\":false,\"panel_sizes\":{\"game\":[0,0],\"scene\":[0,0]},\"permissions\":{\"assets\":false,\"build\":false,\"edit_scene\":false,\"play\":false,\"read\":true},\"playing\":false,\"project\":null,\"scene\":null,\"selection\":null,\"versions\":{\"editor\":\"<editor version>\",\"engine_mcp\":\"<version>\",\"engine_project\":\"<version>\"}}","type":"text"}],"structuredContent":{"dirty":false,"panel_sizes":{"game":[0,0],"scene":[0,0]},"permissions":{"assets":false,"build":false,"edit_scene":false,"play":false,"read":true},"playing":false,"project":null,"scene":null,"selection":null,"versions":{"editor":"<editor version>","engine_mcp":"<version>","engine_project":"<version>"}}}}
```

### list_assets

`list_assets(folder?: string, recursive?: boolean, kind?: "scene"/"prefab"/"camera_settings"/"post_process"/"screen_shader"/"physics_material"/"material"/"shader"/"model"/"texture"/"hdr"/"audio"/"script"/"other")`

List files and folders below the project Assets directory. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `folder` | `string` | Assets root |
| `recursive` | `boolean` | false |
| `kind` | `"scene"/"prefab"/"camera_settings"/"post_process"/"screen_shader"/"physics_material"/"material"/"shader"/"model"/"texture"/"hdr"/"audio"/"script"/"other"` | all |

Returns `assets`. **Possible failure** — Missing folder.

```json
{"id":3,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"folder":"empty"},"name":"list_assets"}}
```

```json
{"id":3,"jsonrpc":"2.0","result":{"content":[{"text":"{\"assets\":[]}","type":"text"}],"structuredContent":{"assets":[]}}}
```

### list_project_files

`list_project_files(dir?: string)`

List immediate project files without the hidden .rve directory. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `dir` | `string` | project root |

Returns `entries`. **Possible failure** — Invalid project path.

```json
{"id":4,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"dir":"Assets/empty"},"name":"list_project_files"}}
```

```json
{"id":4,"jsonrpc":"2.0","result":{"content":[{"text":"{\"entries\":[]}","type":"text"}],"structuredContent":{"entries":[]}}}
```

### read_text_file

`read_text_file(path: string)`

Read a UTF-8 text file inside the project, up to 1 MiB. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |

Returns `path,content`. **Possible failure** — File exceeds 1 MiB or is not UTF-8.

```json
{"id":5,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"Assets/note.txt"},"name":"read_text_file"}}
```

```json
{"id":5,"jsonrpc":"2.0","result":{"content":[{"text":"{\"content\":\"Ready\",\"path\":\"Assets/note.txt\"}","type":"text"}],"structuredContent":{"content":"Ready","path":"Assets/note.txt"}}}
```

### get_project_settings

`get_project_settings()`

Read project.rveproject and bootstrap.rves settings. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `project,bootstrap` from disk. Missing bootstrap.rves yields null for bootstrap. **Possible failure** — Project closed.

With no project open.

```json
{"id":6,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"get_project_settings"}}
```

```json
{"id":6,"jsonrpc":"2.0","result":{"content":[{"text":"project is not open","type":"text"}],"isError":true}}
```

### get_scene_hierarchy

`get_scene_hierarchy(source?: "edit"/"play")`

Get the expanded scene hierarchy and component kinds. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `source` | `"edit"/"play"` | edit |

Returns `objects,source`. **Possible failure** — Requested world unavailable.

```json
{"id":7,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"get_scene_hierarchy"}}
```

```json
{"id":7,"jsonrpc":"2.0","result":{"content":[{"text":"{\"objects\":[],\"source\":\"edit\"}","type":"text"}],"structuredContent":{"objects":[],"source":"edit"}}}
```

### get_object

`get_object(id: string, source?: "edit"/"play")`

Get an expanded scene object and prefab origin. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `source` | `"edit"/"play"` | edit |

Returns `object,origin,source`. **Possible failure** — Unknown ID.

```json
{"id":8,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"missing"},"name":"get_object"}}
```

```json
{"id":8,"jsonrpc":"2.0","result":{"content":[{"text":"object \"missing\" was not found","type":"text"}],"isError":true}}
```

### get_component

`get_component(id: string, kind: "transform"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"spline"/"spline_mesh"/"trail_renderer")`

Get one component from an expanded scene object. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `kind` | `"transform"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"spline"/"spline_mesh"/"trail_renderer"` | required |

Returns `id,kind,value`. **Possible failure** — Component absent.

```json
{"id":9,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","kind":"camera"},"name":"get_component"}}
```

```json
{"id":9,"jsonrpc":"2.0","result":{"content":[{"text":"object \"cube\" has no camera component","type":"text"}],"isError":true}}
```

### describe_components

`describe_components()`

Describe default fields for each scene component kind. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `components`, an array of objects with `kind` and `default`. **Possible failure** — Request cancelled.

Here the client cancels the pending request before the reply arrives.

```json
{"id":10,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"describe_components"}}
```

```json
{"error":{"code":-32800,"message":"Request cancelled"},"id":10,"jsonrpc":"2.0"}
```

### get_asset_settings

`get_asset_settings(path: string)`

Read a camera, post-process, or physics-material settings asset. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |

Returns `path,settings`. **Possible failure** — Unsupported extension or invalid asset.

```json
{"id":11,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"note.txt"},"name":"get_asset_settings"}}
```

```json
{"id":11,"jsonrpc":"2.0","result":{"content":[{"text":"path must be .camerasettings, .postprocess, or .rvephysmat","type":"text"}],"isError":true}}
```

### get_script_params_schema

`get_script_params_schema(id: string)`

Get declared parameters for scripts attached to an object. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |

Returns `id,lite,heavy`. **Possible failure** — Unknown object.

```json
{"id":12,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"sun"},"name":"get_script_params_schema"}}
```

```json
{"id":12,"jsonrpc":"2.0","result":{"content":[{"text":"{\"heavy\":[],\"id\":\"sun\",\"lite\":[]}","type":"text"}],"structuredContent":{"heavy":[],"id":"sun","lite":[]}}}
```

### get_console_log

`get_console_log(since?: integer 0.., level?: "info"/"warn"/"error", limit?: integer 1..1000)`

Read recent editor console entries. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `since` | `integer 0..` | 0 |
| `level` | `"info"/"warn"/"error"` | all |
| `limit` | `integer 1..1000` | 100 |

Returns `entries,next_since`. **Possible failure** — Invalid level or negative cursor.

```json
{"id":13,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"get_console_log"}}
```

```json
{"id":13,"jsonrpc":"2.0","result":{"content":[{"text":"{\"entries\":[],\"next_since\":0}","type":"text"}],"structuredContent":{"entries":[],"next_since":0}}}
```


### Read images

With only view, capture the panel if visible or render offscreen if hidden. The PNG is base64 image content accompanied by view, source, camera, width, height and, for offscreen renders, warmup_frames. A camera ID or either dimension requests an offscreen render. Omitted dimensions use the last valid view size or 1280 × 720. The renderer may impose a smaller maximum. Offscreen warmup defaults to 8 frames. A missing camera, unavailable renderer, concurrent capture or scene switch can fail the request.

### capture_view

An offscreen camera adds a terrain view alongside Scene and Game. Each streamed terrain can use at most 16 placement/view pairs and must fit its page budget. For example, six placements fit two views but cannot add a third. In that case only the capture fails.

`capture_view(view: "scene"/"game", camera_id?: string, width?: integer 1..4096, height?: integer 1..4096, warmup_frames?: integer 1..64)`

Capture the Scene or Game panel as PNG, or render an offscreen view from the editor camera, the game camera, or a camera object. Requires `read`.

| Field | JSON type and limits | Default |
|---|---|---|
| `view` | `"scene"/"game"` | required |
| `camera_id` | `string` | view camera |
| `width` | `integer 1..4096` | view or 1280 |
| `height` | `integer 1..4096` | view or 720 |
| `warmup_frames` | `integer 1..64` | 8 |

Returns an image item with base64 PNG data and MIME type `image/png`, plus text and structured metadata. **Possible failure** — Camera unavailable or capture busy.

```json
{"id":14,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"camera_id":"cube","view":"game"},"name":"capture_view"}}
```

```json
{"id":14,"jsonrpc":"2.0","result":{"content":[{"text":"camera 'cube' was not found or has no camera component","type":"text"}],"isError":true}}
```


### Edit scene

Requires an editable scene outside Play. Use existing IDs. An empty selection array clears selection. Creation defaults to the root at [0,0,0]. Duplicate defaults to selection. Use null to detach a child. Cycles, conflicting IDs and restricted prefab edits can fail. Both rename operations change IDs. Transform fields include position, rotation in degrees and scale (three numbers each). Component merge defaults to true. For replacement supply the entire value. Transform cannot be removed. Use the exact lite script path returned by get_script_params_schema (no leading slash). Match script and parameter names and types to get_script_params_schema. Children are excluded by default when enabling static. Undo and redo report whether anything changed.

### select_objects

`select_objects(ids: [string])`

Replace the current selection with the listed scene object ids. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `ids` | `[string]` | required |

Returns `selection`. **Possible failure** — Unknown ID.

```json
{"id":15,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"ids":[]},"name":"select_objects"}}
```

```json
{"id":15,"jsonrpc":"2.0","result":{"content":[{"text":"{\"selection\":[]}","type":"text"}],"structuredContent":{"selection":[]}}}
```

### create_object

`create_object(kind: "empty"/"camera"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"volumetric_fog"/"mesh"/"prefab", parent?: string/null, position?: [number] ×3, model?: string, prefab?: string)`

Create one scene object. Mesh and prefab kinds require their respective asset path. A projector is a shadowed spot light with a projector component. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `kind` | `"empty"/"camera"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"volumetric_fog"/"mesh"/"prefab"` | required |
| `parent` | `string/null` | root |
| `position` | `[number] ×3` | [0,0,0] |
| `model` | `string` | required for mesh |
| `prefab` | `string` | required for prefab |

Returns `id`. **Possible failure** — Missing model or prefab asset.

```json
{"id":16,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"kind":"empty"},"name":"create_object"}}
```

```json
{"id":16,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"object\"}","type":"text"}],"structuredContent":{"id":"object"}}}
```

### delete_objects

`delete_objects(ids: [string] nonempty)`

Delete the listed objects and their descendants in one undoable scene edit. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `ids` | `[string] nonempty` | required |

Returns `deleted`. **Possible failure** — Invalid target.

```json
{"id":17,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"ids":["cube"]},"name":"delete_objects"}}
```

```json
{"id":17,"jsonrpc":"2.0","result":{"content":[{"text":"{\"deleted\":[\"cube\"]}","type":"text"}],"structuredContent":{"deleted":["cube"]}}}
```

### duplicate_objects

`duplicate_objects(ids?: [string])`

Duplicate the listed objects, or the current selection when ids is omitted. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `ids` | `[string]` | selection |

Returns `ids`. **Possible failure** — No valid selection.

```json
{"id":18,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"ids":["cube"]},"name":"duplicate_objects"}}
```

```json
{"id":18,"jsonrpc":"2.0","result":{"content":[{"text":"{\"ids\":[\"cube-1\"]}","type":"text"}],"structuredContent":{"ids":["cube-1"]}}}
```

### set_parent

`set_parent(id: string, parent: string/null)`

Set an object's parent; pass null to make it a root object. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `parent` | `string/null` | required |

Returns `id,parent`. **Possible failure** — Parent cycle.

```json
{"id":19,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","parent":null},"name":"set_parent"}}
```

```json
{"id":19,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"cube\",\"parent\":null}","type":"text"}],"structuredContent":{"id":"cube","parent":null}}}
```

### rename_object

`rename_object(id: string, new_id: string)`

Change an object's id and update references. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `new_id` | `string` | required |

Returns `id`. **Possible failure** — ID collision.

```json
{"id":20,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","new_id":"box"},"name":"rename_object"}}
```

```json
{"id":20,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"box\"}","type":"text"}],"structuredContent":{"id":"box"}}}
```

### change_id

`change_id(id: string, new_id: string)`

Change an object's id and update references. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `new_id` | `string` | required |

Returns `id`. **Possible failure** — ID collision.

```json
{"id":21,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","new_id":"box"},"name":"change_id"}}
```

```json
{"id":21,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"box\"}","type":"text"}],"structuredContent":{"id":"box"}}}
```

### set_transform

`set_transform(id: string, transform: object)`

Replace an object's transform. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `transform` | `object` | required |

Returns `id`. **Possible failure** — Malformed vector.

`position` holds 32-bit floats. When an object has an [exact position](../scenes/scene-files.md#precise-positions), axes equal to the value you read keep their exact part and changed axes are replaced. Send `position_parts` with `sector` and `offset` instead of `position` to set exact coordinates. `set_component` with `kind: "transform"` follows the same rules, and the field you send replaces the other one. `get_component` returns the field stored in the scene. With `source: "play"`, `get_object` always returns `position` and adds `position_parts` when the exact position differs from it.

```json
{"id":22,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","transform":{"position":[1,2,3],"rotation":[0,0,0],"scale":[1,1,1]}},"name":"set_transform"}}
```

```json
{"id":22,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"cube\"}","type":"text"}],"structuredContent":{"id":"cube"}}}
```

### set_component

`set_component(id: string, kind: "transform"/"terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"ui_canvas"/"spline"/"spline_mesh"/"trail_renderer", value: object, merge?: boolean)`

Merge component JSON over its current value by default, validate, and store one undoable edit. Setting a projector adds a spot_light when the object has none. A projector takes one source: image (PNG) or video (MP4, M4V, MOV; loop and playing default to true). To switch the source, set the other field to null in the same call. Requires `edit_scene`.

Create [player and NPC controllers](../scenes/characters.md) in Hierarchy before editing them with this tool. You can add `vision` and `hearing` directly.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `kind` | `"transform"/"terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"ui_canvas"/"spline"/"spline_mesh"/"trail_renderer"` | required |
| `value` | `object` | required |
| `merge` | `boolean` | true |

Returns `id,kind`. **Possible failure** — Invalid component fields.

```json
{"id":23,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","kind":"transform","value":{"position":[0,2,0]}},"name":"set_component"}}
```

```json
{"id":23,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"cube\",\"kind\":\"transform\"}","type":"text"}],"structuredContent":{"id":"cube","kind":"transform"}}}
```

### Projector fields

For `kind: "projector"`, `value` takes `shape` (`"cone"` by default or `"rect"`) and one optional source: `image`, the virtual path of a PNG, or `video`, the path of an MP4, M4V or MOV file. `loop` and `playing` control the video and default to `true`. The tool registers the file in the scene assets. With the default merge, `null` clears a source and the beam turns white. To replace a picture with a video, clear `image` in the same call, otherwise validation fails. Color, intensity, range, angles and shadows belong to the `spot_light` of the same object.

```json
{"jsonrpc":"2.0","id":113,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"beam","kind":"projector","value":{"shape":"rect","image":"/img/slide.png"}}}}
{"jsonrpc":"2.0","id":115,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"beam","kind":"projector","value":{"image":null,"video":"/video/clip.mp4","loop":false}}}}
```

### Joint fields

For `kind: "joint"`, `value` uses the fields of the [joint component](../scenes/components.md#joint). The object needs a collider, `connected` must be the ID of another object with a collider, and one of the two bodies must be dynamic. With the default merge, `"connected": null` anchors the joint to the world and `null` also clears the other optional fields. `remove_component` with `collider` also removes joints of other objects to this one. `delete_objects` does the same.

```json
{"jsonrpc":"2.0","id":111,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"door","kind":"joint","value":{"kind":"hinge","connected":"post","anchor":[-0.5,0,0],"limits_deg":[0,100]}}}}
```

```json
{"jsonrpc":"2.0","id":112,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"door","kind":"joint","value":{"break_force":400,"limits_deg":null}}}}
```

### Spline fields

For `kind: "spline"`, `value` uses the fields of the [spline component](../scenes/components.md#spline). `points` is always replaced as a whole. Changing `kind` keeps the handles as they are, so send them together with `bezier`.

```json
{"jsonrpc":"2.0","id":113,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"route","kind":"spline","value":{"kind":"linear","points":[{"position":[0,0,0]},{"position":[4,0,0]}]}}}}
```

### Ribbon and trail fields

For `kind: "spline_mesh"` and `kind: "trail_renderer"`, `value` uses the fields of the [ribbon components](../scenes/ribbons.md#reference). Setting `spline_mesh` on an object without a spline also creates a spline with two points. Removing `spline` removes `spline_mesh` too. Trail points exist only in Play and are not part of the component.

```json
{"jsonrpc":"2.0","id":114,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"sword","kind":"trail_renderer","value":{"source":"blade","blade_end":[0,1.2,0],"lifetime":0.12,"fade_time":0.1}}}}
```

### LOD group modes

For `kind: "lod_group"`, `value` has the fields of the [LOD group component](../scenes/components.md#lod_group). Merging keeps a `cull_distance` or `cull_screen_size` of the previous mode, and thresholds of both modes in one group are an error. Send `merge: false` to change `mode`. `levels` is always replaced as a whole.

```json
{"jsonrpc":"2.0","id":100,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"cube","kind":"lod_group","merge":false,"value":{"mode":"screen_size","levels":[{"model":"models/far.fbx","screen_size":0.3}],"cull_screen_size":0.01}}}}
```

### Terrain collision fields

For `kind: "terrain"`, the optional `stream_distance` is a finite positive number in metres. Omit it on replacement for automatic [chunk streaming](../scenes/terrain.md#chunk-streaming). An invalid value rejects the edit. For example, on the Ground scene below send `{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"ground","kind":"terrain","merge":true,"value":{"stream_distance":640}}}}`.

For `kind: "terrain"`, `set_component` accepts `terrain` (required declared `.rveterrain` path), `casts_shadow` (boolean, default true), `collides` (boolean, default true) and `physics_material` (optional `.rvephysmat` path, default absent). Missing collision material uses friction 0.5 and bounciness 0. The material is added to scene assets. `get_object` returns these settings under `object.terrain`; default-true booleans and an absent material may be omitted. Treat omitted `collides` as true. Unknown fields, invalid paths or a non-static/non-root object reject the edit; incompatible physics components reject physics preparation. Play must be stopped. See [terrain component](../scenes/components.md#terrain) and [Terrain Inspector](terrain-tools.md).

**Minimal toggle.** Open the complete Ground scene from the [terrain component examples](../scenes/components.md#terrain), which uses object ID `ground`, and grant `edit_scene` and `read`. Send these requests through the existing MCP session. The first is undoable; the second returns `object.terrain.collides = false`.

```json
{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"ground","kind":"terrain","value":{"collides":false}}}}
```

```json
{"jsonrpc":"2.0","id":102,"method":"tools/call","params":{"name":"get_object","arguments":{"id":"ground","source":"edit"}}}
```

**Material assignment and removal.** Keep that terrain object, and save `Assets/ground.rvephysmat` with the following complete contents:

```toml
static_friction = 0.7
dynamic_friction = 0.6
bounciness = 0.0
```

Send the assignment, then read it back. To return to the default material, replace the complete component with no material field. Here the terrain created in the first example is at `/Ground.rveterrain`. `merge: false` resets unspecified fields to defaults; the last edit can be undone to restore the material.

```json
{"jsonrpc":"2.0","id":103,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"ground","kind":"terrain","value":{"collides":true,"physics_material":"/ground.rvephysmat"}}}}
```

```json
{"jsonrpc":"2.0","id":104,"method":"tools/call","params":{"name":"get_object","arguments":{"id":"ground","source":"edit"}}}
```

```json
{"jsonrpc":"2.0","id":105,"method":"tools/call","params":{"name":"set_component","arguments":{"id":"ground","kind":"terrain","merge":false,"value":{"terrain":"/Ground.rveterrain","collides":true}}}}
```

### remove_component

`remove_component(id: string, kind: "terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"ui_canvas"/"spline"/"spline_mesh"/"trail_renderer")`

Remove a component using its scene command and validation rules. Removing a spot_light also removes the projector. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `kind` | `"terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"projector"/"environment"/"collider"/"rigid_body"/"character_controller"/"player_controller"/"npc_controller"/"vision"/"hearing"/"joint"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"volumetric_fog"/"network_identity"/"network_transform"/"ui_canvas"/"spline"/"spline_mesh"/"trail_renderer"` | required |

Returns `id,removed`. **Possible failure** — Protected component.

```json
{"id":24,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"sun","kind":"directional_light"},"name":"remove_component"}}
```

```json
{"id":24,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"sun\",\"removed\":\"directional_light\"}","type":"text"}],"structuredContent":{"id":"sun","removed":"directional_light"}}}
```

### set_script_param

`set_script_param(id: string, kind: "lite"/"heavy", script: string, param: string, value: any)`

Set a JSON scalar or array parameter on a lite or heavy script attached to an object. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `kind` | `"lite"/"heavy"` | required |
| `script` | `string` | required |
| `param` | `string` | required |
| `value` | `any` | required |

Returns `id,script,param`. **Possible failure** — Empty parameter name or missing script.

```json
{"id":25,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"cube","kind":"lite","param":"height","script":"scripts/jump.lua","value":3.0},"name":"set_script_param"}}
```

```json
{"id":25,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"cube\",\"param\":\"height\",\"script\":\"scripts/jump.lua\"}","type":"text"}],"structuredContent":{"id":"cube","param":"height","script":"scripts/jump.lua"}}}
```

### set_camera_active

`set_camera_active(id: string, active: boolean)`

Set the active camera through the editor's camera command. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `active` | `boolean` | required |

Returns `id,active`. **Possible failure** — Missing camera.

```json
{"id":26,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"active":true,"id":"camera"},"name":"set_camera_active"}}
```

```json
{"id":26,"jsonrpc":"2.0","result":{"content":[{"text":"{\"active\":true,\"id\":\"camera\"}","type":"text"}],"structuredContent":{"active":true,"id":"camera"}}}
```

### set_static

`set_static(id: string, static: boolean, children?: boolean)`

Set an own scene object's static flag. Turning it off also clears descendants; children=true marks descendants static too. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |
| `static` | `boolean` | required |
| `children` | `boolean` | false |

Returns `id,static`. **Possible failure** — Inherited prefab object.

```json
{"id":27,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"sun","static":false},"name":"set_static"}}
```

```json
{"id":27,"jsonrpc":"2.0","result":{"content":[{"text":"{\"id\":\"sun\",\"static\":false}","type":"text"}],"structuredContent":{"id":"sun","static":false}}}
```

### undo

`undo()`

Undo one scene edit. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `changed`. **Possible failure** — Scene unavailable.

```json
{"id":28,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"undo"}}
```

```json
{"id":28,"jsonrpc":"2.0","result":{"content":[{"text":"{\"changed\":true}","type":"text"}],"structuredContent":{"changed":true}}}
```

### redo

`redo()`

Redo one scene edit. Requires `edit_scene`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `changed`. **Possible failure** — Scene unavailable.

```json
{"id":29,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"redo"}}
```

```json
{"id":29,"jsonrpc":"2.0","result":{"content":[{"text":"{\"changed\":true}","type":"text"}],"structuredContent":{"changed":true}}}
```


### Assets

Save untitled scenes with an explicit .rvescene path. Discard defaults to false. Save first to avoid losing work. Use a project directory for open_project and Assets-relative destinations for asset operations. Import defaults to the Assets root and rejects directories or unsupported files. Invalid paths, destination conflicts, missing settings assets, invalid prefab targets and filesystem errors can fail writes. File changes can outlive scene undo. Text writes overwrite existing contents. Rename refuses an existing destination. Import adds a numeric suffix to resolve collisions. Prefab creation writes prefabs/{id}.rveprefab and rejects path separators or an existing file. Settings writes replace the settings of an existing .camerasettings, .postprocess or .rvephysmat file.

### save_scene

With pending terrain work the response waits for the terrain transaction and the document write. Cancellation, disconnect or the 120-second deadline can stop preparation. Once commit starts the editor finishes the transaction or rolls it back even if the client leaves. After a timeout check the scene and editor log before retrying.

`save_scene(path?: string)`

Save the current scene to its existing path or an explicit Assets path. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | current scene |

Returns `path`. **Possible failure** — Untitled scene without path.

```json
{"id":30,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"scenes/review.rvescene"},"name":"save_scene"}}
```

```json
{"id":30,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"scenes/review.rvescene\"}","type":"text"}],"structuredContent":{"path":"scenes/review.rvescene"}}}
```

### open_scene

`open_scene(path: string, discard_changes?: boolean)`

Open a scene from Assets; discard_changes must be true to discard a dirty scene. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |
| `discard_changes` | `boolean` | false |

Returns `path`. **Possible failure** — Unsaved changes.

```json
{"id":31,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"scenes/main.rvescene"},"name":"open_scene"}}
```

```json
{"id":31,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"scenes/main.rvescene\"}","type":"text"}],"structuredContent":{"path":"scenes/main.rvescene"}}}
```

### new_scene

`new_scene(discard_changes?: boolean)`

Replace the current scene with a new untitled scene; dirty scenes require discard_changes. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `discard_changes` | `boolean` | false |

Returns `created`. **Possible failure** — Unsaved changes.

```json
{"id":32,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"new_scene"}}
```

```json
{"id":32,"jsonrpc":"2.0","result":{"content":[{"text":"{\"created\":true}","type":"text"}],"structuredContent":{"created":true}}}
```

### open_project

`open_project(dir: string, discard_changes?: boolean)`

Open a directory containing project.rveproject; dirty state requires discard_changes. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `dir` | `string` | required |
| `discard_changes` | `boolean` | false |

Returns `project[,scripts_build]`. **Possible failure** — Unsaved changes or invalid project.

Here the permission is off, so the editor does not perform the operation.

```json
{"id":33,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"dir":"Orbit"},"name":"open_project"}}
```

```json
{"id":33,"jsonrpc":"2.0","result":{"content":[{"text":"Permission `assets` is disabled","type":"text"}],"isError":true}}
```

### write_asset_settings

`write_asset_settings(path: string, value: object)`

Validate and save an existing camera, post-process, or physics-material settings asset. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |
| `value` | `object` | required |

Returns `path`. **Possible failure** — Missing file or invalid settings.

Here the permission is off, so the editor does not perform the operation.

```json
{"id":34,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"cameras/default.camerasettings","value":{}},"name":"write_asset_settings"}}
```

```json
{"id":34,"jsonrpc":"2.0","result":{"content":[{"text":"Permission `assets` is disabled","type":"text"}],"isError":true}}
```

### create_folder

`create_folder(path: string)`

Create a folder below Assets. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |

Returns `path`. **Possible failure** — Invalid destination.

```json
{"id":35,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"empty"},"name":"create_folder"}}
```

```json
{"id":35,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"empty\"}","type":"text"}],"structuredContent":{"path":"empty"}}}
```

### write_text_file

`write_text_file(path: string, content: string)`

Write UTF-8 text to a file below Assets. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |
| `content` | `string` | required |

Returns `path`. **Possible failure** — Path outside Assets.

```json
{"id":36,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"content":"Ready","path":"note.txt"},"name":"write_text_file"}}
```

```json
{"id":36,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"note.txt\"}","type":"text"}],"structuredContent":{"path":"note.txt"}}}
```

### rename_asset

`rename_asset(path: string, new_path: string)`

Rename a file or folder within Assets. References in scenes and URIs inside glTF models are not updated; use the Project panel for that. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |
| `new_path` | `string` | required |

Returns `path`. **Possible failure** — Destination exists.

```json
{"id":37,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"new_path":"done.txt","path":"note.txt"},"name":"rename_asset"}}
```

```json
{"id":37,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"done.txt\"}","type":"text"}],"structuredContent":{"path":"done.txt"}}}
```

### delete_asset

`delete_asset(path: string)`

Delete a file or folder below Assets. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `path` | `string` | required |

Returns `deleted`. **Possible failure** — Protected path.

```json
{"id":38,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"path":"done.txt"},"name":"delete_asset"}}
```

```json
{"id":38,"jsonrpc":"2.0","result":{"content":[{"text":"{\"deleted\":\"done.txt\"}","type":"text"}],"structuredContent":{"deleted":"done.txt"}}}
```

### import_files

`import_files(files: [string] nonempty, folder?: string)`

Copy external files into Assets and refresh the Project tree. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `files` | `[string] nonempty` | required |
| `folder` | `string` | Assets root |

Returns `imported`. **Possible failure** — Unsupported file or directory.

```json
{"id":39,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"files":["/tmp/texture.png"]},"name":"import_files"}}
```

```json
{"id":39,"jsonrpc":"2.0","result":{"content":[{"text":"{\"imported\":[\"texture.png\"]}","type":"text"}],"structuredContent":{"imported":["texture.png"]}}}
```

### create_prefab

`create_prefab(id: string)`

Save an object subtree as a prefab asset and replace it with an instance. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |

Returns `path`. **Possible failure** — Existing prefab file.

```json
{"id":40,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"lamp"},"name":"create_prefab"}}
```

```json
{"id":40,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"prefabs/lamp.rveprefab\"}","type":"text"}],"structuredContent":{"path":"prefabs/lamp.rveprefab"}}}
```

### apply_to_prefab

`apply_to_prefab(id: string)`

Write an instance's overrides to its prefab asset and clear those overrides. Requires `assets`.

| Field | JSON type and limits | Default |
|---|---|---|
| `id` | `string` | required |

Returns `path`. **Possible failure** — No applicable overrides.

```json
{"id":41,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"id":"lamp"},"name":"apply_to_prefab"}}
```

```json
{"id":41,"jsonrpc":"2.0","result":{"content":[{"text":"{\"path\":\"prefabs/lamp.rveprefab\"}","type":"text"}],"structuredContent":{"path":"prefabs/lamp.rveprefab"}}}
```


### Play

Omit network to use the editor selection. Check editor_status after asynchronous transitions. Pause, resume and commands require embedded Play. An inactive session, conflicting launch or unavailable scripts can prevent a transition. Script compilation also requires build permission. Read command output with get_console_log.

### play_start

`play_start(network?: boolean)`

Start Play. Optional network=true selects the project's Host mode; false selects Offline. Requires `play`.

| Field | JSON type and limits | Default |
|---|---|---|
| `network` | `boolean` | editor selection |

Returns `status`. **Possible failure** — Launch or scripts failure.

```json
{"id":42,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"play_start"}}
```

```json
{"id":42,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"running\"}","type":"text"}],"structuredContent":{"status":"running"}}}
```

### play_stop

`play_stop()`

Stop the active Play session. Requires `play`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status`. **Possible failure** — Play permission disabled.

```json
{"id":43,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"play_stop"}}
```

```json
{"id":43,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"stopping\"}","type":"text"}],"structuredContent":{"status":"stopping"}}}
```

### play_pause

`play_pause()`

Pause the active Play session. Requires `play`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `paused`. **Possible failure** — Separate player.

```json
{"id":44,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"play_pause"}}
```

```json
{"id":44,"jsonrpc":"2.0","result":{"content":[{"text":"{\"paused\":true}","type":"text"}],"structuredContent":{"paused":true}}}
```

### play_resume

`play_resume()`

Resume the active Play session. Requires `play`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `paused`. **Possible failure** — Separate player.

```json
{"id":45,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"play_resume"}}
```

```json
{"id":45,"jsonrpc":"2.0","result":{"content":[{"text":"{\"paused\":false}","type":"text"}],"structuredContent":{"paused":false}}}
```

### console_command

`console_command(command: string)`

Submit a command to the editor console during Play. Requires `play`.

| Field | JSON type and limits | Default |
|---|---|---|
| `command` | `string` | required |

Returns `submitted`. **Possible failure** — No embedded session.

```json
{"id":46,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"command":"help"},"name":"console_command"}}
```

```json
{"id":46,"jsonrpc":"2.0","result":{"content":[{"text":"{\"submitted\":true}","type":"text"}],"structuredContent":{"submitted":true}}}
```


### Build

Server export defaults to false. Use a fresh destination. Busy jobs, missing project or script configuration and invalid destinations can prevent startup. Poll build_status for idle, running, succeeded or failed. Acoustic status also supports cancelling, cancelled, unavailable and up_to_date. Inspect progress, error or reason when present.

### build_scripts

`build_scripts()`

Start the configured heavy-scripts build in the background and return immediately. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status`. **Possible failure** — Manual scripts library.

```json
{"id":47,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"build_scripts"}}
```

```json
{"id":47,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"running\"}","type":"text"}],"structuredContent":{"status":"running"}}}
```

### build_player

`build_player(output_dir: string, with_server?: boolean)`

Start a player build in the requested output directory and return immediately. Set with_server to also ship the dedicated rve-server executable. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| `output_dir` | `string` | required |
| `with_server` | `boolean` | false |

Returns `status,output_dir`. **Possible failure** — Invalid destination.

Here the permission is off, so the editor does not perform the operation.

```json
{"id":48,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{"output_dir":"out"},"name":"build_player"}}
```

```json
{"id":48,"jsonrpc":"2.0","result":{"content":[{"text":"Permission `build` is disabled","type":"text"}],"isError":true}}
```

### build_status

`build_status()`

Return the current or last scripts/player build state and the last 100 output lines. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status,output_tail`. **Possible failure** — Build permission disabled.

```json
{"id":49,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"build_status"}}
```

```json
{"id":49,"jsonrpc":"2.0","result":{"content":[{"text":"{\"output_tail\":[],\"status\":\"idle\"}","type":"text"}],"structuredContent":{"output_tail":[],"status":"idle"}}}
```

### bake_acoustics

`bake_acoustics()`

Start a Steam Audio bake for the open scene in the background. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status`. **Possible failure** — Bake unavailable.

```json
{"id":50,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"bake_acoustics"}}
```

```json
{"id":50,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"running\"}","type":"text"}],"structuredContent":{"status":"running"}}}
```

### acoustic_bake_status

`acoustic_bake_status()`

Return the current Steam Audio bake status and progress. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status[,progress,error,reason]`. **Possible failure** — Build permission disabled.

```json
{"id":51,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"acoustic_bake_status"}}
```

```json
{"id":51,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"idle\"}","type":"text"}],"structuredContent":{"status":"idle"}}}
```

### bake_navigation

`bake_navigation()`

Start a background bake of the open scene's [navigation mesh](../scenes/navigation.md), including unsaved edits. The scene needs a saved path and a `[navigation]` section. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status`. **Possible failures** — Play is running, a bake is already running, no project or scene is open, the scene is not saved or has no navigation section.

```json
{"id":52,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"bake_navigation"}}
```

```json
{"id":52,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"running\"}","type":"text"}],"structuredContent":{"status":"running"}}}
```

### cancel_navigation_bake

`cancel_navigation_bake()`

Cancel the running navigation bake. The previous mesh file stays. Without a running bake it only returns the last status. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status[,polygons,error]`. **Possible failure** — Build permission disabled.

```json
{"id":53,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"cancel_navigation_bake"}}
```

```json
{"id":53,"jsonrpc":"2.0","result":{"content":[{"text":"{\"status\":\"cancelled\"}","type":"text"}],"structuredContent":{"status":"cancelled"}}}
```

### navigation_bake_status

`navigation_bake_status()`

Return the status of the current or last navigation bake: `idle`, `running`, `succeeded` with `polygons`, `cancelled`, or `failed` with `error`. Opening another scene resets it to `idle`. Requires `build`.

| Field | JSON type and limits | Default |
|---|---|---|
| No fields | empty object | `{}` |

Returns `status[,polygons,error]`. **Possible failure** — Build permission disabled.

```json
{"id":54,"jsonrpc":"2.0","method":"tools/call","params":{"arguments":{},"name":"navigation_bake_status"}}
```

```json
{"id":54,"jsonrpc":"2.0","result":{"content":[{"text":"{\"polygons\":12,\"status\":\"succeeded\"}","type":"text"}],"structuredContent":{"polygons":12,"status":"succeeded"}}}
```


## Examples

After initialization, POST each JSON object separately with your session headers. First check the active project and permissions.

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"editor_status","arguments":{}}}
```

With the intended scene open and edit_scene enabled, add a light and inspect the result before saving. Undo once if the placement is wrong.

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_object","arguments":{"kind":"point_light","position":[0,3,0]}}}
```

```json
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"capture_view","arguments":{"view":"game","width":1280,"height":720}}}
```

### Starter project calls

Use these as the arguments object in the call envelope above. Try edits independently on a disposable copy of the starter main scene. For the second inspection example in each row, leave the original IDs intact.

| Tool | Minimal arguments | Another use |
|---|---|---|
| list_assets | `{}` | `{"recursive":true,"kind":"script"}` |
| list_project_files | `{}` | `{"dir":"Assets"}` |
| read_text_file | `{"path":"project.rveproject"}` | `{"path":"Assets/scripts/jump.lua"}` |
| get_scene_hierarchy | `{}` | `{"source":"play"}` during embedded Play |
| get_object | `{"id":"cube"}` | `{"id":"camera","source":"play"}` during embedded Play |
| get_component | `{"id":"camera","kind":"camera"}` | `{"id":"cube","kind":"mesh_renderer"}` |
| get_asset_settings | `{"path":"cameras/default.camerasettings"}` | `{"path":"cameras/default.postprocess"}` |
| get_script_params_schema | `{"id":"cube"}` | `{"id":"camera"}` |
| get_console_log | `{}` | `{"since":0,"level":"error","limit":20}` |
| capture_view | `{"view":"scene"}` | `{"view":"game","camera_id":"camera","warmup_frames":4}` |
| select_objects | `{"ids":[]}` | `{"ids":["cube","sun"]}` |
| create_object | `{"kind":"empty"}` | `{"kind":"point_light","parent":"cube","position":[0,2,0]}` |
| duplicate_objects | `{}` with selection | `{"ids":["cube","sun"]}` |
| set_parent | `{"id":"cube","parent":null}` | `{"id":"cube","parent":"sun"}` |
| set_component | `{"id":"cube","kind":"transform","value":{"position":[0,2,0]}}` | `{"id":"cube","kind":"transform","value":{"scale":[2,1,2]},"merge":true}` |
| set_script_param | `{"id":"cube","kind":"lite","script":"scripts/jump.lua","param":"height","value":3.0}` | `{"id":"camera","kind":"heavy","script":"Orbit","param":"radius","value":8.0}` |
| set_static | `{"id":"sun","static":false}` | `{"id":"sun","static":true,"children":true}` |
| save_scene | `{}` on a named scene | `{"path":"scenes/review.rvescene"}` |
| play_start | `{}` | `{"network":false}` |

### Session recipes

All calls below with empty arguments take `{}`. Use the status result to decide when to continue.

- **Review before editing.** Call editor_status, get_project_settings and describe_components. Check the active project, start scene and component defaults. After changing a field, call undo and inspect it. Use redo to restore the edit.
- **Test a script change.** Call build_scripts and poll build_status until succeeded. Start embedded Play, call play_pause, inspect the play hierarchy, then call play_resume. Submit console_command with `{"command":"help"}`, read get_console_log and call play_stop.
- **Check acoustics.** Read acoustic_bake_status. When a bake is needed and available, call bake_acoustics and follow acoustic_bake_status until it leaves running or cancelling. Inspect error or reason before retrying.
- **Bake navigation.** After changing static colliders call bake_navigation, poll navigation_bake_status until it leaves running, then start Play and read get_console_log for navigation warnings.

## Pitfalls

Check isError and read the text content before using a result. A denied permission, stale queued request, invalid argument or editor error may leave no usable result. Re-read status before retrying writes.

## See also

[Connection and permissions](mcp-server.md)
