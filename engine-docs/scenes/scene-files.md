# Scene files and object transforms

A `.rvescene` is a TOML document under `Assets/`. To try either example, replace `Assets/scenes/main.rvescene` in a new project that starts at `/scenes/main.rvescene`.

## Concepts

Each `[[objects]]` starts a new object. Following tables such as `[objects.camera]` belong to that object. Put object properties before its first subtable. A parent can appear later in the file. Moving a parent moves its descendants in world space.

## Reference

All three top-level arrays default to empty. Unknown fields, duplicate IDs, missing parents, cycles and invalid component values fail validation. With [instances](prefabs.md), the loader checks the complete hierarchy after expansion.

- `[[assets]]` requires a unique `path` beginning with `/` relative to `Assets/`. Declare referenced files, including script and component paths. Optional `archive` groups resources for packaging. Use 1–64 ASCII letters, digits, underscores or hyphens. `base` and `shared` are reserved regardless of case. Only a prefab accepts `max_instances` (positive 32-bit unsigned integer).
- `[[objects]]` requires `id` (same character and length rules as archive names, without the reserved words). Optional `name` defaults for display to the ID. `parent` is an object ID, omitted for a root. `tag` defaults to empty or follows ID syntax. Integer `layer` defaults to 0 and accepts 0–31.
- `active = true` controls initial activity. `keep_on_load = false` can be enabled on a root to retain its hierarchy through a scene change. `static = false` marks whether the transform is fixed. Static objects cannot use a dynamic or kinematic rigid body, character controller, animator or network transform.
- `[objects.transform]` uses finite three-number arrays in X, Y, Z order. Local `position` and Euler `rotation` (degrees) default to zeros. `scale` defaults to ones. The world transform composes the parent world transform with the local transform. Use a uniform parent scale when rotating children.
- `[[instances]]` places a prefab. See [Prefabs](prefabs.md) for its fields.

A scene needs a camera. A single camera works with the default `active = false` on the camera component. With multiple cameras, mark exactly one camera component active. Object activity is a separate flag. At most one directional light and one environment are allowed.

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

## Pitfalls

Request a scene change during an update callback. The loader checks the enabled project scenes and runs after the frame. Only a successful load changes the current scene. Lua uses `rve.scene.load("/scenes/main.rvescene")` and `rve.scene.current()`. Rust returns false for an undeclared destination or a request outside update callbacks. Register the destination in the project and use the scene API in [Lua](../scripting/lua/README.md) or [Rust](../scripting/rust/README.md). In Rust, `ctx.load_scene("/scenes/main.rvescene")` returns an acceptance flag. Use `ctx.current_scene()` to read the current path.

## See also

[Component catalog](components.md) · [Asset preparation](assets.md)
