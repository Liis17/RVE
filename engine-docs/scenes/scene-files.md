# Scene files and object transforms

A `.rvescene` is a TOML document under `Assets/`. To try either example, replace `Assets/scenes/main.rvescene` in a new project that starts at `/scenes/main.rvescene`.

## Concepts

Each `[[objects]]` starts a new object. Following tables such as `[objects.camera]` belong to that object. Put object properties before its first subtable. A parent can appear later in the file. Moving a parent moves its descendants in world space.

## Reference

All three top-level arrays default to empty. Unknown fields, duplicate IDs, missing parents, cycles and invalid component values fail validation. With [instances](prefabs.md), the loader checks the complete hierarchy after expansion.

### Document

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `assets` | tables | [] | Unique resource declarations |
| `objects` | tables | [] | Scene hierarchy and components |
| `instances` | tables | [] | Placed prefabs expanded before validation |
| `wind` | table | absent | Scene wind; defaults below |
| `navigation` | table | absent | Enables the [navigation mesh](navigation.md); forbidden in prefabs |

### `[wind]`

Scene wind is a scene-wide visual parameter. It has no network synchronization or physics effect. An absent section means calm wind. Default fields are omitted when saving; an absent section stays absent. Runtime changes belong to the current scene and do not modify the file; loading another scene initializes its own wind.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `direction` | number | 0 | Any finite angle in degrees clockwise from +Z; normalized into [0, 360) |
| `strength` | number | 0 | Finite speed in metres per second, 0–50 inclusive |
| `gust_strength` | number | 0 | Finite gust amount, 0–1 inclusive |
| `gust_frequency` | number | 0.5 | Finite frequency in Hz, 0–4 inclusive |

Unknown fields, nonfinite values and values outside these ranges fail scene loading with the field name. `[wind]` is forbidden in prefabs, including an empty table. Prefab expansion preserves the containing scene's wind.

Gust noise repeats every 256 noise cells along each world axis. Wind phases are computed at high precision before GPU upload, preserving smooth foliage and particle motion during long sessions and across phase wraps.

### `[navigation]`

Describes the agent and the precision of the scene's navigation mesh. An empty table enables it with defaults; an absent section means no mesh. The fields, their limits and baking are described in [Navigation mesh](navigation.md#navigation).

