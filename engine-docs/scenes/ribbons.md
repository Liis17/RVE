# Ribbons and trails

A ribbon is a flat strip drawn along a path. `spline_mesh` draws one along the [spline](splines.md) of its object, for roads, borders and painted lines. `trail_renderer` draws one behind something that moves: a groove left by a sword tip or the arc behind a blade. Trail points expire on their own.

## Concepts

Ribbons use a Lit [material](../rendering/materials.md) and receive light, shadows and fog. They are always transparent, cast no shadows, have no collision and are visible from both sides. Without a material they are white. U of the texture runs along the path, V goes from 0 to 1 across it.

A trail takes its points from one of two sources:

- **`points`** — a script passes contact points with the surface normal. The ribbon lies flat on that surface. The engine does not look for the surface itself: cast a [ray](../scripting/lua/physics.md#rvephysicsraycast) and pass the hit.
- **`blade`** — two local points of the object, usually the hilt and the tip. The engine samples them every tick while the trail emits.

Points stay in world space and do not follow the object. A trail has sections, and nothing is drawn between two sections. A new section starts after a break from a script, after emission is turned off, when the object is inactive, and when the source jumps farther than `break_distance`.

Age counts game time. Pause and a zero time scale freeze the trail. Points are lost with their object and are never saved to the scene file.

## Reference

### Spline mesh component

Write the settings under `[objects.spline_mesh]`. The object must also have `[objects.spline]`, otherwise the document is rejected. All fields are optional.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `material` | path | absent | `.rvemat` listed in `[[assets]]`. Absent gives white Lit |
| `visible` | bool | true | Draw the ribbon |
| `width` | number | 1.0 | Above 0, world metres. Object scale does not change it |
| `segment_length` | number | 0.25 | 0.02–10, distance between cross-sections in metres |
| `tile_length` | number | 1.0 | Metres per texture repeat. 0 stretches the texture over the whole ribbon |
| `color` | vec4 | [1,1,1,1] | Linear multiplier. RGB is nonnegative, alpha is 0–1 |

The ribbon lies across the local Y axis of the object. If a script removes the spline, the ribbon disappears and returns together with the spline. A curve longer than 4096 cross-sections uses a larger step.

### Trail renderer component

Write the settings under `[objects.trail_renderer]`. All fields are optional. An object has one trail, so put a groove and an arc on different objects.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `source` | string | points | points or blade |
| `blade_start` | vec3 | [0,0,0] | Local point of one edge, V = 0. Used by blade |
| `blade_end` | vec3 | [0,1,0] | Local point of the other edge, V = 1. Used by blade |
| `material` | path | absent | `.rvemat` listed in `[[assets]]`. Absent gives white Lit |
| `emitting` | bool | true | Accept new points. Existing points keep fading when it is off |
| `width` | number | 0.05 | Above 0, world metres. Used by points |
| `surface_offset` | number | 0.005 | Nonnegative lift along the normal in metres. Used by points |
| `min_distance` | number | 0.05 | 0.001–10, metres between stored points |
| `break_distance` | number | 2.0 | Above `min_distance`. A longer jump starts a new section |
| `lifetime` | number | 8.0 | Above 0, seconds a point lives |
| `fade_time` | number | 2.0 | From 0 to `lifetime`, fade at the end of the life. 0 removes points without a fade |
| `max_points` | integer | 256 | 2–1024. The oldest points are dropped first |
| `tile_length` | number | 0.5 | Metres per texture repeat. 0 stretches the texture over a section, so it moves as the trail grows |
| `color` | vec4 | [1,1,1,1] | Linear multiplier. RGB is nonnegative, alpha is 0–1 |

Contact points are joined by straight segments. Blade edges follow a smooth curve through the samples, so a fast swing stays round at a low frame rate.

Invalid data rejects the document and names the field, for example `trail_renderer.fade_time`. In a prefab override `[instances.overrides.spline_mesh]` and `[instances.overrides.trail_renderer]` replace the whole component.

### Drawing order

Spline ribbons and `points` trails are drawn before transparent meshes, `blade` trails after them. Inside each group farther ribbons are drawn first.

### Limits

One view draws up to 131072 ribbon vertices. A ribbon that does not fit is skipped whole with one warning in the log. Two vertices are used per cross-section.

## Examples

### Road

```toml
[[assets]]
path = "/materials/road.rvemat"
[[objects]]
id = "road"
[objects.spline]
[[objects.spline.points]]
position = [-6.0, 0.02, 0.0]
[[objects.spline.points]]
position = [0.0, 0.02, 2.0]
[[objects.spline.points]]
position = [6.0, 0.02, 0.0]
[objects.spline_mesh]
material = "/materials/road.rvemat"
width = 3.0
tile_length = 3.0
```

### Sword with a groove and an arc

The arc belongs to the sword. The groove is a separate object that is never removed, so it survives the sword.

```toml
[[objects]]
id = "groove"
[objects.trail_renderer]
width = 0.04
min_distance = 0.03
color = [0.05, 0.04, 0.03, 0.8]
[[objects]]
id = "sword"
[objects.trail_renderer]
source = "blade"
blade_start = [0.0, 0.2, 0.0]
blade_end = [0.0, 1.2, 0.0]
emitting = false
lifetime = 0.12
fade_time = 0.1
min_distance = 0.02
break_distance = 4.0
tile_length = 0.0
color = [0.8, 0.9, 1.0, 0.4]
[[objects]]
id = "sword_tip"
parent = "sword"
[objects.transform]
position = [0.0, 1.2, 0.0]
```

The scripts that drive it are in [Lua](../scripting/lua/ribbons.md#cut-a-groove-in-the-ground) and [Rust](../scripting/rust/ribbons.md#cut-a-groove-in-the-ground).

## Pitfalls

- Pass a break when the contact is lost. Without it the next contact within `break_distance` is joined to the last one.
- One ray per frame leaves straight chords on uneven ground when the source moves fast. Cast several rays between the previous and the new place.
- A wide ribbon does not bend across its width. On rough ground its edges go under or above the surface. Keep grooves narrow or raise `surface_offset`.
- Far terrain is drawn with less detail than its collision, so a groove far from the camera can go under the ground.
- Materials with their own surface shader are not supported. Such a ribbon is skipped with one warning.
- `opaque` and `mask` materials are blended by their alpha like `blend` ones. `alpha_cutoff` has no effect.
- A path that crosses itself doubles the opacity at the crossing.
- An arc is drawn over glass, also when it is behind the glass.
- Temporal anti-aliasing and upscalers see no motion of a ribbon and use the motion of the background.

## See also

[Components](components.md#spline_mesh) · [Splines](splines.md) · [Materials](../rendering/materials.md) · [Editing in Inspector](../editor/scene-editing.md#ribbons-and-trails)
