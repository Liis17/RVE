# Prefabs and instances

A `.rveprefab` stores one reusable hierarchy. Place it in a scene at authoring time or spawn copies from a script.

## Concepts

A prefab follows the [scene grammar](scene-files.md) with exactly one root object or root instance and no camera requirement. It can contain nested instances up to depth 16. Cycles fail expansion. Terrain is forbidden. A camera, directional light or environment allows placement but prevents runtime spawning.

## Reference

### Placement and overrides

Declare the file in `[[assets]]`, then add `[[instances]]` with required unique `id` and `prefab` path. The instance ID replaces the root ID. Other IDs become `instance.child`, including nested paths such as `gate.lock.bolt` (255 bytes maximum). Optional `parent` names an expanded object. Optional `name` replaces the root name, with an empty string clearing it. `[instances.transform]` replaces the entire root transform, so missing fields take identity defaults.

Each `[[instances.overrides]]` needs a distinct `target` in prefab coordinates. Use the original root ID for the root. Missing targets or components fail expansion. Declare newly referenced assets in the containing document.

- `name` replaces or clears the name. `transform` replaces only specified vectors.
- `mesh_renderer` replaces specified `model`, `texture` or the complete `materials` list. Nested `material` merges individual properties.
- `camera`, `directional_light`, `point_light`, `spot_light`, `environment`, `collider`, `rigid_body`, `character_controller`, `audio_source`, `audio_zone`, `acoustic_shape`, `acoustic_probes`, `animator`, `particle_emitter`, `network_identity`, `network_transform` and `ui_canvas` replace whole [components](components.md).
- `lite_params` entries identify a script by `path` and `heavy_params` entries by `name`. Each merges its `params` keys. References authored inside a prefab must stay local and are remapped for each copy. Overrides can refer to the containing scene.

### Loading

A **fast prefab** declared in scene assets loads with the scene and stays resident. A **heavy prefab** goes in `prefabs.rveprefabs` beside `project.rveproject`. Each `[[prefabs]]` needs a unique `path` ending in `.rveprefab`. Both lists allow optional `archive` and positive `max_instances`. Omit the limit for an uncapped entry.

Use `rve.prefabs.state(path)` or `ctx.prefabs().state(path)` to distinguish unknown, resident, unloaded, loading, loaded, unloading and failed entries. Request a heavy load before spawning. A successful load request does not imply readiness. Unloading waits for live instances and pending spawns to clear. Rust `load` and `unload` return false on refusal or unavailable support.

## Examples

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

In `Assets/scenes/main.rvescene` use the following scene.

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

## See also

[Lua spawning](../scripting/lua/README.md) · [Rust spawning](../scripting/rust/README.md)