### `[[assets]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Unique virtual file path relative to Assets, written with leading slash |
| `archive` | string | absent | Packaging group of 1–64 ASCII letters, digits, underscores or hyphens excluding base and shared in any case |
| `max_instances` | u32 | absent | Positive live instance cap for prefabs only |
| `auto_character` | bool | false | Set to `true` only for a [character model or clip](../build/archives.md#automatic-character-assets) of type `AssetKind::Model`. The builder can then omit the resource if unused. |

### `[[objects]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `id` | string | required | Unique 1–64 ASCII letters, digits, underscores or hyphens |
| `name` | string | ID | Display label |
| `parent` | string | absent | Parent ID or omit for root |
| `tag` | string | empty | Empty or same syntax as ID |
| `layer` | integer | 0 | Layer index 0–31 |
| `active` | bool | true | Initial object activity |
| `keep_on_load` | bool | false | Retain this root and its descendants on scene change |
| `static` | bool | false | Requires static ancestors. Fixes transform and excludes dynamic and kinematic bodies, controllers, animators and network transforms |
| `transform` | table | identity | Local pose |

Other object tables attach [components](components.md). Declare all directly referenced files, including scripts.

### `[objects.transform]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `position` | vec3 | [0,0,0] | Finite local XYZ displacement in metres |
| `position_parts` | table | absent | Exact local displacement, see [precise positions](#precise-positions). Excludes `position` |
| `rotation` | vec3 | [0,0,0] | Finite Euler angles in degrees |
| `scale` | vec3 | [1,1,1] | Finite XYZ scale factors |

The parent world transform multiplies the local transform. Prefer uniform parent scale for rotating children.

### Precise positions

`position` stores three 32-bit floats. They keep centimetres only near the parent: at 10 000 km the step between neighbouring values is 1 m. `position_parts` splits every axis into a sector and an offset and keeps centimetres at any supported distance.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `sector` | integer vec3 | required | Signed 32-bit sector indices. Sector centres are 1024 m apart |
| `offset` | vec3 | required | Finite metres from the sector centre, at least -512 and less than 512 |

One axis equals `sector * 1024 + offset` metres. Use exactly one of `position` and `position_parts`: both together, an unknown key or an offset outside the range fails validation. The fields work the same way in `[objects.transform]`, `[instances.transform]` and [override transforms](prefabs.md#instancesoverridestransform).

The editor chooses the field when it saves. It writes `position` when the three 32-bit floats restore the exact coordinates without any loss, otherwise `position_parts`. Files with `position` open unchanged and are never converted on their own.

### `[[instances]]`

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `id` | string | required | Unique root ID |
| `prefab` | path | required | Declared .rveprefab |
| `parent` | string | absent | Expanded parent ID |
| `name` | string | inherited | Root display label |
| `transform` | table | inherited | Replacement root pose |
| `overrides` | tables | [] | Distinct local targets, see [Prefabs](prefabs.md) |

A scene needs a camera. A single camera works with the default `active = false` on the camera component. With multiple cameras, mark exactly one camera component active. Object activity is a separate flag. At most one directional light and one environment are allowed.

### Scene changes

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | string | required | Enabled project scene for a load request |

`rve.scene.current()` returns the current name. `ctx.current_scene()` returns an optional string, with `None` if unavailable. `rve.scene.load(path)` returns no values and raises on refusal. `ctx.load_scene(path)` returns whether the request was accepted.

## Examples

### Minimal scene

```toml
[[objects]]
id = "view"
[objects.camera]
```

### A cube on a rotating frame

Use the cube supplied with the new project. Change the pivot's Y rotation to orbit the cube around the pivot.

```toml
# Paths start at Assets.
[[assets]]
path = "/models/cube.fbx"

[[objects]]
id = "view"
[objects.transform]
position = [0.0, 1.0, 6.0]
[objects.camera]
active = true

[[objects]]
id = "sun"
[objects.transform]
rotation = [-35.0, 30.0, 0.0]
[objects.directional_light]
shadows = true

# An object without a renderer can still parent other objects.
[[objects]]
id = "pivot"
[objects.transform]
position = [0.0, 1.0, 0.0]
rotation = [0.0, 30.0, 0.0]

[[objects]]
id = "crate"
name = "Shipping crate"
parent = "pivot"
tag = "cargo"
layer = 2
[objects.transform]
position = [1.5, 0.0, 0.0] # relative to pivot
[objects.mesh_renderer]
model = "/models/cube.fbx"
[objects.collider]
shape = "box"
```

### A marker 10 000 km from the origin

The marker stands at X = 10 000 000.01 m. The child keeps an ordinary position relative to it.

```toml
[[objects]]
id = "view"
[objects.camera]

[[objects]]
id = "marker"
[objects.transform]
position_parts = { sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }

[[objects]]
id = "sign"
parent = "marker"
[objects.transform]
position = [0.0, 2.5, 0.0]
```

### Change scenes after five seconds

Save the minimal scene as `Assets/scenes/next.rvescene` and enable it in the [project](../project/README.md). In the starting scene attach one of the following scripts to the camera. For Lua declare `/scripts/next.lua` in assets, save this file under `Assets/scripts/` and add `[[objects.lite_scripts]]` with `path = "/scripts/next.lua"`.

```lua
local Next = {}
function Next:on_start()
  self.elapsed = 0
end
function Next:on_update(dt)
  self.elapsed = self.elapsed + dt
  if self.elapsed >= 5 and not self.sent then
    self.sent = true
    rve.log(rve.scene.current())
    rve.scene.load("/scenes/next.rvescene")
  end
end
return Next
```

For Rust replace `HeavyScripts/src/lib.rs` and add `[[objects.heavy_scripts]]` with `name = "Next"`.

```rust
use rve_sdk::{Context, Params, Script};
struct Next(f32, bool);
impl Script for Next {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        self.0 += dt;
        if self.0 >= 5.0 && !self.1 {
            self.1 = true;
            if ctx.current_scene().is_some() && !ctx.load_scene("/scenes/next.rvescene") {
                ctx.log_warn("Scene request refused");
            }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Next(0.0, false)))
}
rve_sdk::export_scripts! { "Next" => create, }
```

### Calm scene wind

Replace `Assets/scenes/main.rvescene` in a project starting at `/scenes/main.rvescene`:

```toml
[wind]

[[objects]]
id = "camera"
[objects.camera]
```

### Wind parameters for an outdoor scene

Use the same file and startup configuration. This stores a 6 m/s direction toward +X with gust parameters:

```toml
[wind]
direction = 90
strength = 6
gust_strength = 0.4
gust_frequency = 0.8

[[objects]]
id = "camera"
[objects.camera]
```

## Pitfalls

Wind is a visual effect without network synchronization. This format stores parameters; rendering support depends on the consuming subsystem. Do not put `[wind]` in a `.rveprefab`.

Precise positions keep coordinates exact in files, in the editor, in the object hierarchy, in rendering, physics, terrain collision, navigation and sound. Every view draws the scene relative to its own camera, so a 1 cm shift stays visible 10 000 km from the origin in the player, Scene, Game and captures. Bodies far apart are simulated at the same time with the same accuracy, wherever the camera is. Scripts and network replication still use 32-bit world coordinates. Far from the origin objects moved by scripts can jump between representable positions, query points from scripts are rounded and network peers can diverge. The editor, player, dedicated server and `rve-build` print one warning per loaded scene or prefab that uses `position_parts` or whose 32-bit world position differs from the exact one by more than 0.1 mm. The warning does not stop loading or packaging.

Engine versions without precise positions reject files that contain `position_parts`. Keep a backup before you share such a project with an older version, or move the objects so that every position fits `position` and save the scene again.

Request a scene change during an update callback. The loader checks the enabled project scenes and runs after the frame. Only a successful load changes the current scene. Invalid paths and requests outside update callbacks are refused. See [Lua](../scripting/lua/README.md) and [Rust](../scripting/rust/README.md) for lifecycle details.

## See also

[Component catalog](components.md) · [Navigation mesh](navigation.md) · [Asset preparation](assets.md)
