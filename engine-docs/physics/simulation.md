# Simulation and components

The player integrates dynamic bodies at a fixed frequency. A static collider can support a body without a script.

## Concepts

Distances are in metres, time in seconds and Y points up. The simulation accumulates elapsed time and takes up to the configured number of steps per update. Rendering interpolates dynamic poses between steps. Fast dynamic bodies automatically use continuous collision detection for translation. Resting groups of bodies can sleep together.

## Reference

Set these optional keys in `project.rveproject`. Invalid ranges or nonfinite numbers fail validation.

| Section | Key | Default and meaning |
|---|---|---|
| `[physics]` | `gravity` | Three accelerations in m/s², default `[0.0,-9.81,0.0]` |
| | `fixed_hz` | Integer 1–1000, default 60 |
| | `max_substeps` | Integer 1–64, default 8 |
| `[physics.collision_matrix]` | `masks` | Exactly 32 unsigned 32-bit integers, all 4294967295 by default |

Optional `[layers]` key `names` lists up to 32 unique names of 1–64 ASCII letters, digits, hyphens or underscores. Empty strings preserve unnamed slots. The first two slots are always normalized to `Default` and `UI`.

Set `layer` on each scene object (0–31, default 0). Row i must contain bit j **and** row j must contain bit i for the pair to interact. Queries take their own mask.

### Scene and prefab tables

In `[objects.collider]` choose `shape` from the following table. Dimensions are local, finite and positive for the selected primitive.

| Shape | Geometry |
|---|---|
| `box` (default) | `half_extents = [0.5,0.5,0.5]` measured from the centre |
| `sphere` | `radius = 0.5` |
| `capsule` | `radius = 0.5`, `height = 1.0` along the straight section |
| `convex_mesh` | Hull of the object's mesh renderer geometry. Hull construction limits are 4096 input points, 256 vertices and 256 iterations |
| `triangle_mesh` | Mesh renderer triangles. Dynamic bodies cannot use this shape |

`offset` defaults to local `[0,0,0]`. Set `trigger = true` to report overlaps without contact response (default false). Inline `friction` defaults to 0.5 and must be nonnegative. `restitution` defaults to 0 and ranges from 0 to 1. Optional `material` points to a declared physical material and overrides both values.

A collider alone is static. Adding `[objects.rigid_body]` requires a collider. Its `kind` defaults to `dynamic` (simulation owns motion, no parent allowed). Use `static` for fixed scenery or `kinematic` for a moving platform driven by transforms. `mass` defaults to 1 and must be positive. Nonnegative `linear_damping` and `angular_damping` default to 0 and 0.05. `gravity_scale` multiplies acceleration (default 1). `lock_rotation` defaults to false.

Use `[objects.character_controller]` alone on the character. A separate collider or body on that object fails validation.

| Key | Default | Meaning |
|---|---:|---|
| `radius`, `height` | 0.35, 1.1 | Positive capsule radius and straight height |
| `step_height` | 0.3 | Maximum step up |
| `max_slope_deg` | 45 | Walkable angle, strictly between 0 and 90 |
| `snap_distance` | 0.2 | Ground search below the character |
| `skin` | 0.02 | Clearance during sweeps |
| `push_strength` | 1 | Strength applied to dynamic bodies |
| `use_gravity` | false | Integrate vertical motion during simple movement |
| `gravity_scale`, `jump_height` | 1, 1 | Gravity multiplier and target jump height |

All controller numbers must be finite. Distances and strengths must be nonnegative.

### Physical material

A UTF-8 TOML `.rvephysmat` accepts nonnegative `static_friction` and `dynamic_friction` (both 0.6), `bounciness` from 0 to 1 (0), and `friction_combine` and `bounce_combine` (both `average`). For each property the higher priority rule wins, in increasing order `average`, `minimum`, `multiply`, `maximum`. The selected operation combines both surfaces' coefficients. Unknown fields, bad values or an unreadable reference fail loading.

## Examples

For a gravity-free scene set the project section below. Add the sensor to an existing scene with a camera.

```toml
[physics]
gravity = [0.0, 0.0, 0.0]
```

```toml
[[objects]]
id = "sensor"
[objects.collider]
trigger = true
```

For a bouncing ball use normal gravity and smaller steps. The last layer below interacts only with itself.

```toml
[physics]
fixed_hz = 120
max_substeps = 12
[layers]
names = ["Default", "UI", "Player", "Pickup"]
[physics.collision_matrix]
masks = [4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 2147483648]
```

Save `Assets/materials/rubber.rvephysmat` with these contents.

```toml
bounciness = 0.9
bounce_combine = "maximum"
```

Save `Assets/materials/ice.rvephysmat` alongside it.

```toml
static_friction = 0.04
dynamic_friction = 0.02
friction_combine = "multiply"
```

Append these declarations to the scene. Attach the movement example from [Scripting](scripting.md) to the player.

```toml
[[assets]]
path = "/materials/rubber.rvephysmat"
[[assets]]
path = "/materials/ice.rvephysmat"
[[objects]]
id = "floor"
[objects.collider]
half_extents = [10.0, 0.1, 10.0]
material = "/materials/ice.rvephysmat"

[[objects]]
id = "ball"
[objects.transform]
position = [0.0, 4.0, 0.0]
[objects.collider]
shape = "sphere"
material = "/materials/rubber.rvephysmat"
[objects.rigid_body]
kind = "dynamic"

[[objects]]
id = "player"
[objects.transform]
position = [2.0, 1.1, 0.0]
[objects.character_controller]
use_gravity = true
jump_height = 1.2
```

## Pitfalls

Once an update reaches its substep limit, at most one step of backlog survives. A slow frame can therefore lose simulation time. The broad phase supports 16384 items and 1000000 candidate pairs. Each triangle mesh supports up to 262144 triangles. Use simpler shapes if a dense scene exceeds these budgets.

Nonuniform scaling uses the largest absolute axis for a sphere and the larger absolute X/Z scale for capsule radius. Capsule height scales along Y. A controller limits the speed used for pushing to 10 m/s.

A prefab collider override replaces the whole component. Include the material again if it should survive the override. For a hollow or concave environment use a static triangle mesh. A convex hull fills recesses.

## See also

[Movement, queries and contacts](scripting.md)
