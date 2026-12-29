# Scenes

Start with a camera, then add objects, reusable hierarchies and resources.

## Concepts

A scene owns objects and declares assets. Prefabs package reusable object hierarchies. Components give each object its behavior.

## Reference

### Scene guides

| Guide | What you can do |
|---|---|
| [Scene files](scene-files.md) | Register assets, parent objects, choose a camera and change scenes. |
| [Components](components.md) | Configure rendering, simulation, sound, replication, UI and scripts. |
| [Prefabs](prefabs.md) | Place instances, override children and choose a loading strategy. |
| [Assets](assets.md) | Prepare models, textures and environment maps. |
| [Native characters](characters.md) | Create players and NPCs, tune movement and cameras, replace Mika and use sensors. |
| [Animation](animation.md) | Bind clips, blend motions and place markers. |
| [Terrain](terrain.md) | Connect a terrain manifest to its chunks, layers and foliage types. |
| [Navigation mesh](navigation.md) | Bake the walkable surface and find paths from scripts. |
| [Splines](splines.md) | Describe curves for paths, cameras and roads. |
| [Ribbons and trails](ribbons.md) | Draw strips along splines and trails behind moving objects. |

## Examples

Save either scene as `Assets/scenes/main.rvescene` in a new project. Start with an empty view or light a cube.

```toml
[[objects]]
id = "view"
[objects.camera]
```

```toml
[[assets]]
path = "/models/cube.fbx"
[[objects]]
id = "view"
[objects.camera]
[[objects]]
id = "sun"
[objects.directional_light]
[[objects]]
id = "cube"
[objects.transform]
position = [0.0,0.0,-4.0]
[objects.mesh_renderer]
model = "/models/cube.fbx"
```

## Pitfalls

Declare files once and keep object IDs unique after prefab expansion.

## See also

[Project settings](../project/README.md) · [Editor](../editor/README.md)
