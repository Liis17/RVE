# Prefabs and instances

A `.rveprefab` stores one reusable hierarchy. Place it in a scene at authoring time or spawn copies from a script.

## Concepts

A prefab follows the [scene grammar](scene-files.md) with exactly one root object or root instance and no camera requirement. It can contain nested instances up to depth 16. Cycles fail expansion. Terrain is forbidden. A camera, directional light or environment allows placement but prevents runtime spawning.

## Reference

### `.rveprefab` document

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `assets` | tables | [] | Declare each referenced file once |
| `objects` | tables | [] | Same fields as [scene objects](scene-files.md), exactly one root across objects and instances |
| `instances` | tables | [] | Nested prefab placements |

### Placement and overrides

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `id` | string | required | Unique instance ID following object ID rules |
| `prefab` | path | required | Declared .rveprefab |
| `parent` | string | absent | Expanded parent ID |
| `name` | string | inherited | Replacement root label |
| `transform` | table | inherited | Whole root transform using [scene defaults](scene-files.md) |
| `overrides` | tables | [] | One entry per target |

Declare the file in `[[assets]]`, then add `[[instances]]` with required unique `id` and `prefab` path. The instance ID replaces the root ID. Other IDs become `instance.child`, including nested paths such as `gate.lock.bolt` (255 bytes maximum). Optional `parent` names an expanded object. Optional `name` replaces the root name, with an empty string clearing it. `[instances.transform]` replaces the entire root transform, so missing fields take identity defaults.

### `[[instances.overrides]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `target` | string | required | Existing local object ID or nested path |
| `name` | string | inherited | Empty clears label |
| `transform` | table | inherited | Replace selected position, rotation or scale vectors |
| `mesh_renderer` | table | inherited | Replace model, texture, materials or individual material properties |
| `lite_params` | tables | [] | Merge by Lua path |
| `heavy_params` | tables | [] | Merge by factory name |

