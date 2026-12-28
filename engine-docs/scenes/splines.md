# Splines

A spline is a curve through a list of points. Use it for patrol routes, camera paths, moving platforms and roads. Scripts read its length, positions and directions. The game does not draw the curve itself: add a [`spline_mesh`](ribbons.md) to draw a strip along it. The Scene panel of the editor always shows the line.

## Concepts

The object owns one `spline`. Points are in the local space of the object, so the curve moves, turns and scales together with the object and its parents. Scripts receive world positions and distances in metres measured along the resulting world curve.

Two parameters address a place on the curve:

- **Distance** counts metres from the first point. Use it to move at a constant speed.
- **`t`** goes from 0 to 1 and gives every segment an equal share. Equal steps of `t` cover different distances on long and short segments.

An open curve clamps both values to its ends. A closed curve wraps them, so a growing distance runs around it. On a closed curve `t = 1` and the full length are the first point again.

A segment joins two neighbouring points. An open curve with N points has N − 1 segments, a closed one has N.

## Reference

### Spline component

Write the settings under `[objects.spline]`. All fields are optional.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | catmull_rom | linear, catmull_rom or bezier |
| `closed` | bool | false | Join the last point to the first. No effect with fewer than two points |
| `points` | tables | [] | 0–1024 points in order |

Each `[[objects.spline.points]]` entry:

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `position` | vec3 | required | Finite local position |
| `in_tangent` | vec3 | [0,0,0] | Offset from the position to the handle of the previous segment. Used by bezier |
| `out_tangent` | vec3 | [0,0,0] | Offset from the position to the handle of the next segment. Used by bezier |

Other kinds keep the handles without using them. Invalid data rejects the document and names the field, for example `spline.points[3].position`. In a prefab override `[instances.overrides.spline]` replaces the whole spline.

### Spline kinds

| Kind | Shape |
|---|---|
| `linear` | Straight segments with corners at the points |
| `catmull_rom` | Smooth curve through every point. Uneven spacing does not create loops between neighbours |
| `bezier` | Cubic Bézier segments. The handles set direction and curvature |

### Special cases

| Case | Result |
|---|---|
| No points | Queries return nothing |
| One point | Its position, length 0 and a zero direction |
| Coinciding points or zero handles | The direction towards the nearest different part of the curve, zero when all points coincide |

## Examples

### Straight route

```toml
[[objects]]
id = "route"
[objects.spline]
kind = "linear"
[[objects.spline.points]]
position = [-3.0, 0.0, 0.0]
[[objects.spline.points]]
position = [3.0, 0.0, 0.0]
```

### Closed Bézier loop

```toml
[[objects]]
id = "loop"
[objects.transform]
position = [0.0, 1.0, 0.0]
[objects.spline]
kind = "bezier"
closed = true
[[objects.spline.points]]
position = [-3.0, 0.0, 0.0]
in_tangent = [0.0, 0.0, 2.0]
out_tangent = [0.0, 0.0, -2.0]
[[objects.spline.points]]
position = [3.0, 0.0, 0.0]
in_tangent = [0.0, 0.0, -2.0]
out_tangent = [0.0, 0.0, 2.0]
```

Move an object along either one with the [Lua](../scripting/lua/splines.md#move-along-a-spline) or [Rust](../scripting/rust/splines.md#move-along-a-spline) script.

## Pitfalls

- Do not multiply a length by the object scale. The reported length already includes it.
- A child of the spline object that follows the curve is safe. Moving the spline object itself also moves the curve.
- Script changes last until the scene is unloaded. They are not saved to the scene file and are not [replicated](../networking/replication.md).

## See also

[Editing points in Scene](../editor/scene-editing.md#spline-editing) · [Components](components.md#spline) · [Ribbons and trails](ribbons.md) · [Prefabs](prefabs.md)
