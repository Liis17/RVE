# Navigation mesh

Bake the walkable surface of a scene. Scripts can query individual paths or give an [NPC Controller](characters.md#npc-navigation) a destination, patrol route or chase target.

## Concepts

A navigation mesh describes where one kind of agent can stand and walk. Add a `[navigation]` section to a scene, describe the agent, then bake. The result is a `.rvenav` file next to the scene: `/scenes/main.rvescene` uses `/scenes/main.rvenav`. The file needs no `[[assets]]` entry.

The bake reads **static colliders**, never visible meshes. A model without a collider does not exist for navigation, and an invisible box collider does. These objects take part:

- active objects with a collider that is not a trigger, on a layer from `layer_mask`;
- active [terrains](terrain.md) with `collides = true`, on a layer from `layer_mask`.

An object is skipped when it, or any of its parents, has a dynamic or kinematic rigid body or a character controller. Box, sphere, capsule and convex colliders are solid: the agent cannot stand inside them. Triangle mesh colliders and terrain are surfaces.

The mesh is fixed after the bake. Opening doors, spawned prefabs, moving bodies and objects kept by `keep_on_load` do not change it. After a scene change scripts use the mesh of the new scene, or none if that scene has no usable mesh.

The mesh is stored in tiles of 256 × 256 cells, 51.2 metres wide at the default `cell_size`, anchored at the world origin. Only tiles with walkable surface exist, so long roads and distant islands cost only their own area. A small mesh is loaded with the scene. A mesh larger than 8 MiB or 16,384 polygons is read in the background around the paths scripts ask for, with up to 64 MiB of tiles in memory. Positions stay accurate to a centimetre 10,000 km from the origin.

The mesh remembers the settings, exact transforms, colliders, collision models and terrain heights it was baked from. When any of them changes, the file is stale. When running a loose project, the player checks the full-resolution height hashes across the entire terrain, including chunks outside the streaming distance. Packaged games rely on the builder to match the navigation mesh to the shipped scene. Changing the far data format alone leaves a current navigation mesh usable. `rve-build` regenerates stale meshes automatically.

| Where the scene runs | Missing, stale or damaged mesh |
|---|---|
| Embedded Play, Play in a separate process, `rve-player` and `rve-server` with `--project` | A warning; the scene loads and path queries report that navigation is unavailable |
| `rve-build build` | The mesh is baked again and packed; project files are not changed |

## Reference

### `[navigation]`

An empty section enables navigation with the defaults. Default values are omitted when saving. The section is forbidden in prefabs.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `agent_radius` | number | 0.4 | 0–10 metres; the mesh stays this far from walls and edges |
| `agent_height` | number | 1.8 | 0.1–20 metres; lower passages are closed |
| `max_climb` | number | 0.3 | 0–5 metres and less than `agent_height`; highest step the agent walks over |
| `max_slope` | number | 45 | 0–89 degrees; steeper surfaces are obstacles |
| `cell_size` | number | 0.2 | 0.05–10 metres; horizontal precision |
| `cell_height` | number | 0.1 | 0.01–5 metres; vertical precision |
| `layer_mask` | integer | 4294967295 | 1–4294967295; bit *n* includes colliders on layer *n* |

Unknown fields, nonfinite values and values outside these limits fail scene loading with the field name.

### Baking in the editor

Clear the selection to show **Scene → Navigation** in Inspector.

| Control | Effect |
|---|---|
| **Add Navigation**, **Remove Navigation** | Add or remove the section, with Undo |
| Agent and cell fields, **Layers** | Edit the section; each completed drag is one Undo entry |
| **Bake Navigation** | Bake in the background and write the file next to the scene |
| **Cancel** | Stop the running bake; the previous file stays |

The bake uses the scene as it is in the editor, including unsaved edits. The scene needs a saved path. Baking is manual: bake again after changing static geometry. Starting a bake is blocked during Play. Opening another scene cancels it. Before replacing the mesh, the editor checks the files read to load each collision model, including external glTF buffers. If one changed during baking, the previous mesh stays in place. Bake again with the updated files. Agents use the [navigation tools of the MCP server](../editor/mcp-tools.md#bake_navigation).

### Baking in builds

[`rve-build build`](../build/builder.md) uses the file next to the scene when it is current, then its cache under `.rve/nav-cache/`, and otherwise bakes. Server builds include the mesh. `rve-build check` validates the inputs without baking. `rve-build explain` lists the mesh as a dependency of its scene. A missing, stale or damaged mesh triggers a new bake during export. The builder verifies the completed file before replacing a cache entry. The cache holds up to 1 GiB after cleanup. If one mesh exceeds the budget, the next export bakes it again unless a current file exists beside the scene. Save a verified editor bake there to avoid repeated work.

The builder reopens navigation scenes one at a time after preparing terrain. It checks the scene and its nested prefabs against their first read before using a mesh or baking one. If a file changed during the build, finish saving and run the build again.

For terrain, the builder projects chunk bounds onto tiles and reads full-resolution heights for each tile and its border. It preserves the cell diagonal and narrow ridges between distant rendering samples. A shared height cache is bounded at 8 MiB. The number of occupied tiles and the index still grow with coverage. Invalid inputs and bake limits stop the export with code 2. Read or write failures stop it with code 1.

### Limits

| Limit | Value |
|---|---|
| Polygons in one tile | 65,535 |
| Height range of one tile | 16,384 metres |
| Tiles in one scene | 524,288 |
| Tile index of one scene | 64 MiB |
| Points in one path | 256 |
| Search steps of one query | 65,536 |

There is no fixed limit on the size of the walkable area. A road 100 km long and 5 metres wide with a cell size of 0.2 fits. A bake over a limit fails and names it. Dense ground can reach the 64 MiB index limit before the tile count limit. A single, level 64 × 64 grid of 256 m terrain chunks reaches this limit at the default 0.2 m cell size. For a complete flat rectangle the baker checks the minimum index cost of interior tiles before writing tile data. It verifies coverage and heights before rejecting the bake. Sparse or uneven ground still uses the incremental checks. A much coarser navigation grid also puts more terrain triangles into each tile. For example, a 10 m navigation cell spans 40 cells of a 0.25 m terrain. Such a combination can exceed the per-tile raster budget. Adjust `cell_size` explicitly or exclude layers. The builder preserves your chosen resolution.

### Path queries

[`rve.nav.find_path`](../scripting/lua/navigation.md) in Lua and [`Navigation::find_path`](../scripting/rust/navigation.md) in Rust return world points from the start to the end. On a small mesh the answer always comes in the same call. On a large one this happens for short searches whose tiles are already in memory. Otherwise the search continues in the background and the query reports that navigation is unavailable until the answer is ready: [repeat it with the same points](../scripting/lua/navigation.md#collect-the-answer-on-a-large-mesh). The game never waits for reading. The dedicated server supports it.

## Examples

### Walkable floor

Save as `Assets/scenes/main.rvescene`, open it in the editor, click **Bake Navigation** and run Play. The floor is a collider only; add a Mesh Renderer to see it.

```toml
[navigation]

[[objects]]
id = "camera"
[objects.camera]

[[objects]]
id = "floor"
[objects.collider]
shape = "box"
half_extents = [10.0, 0.5, 10.0]
offset = [0.0, -0.5, 0.0]
```

### Large agent around a wall, with a patrol script

The guard is wider and taller than the default agent. Layer 1 holds decoration that must not block it, so the mask leaves out bit 1. `/scripts/patrol.lua` is the patrol example from the [Lua page](../scripting/lua/navigation.md#follow-a-path).

```toml
[navigation]
agent_radius = 0.6
agent_height = 2.2
cell_size = 0.25
layer_mask = 4294967293

[[assets]]
path = "/scripts/patrol.lua"

[[objects]]
id = "camera"
[objects.transform]
position = [0.0, 14.0, 14.0]
rotation = [-45.0, 0.0, 0.0]
[objects.camera]

[[objects]]
id = "floor"
[objects.collider]
shape = "box"
half_extents = [10.0, 0.5, 10.0]
offset = [0.0, -0.5, 0.0]

[[objects]]
id = "wall"
[objects.transform]
position = [0.0, 1.0, 0.0]
[objects.collider]
shape = "box"
half_extents = [0.25, 1.0, 5.0]

[[objects]]
id = "bush"
layer = 1
[objects.transform]
position = [4.0, 0.5, 0.0]
[objects.collider]
shape = "sphere"
radius = 0.5

[[objects]]
id = "target"
[objects.transform]
position = [6.0, 0.0, 0.0]

[[objects]]
id = "guard"
[objects.transform]
position = [-6.0, 0.0, 0.0]
[[objects.lite_scripts]]
path = "/scripts/patrol.lua"
```

## Pitfalls

- A strip of `agent_radius` along walls and edges is off the mesh. An agent that touches a wall can fail with *start off mesh*. Keep `agent_radius` no larger than the real collision radius.
- The start and the goal count as on the mesh within `agent_height` above or below its surface. Pass positions near the feet of the agent.
- Triangle mesh colliders and terrain have no inside: a surface facing down is as walkable as one facing up. Use box or convex colliders for ceilings and hollow models.
- One scene has one agent profile.
- Paths avoid static geometry only. Avoid other agents and moving bodies in your movement code.
- Do not query paths for every agent on every frame. Repeat a query when the goal moves or on a timer.

## See also

[Lua navigation](../scripting/lua/navigation.md) · [Rust navigation](../scripting/rust/navigation.md) · [Scene files](scene-files.md) · [Components](components.md) · [Physics](../physics/README.md)