### `[instances.overrides.transform]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `position` | vec3 | inherited | Finite local XYZ coordinates |
| `position_parts` | table | inherited | [Exact local coordinates](scene-files.md#precise-positions). Excludes `position` |
| `rotation` | vec3 | inherited | Finite Euler degrees |
| `scale` | vec3 | inherited | Finite local XYZ factors |

### `[instances.overrides.mesh_renderer]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `model` | path | inherited | Declared `.fbx`, `.gltf`, `.glb` or `.rvetree` model |
| `texture` | path | inherited | Declared PNG image |
| `material` | table | inherited | Merge [material fields](components.md) individually |
| `materials` | paths | inherited | Replace all part assignments |

A position override replaces all three axes. An override with only `rotation` or `scale` keeps the exact position of the prefab.

Each `[[instances.overrides]]` needs a distinct `target` in prefab coordinates. Use the original root ID for the root. Missing targets or components fail expansion. Declare newly referenced assets in the containing document.

- `name` replaces or clears the name. `transform` replaces only specified vectors.
- `mesh_renderer` replaces specified `model`, `texture` or the complete `materials` list. Nested `material` merges individual properties.
- `camera`, `directional_light`, `point_light`, `spot_light`, `environment`, `collider`, `rigid_body`, `character_controller`, `player_controller`, `npc_controller`, `vision`, `hearing`, `joint`, `spline`, `spline_mesh`, `trail_renderer`, `audio_source`, `audio_zone`, `acoustic_shape`, `acoustic_probes`, `animator`, `particle_emitter`, `volumetric_fog`, `decal`, `network_identity`, `network_transform` and `ui_canvas` replace whole [components](components.md).
- `lite_params` entries identify a script by `path` and `heavy_params` entries by `name`. Each merges its `params` keys. References authored inside a prefab must stay local and are remapped for each copy. Overrides can refer to the containing scene. The `connected` field of a `joint` follows the same rule.

The controller's `profile.model` and `player_controller.camera` references follow the instance's child IDs. Each spawned [NPC](characters.md) can have its own skinned model and Animator in both Play and the player. Spawning another instance preserves the animation time of existing copies. Keep camera-bearing player prefabs for placement.

### `lite_params` and `heavy_params`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | path | required | Existing Lite script for lite_params |
| `name` | string | required | Existing factory for heavy_params |
| `params` | table | {} | Merge keys with existing script values |

### `prefabs.rveprefabs` and `[[prefabs]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `prefabs` | tables | [] | Project heavy prefab registry |
| `path` | path | required | Unique .rveprefab file |
| `archive` | string | absent | Same packaging group rules as scene assets |
| `max_instances` | u32 | uncapped | Positive instance limit |

### Loading

A **fast prefab** declared in scene assets loads with the scene and stays resident. A **heavy prefab** goes in `prefabs.rveprefabs` beside `project.rveproject`. Each `[[prefabs]]` needs a unique `path` ending in `.rveprefab`. Both lists allow optional `archive` and positive `max_instances`. Omit the limit for an uncapped entry.

### Readiness — `rve.prefabs.state(path)` and `ctx.prefabs().state(path)`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Registered .rveprefab virtual path |

Lua returns a lowercase status string or `nil` for an unknown path. Rust returns `PrefabState`, including `Unknown` for missing entries. Resident prefabs are ready immediately. Heavy prefabs progress through unloaded, loading, loaded and unloading states. Check for failed loads.

### Request loading — `rve.prefabs.load(path)` and `ctx.prefabs().load(path)`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Registered .rveprefab virtual path |

Request a heavy load before spawning. Acceptance does not imply readiness. Lua returns no values and raises on refusal. Rust returns false on refusal or unavailable support.

### Spawn — `rve.spawn(path, options)` and `ctx.spawn(path, &options)`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Registered .rveprefab virtual path |
| `options.position` | vec3 | prefab | Root position, named x/y/z in Lua or an XYZ array in Rust |

Use a resident or loaded prefab. Lua returns the new object or raises on failure. Rust returns an optional object. See the [Lua](../scripting/lua/README.md) and [Rust](../scripting/rust/README.md) references for additional options.

### Request unloading — `rve.prefabs.unload(path)` and `ctx.prefabs().unload(path)`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Registered .rveprefab virtual path |

Unloading waits for live instances and pending spawns to clear. Lua returns no values and raises on refusal. Rust returns false for refused requests or unavailable support.

## Examples

### Minimal reusable root

Save as `Assets/prefabs/base.rveprefab`.

```toml
[[objects]]
id = "base"
```

For on-demand loading save this minimal registry beside `project.rveproject`.

```toml
[[prefabs]]
path = "/prefabs/base.rveprefab"
```

### Place a marker

Save as `Assets/prefabs/marker.rveprefab`.

```toml
[[objects]]
id = "base"
[[objects]]
id = "lamp"
parent = "base"
[objects.point_light]
range = 3.0
```

For a minimal placement save this as `Assets/scenes/main.rvescene`.

```toml
[[assets]]
path = "/prefabs/marker.rveprefab"
[[objects]]
id = "view"
[objects.camera]
[[instances]]
id = "marker"
prefab = "/prefabs/marker.rveprefab"
```

To customize the lamp in `Assets/scenes/main.rvescene` use the following scene.

```toml
[[assets]]
path = "/prefabs/marker.rveprefab"
[[objects]]
id = "view"
[objects.camera]
[[instances]]
id = "exit"
prefab = "/prefabs/marker.rveprefab"
[[instances.overrides]]
target = "lamp"
[instances.overrides.transform]
position = [0.0, 2.0, -4.0]
[instances.overrides.point_light]
color = [0.2, 1.0, 0.3]
range = 6.0
```

### Load the same marker on demand

Use a separate scene without the marker asset or placed instance. In `prefabs.rveprefabs` write the following entry.

```toml
[[prefabs]]
path = "/prefabs/marker.rveprefab"
max_instances = 4
```

Save as `Assets/scripts/marker.lua` and attach it as a declared Lite script to the camera. The script requests the file once and waits for readiness.

```lua
local Marker = {}
local path = "/prefabs/marker.rveprefab"
function Marker:on_start()
  rve.prefabs.load(path)
end
function Marker:on_update(dt)
  if not self.spawned and rve.prefabs.state(path) == "loaded" then
    self.spawned = rve.spawn(path, { position = {x=0, y=2, z=-4} })
  end
end
return Marker
```

For Rust, use this standalone `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with `name = "Marker"` to the camera instead.

```rust
use rve_sdk::{Context, Params, PrefabState, Script, SpawnOptions};

const PATH: &str = "/prefabs/marker.rveprefab";
struct Marker(bool);
impl Script for Marker {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if !ctx.prefabs().load(PATH) {
            ctx.log_warn("Marker load refused");
        }
    }
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if !self.0 && matches!(ctx.prefabs().state(PATH), PrefabState::Loaded) {
            let options = SpawnOptions::new().position([0.0, 2.0, -4.0]);
            self.0 = ctx.spawn(PATH, &options).is_some();
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Marker(false)))
}
rve_sdk::export_scripts! { "Marker" => create, }
```

### Release a preloaded marker

If another script has already loaded the heavy marker, replace the camera script above with either of these versions to request release at startup. Use the same filenames and attachments.

```lua
local Marker = {}
function Marker:on_start()
  local path = "/prefabs/marker.rveprefab"
  if rve.prefabs.state(path) == "loaded" then
    rve.prefabs.unload(path)
  end
end
return Marker
```

```rust
use rve_sdk::{Context, Params, PrefabState, Script};
struct Marker;
impl Script for Marker {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let path = "/prefabs/marker.rveprefab";
        if matches!(ctx.prefabs().state(path), PrefabState::Loaded) {
            if !ctx.prefabs().unload(path) {
                ctx.log_warn("Marker unload refused");
            }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Marker))
}
rve_sdk::export_scripts! { "Marker" => create, }
```

## Pitfalls

Use separate placements for the resident and on-demand examples. A failed load never reaches the loaded state. Check the state before spawning and handle a rejected spawn. Rust returns `None` on failure.

## See also

[Lua spawning](../scripting/lua/README.md) · [Rust spawning](../scripting/rust/README.md)
