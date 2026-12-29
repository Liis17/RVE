# Files and virtual paths

The project directory contains `project.rveproject`, `bootstrap.rves`, `Assets/` and any Rust script crate.

## Concepts

A virtual path selects the same resource in loose development files and packed games. The optional initial slash denotes the asset root. Match case exactly, including extensions. UTF-8 names are allowed. Empty paths, empty components, `.`, `..`, backslashes, colons and NUL are invalid.

## Reference

### Project root

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `project.rveproject` | TOML | required | Game settings |
| `bootstrap.rves` | text | window defaults | Keep for export |
| `Assets/` | directory | asset root | Use virtual names inside it |
| `Scripts/` | directory | optional | Match heavy_scripts |

### Terrain assets

The editor saves derived [far data](../scenes/terrain.md#derived-far-data) in `<stem>.chunks/far.rvetfar`. Keep the manifest and all source chunks together. Graphical builds regenerate far data from those sources, usually as separate region files in the archives. You can omit the editor’s derived file from source control.

A terrain uses a `.rveterrain` manifest and a sibling `<stem>.chunks/` folder of `.rvetchunk` files. Optional `<stem>.rveterraingen` stores editor-only generation settings. The settings can refer to an editor-only `.rvegeo` file, an imported [real-world area](../editor/real-world-terrain.md), and to a heightmap. Manage the group through Project; builds use saved chunks and exclude the settings file, the area and heightmaps used only for generation. See [Terrain generation](../editor/terrain-generation.md) for the complete settings format and workflows.

### Baked scene data

Bakes write files next to the scene: `<scene>.rveacoustics` for [acoustics](../audio/acoustics.md) and `<scene>.rvenav` for the [navigation mesh](../scenes/navigation.md). Keep them with the scene. They need no `[[assets]]` entry.

### Virtual paths

```text
/models/cube.fbx
scripts/jump.lua
```

New Project supplies `Assets/scenes/main.rvescene`, `Assets/models/cube.fbx`, `Assets/cameras/default.camerasettings`, `Assets/cameras/default.postprocess` and `Assets/scripts/jump.lua`. The Rust crate has `Scripts/Cargo.toml` and `Scripts/src/lib.rs`. A project using `HeavyScripts/` instead sets `heavy_scripts = "HeavyScripts"`. This is a disk directory relative to the project. Generated files include `.rve/sdk/rve-sdk/`, `.rve/target/`, `.rve/cargo-home/` and model, acoustics and navigation caches.

[Tree models](../rendering/trees.md) use `.rvetree` files under `Assets/`. Reference them as models in a Mesh Renderer or in a mesh foliage type of a [terrain](../scenes/terrain.md). The build includes their external PNG dependencies.

### `[[prefabs]]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `path` | string | required | Unique virtual .rveprefab path |
| `archive` | string | automatic | 1–64 ASCII letters, digits, _ or -, excluding base and shared |
| `max_instances` | u32 | uncapped | Positive instance limit |

Optional `prefabs.rveprefabs` beside the manifest is a TOML list of heavy prefabs. Missing means empty. Each `[[prefabs]]` requires a unique virtual `path` ending in `.rveprefab`. Optional `archive` uses 1–64 ASCII letters, digits, underscores or hyphens excluding `base` and `shared` regardless of case. Optional `max_instances` is a positive u32 instance limit. Omit it for no explicit cap. Invalid entries fail loading. The builder checks referenced prefabs and packages the list as `/rve/prefabs.toml`.

## Examples

Place a prefab at `Assets/prefabs/rock.rveprefab` and save this as `prefabs.rveprefabs`.

```toml
[[prefabs]]
path = "/prefabs/rock.rveprefab"
```

For a town, add `Assets/prefabs/house.rveprefab` and replace the list with

```toml
[[prefabs]]
path = "/prefabs/house.rveprefab"
archive = "buildings"
max_instances = 4

[[prefabs]]
path = "prefabs/rock.rveprefab"
archive = "props"
```

## Pitfalls

`/Assets/models/cube.fbx` looks for a second Assets folder. Use `/models/cube.fbx`. A script that constructs a path dynamically cannot ensure its inclusion in a release. Declare dependencies in the scene or register heavy prefabs above.

## See also

[Project settings](settings.md) · [Scenes](../scenes/README.md) · [Scripting](../scripting/README.md)
