# Simulation and components

The player integrates dynamic bodies at a fixed frequency. A static collider can support a body without a script.

## Concepts

Distances are in metres, time in seconds and Y points up. The simulation accumulates elapsed time and takes up to the configured number of steps per update. Rendering interpolates dynamic poses between steps. Dynamic bodies default to automatic continuous collision detection. Resting groups of bodies connected by contacts or [joints](joints.md) can sleep together.

## Reference

### Project simulation settings

Set these optional keys in `project.rveproject`. Invalid ranges or nonfinite numbers fail validation.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `gravity` | number[3] | [0,-9.81,0] | Finite world acceleration in m/s² |
| `fixed_hz` | integer | 60 | 1–1000 simulation steps per second |
| `max_substeps` | integer | 8 | 1–64 steps per update |

### Collision matrix

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `masks` | integer[32] | all bits set | One unsigned 32-bit mask per layer in `[physics.collision_matrix]` |

### Layer names and membership

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `names` | string array | reserved names | Up to 32 slots in [layers] |
| `layer` | integer | 0 | Object slot from 0 to 31 |

Optional `[layers]` key `names` lists up to 32 unique names of 1–64 ASCII letters, digits, hyphens or underscores. Empty strings preserve unnamed slots. The first two slots are always normalized to `Default` and `UI`.

Set `layer` on each scene object (0–31, default 0). Row i must contain bit j **and** row j must contain bit i for the pair to interact. Queries take their own mask.

### Scene and prefab tables

Place each component under its owning `[[objects]]` entry. Invalid component combinations fail scene validation.

### Collider

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | string | box | One of the five shapes below |
| `half_extents` | number[3] | [0.5,0.5,0.5] | Positive box half sizes |
| `radius` | number | 0.5 | Positive sphere or capsule radius |
| `height` | number | 1 | Positive straight capsule length |
| `offset` | number[3] | [0,0,0] | Local centre |
| `trigger` | boolean | false | Report overlaps without response |
| `friction` | number | 0.5 | Nonnegative sliding resistance |
| `restitution` | number | 0 | Bounce fraction, 0–1 |
| `material` | path | absent | Declared .rvephysmat overrides inline coefficients |

In `[objects.collider]` choose `shape` from the following table. Dimensions are local, finite and positive for the selected primitive.

| Shape | Geometry |
|---|---|
| `box` (default) | `half_extents = [0.5,0.5,0.5]` measured from the centre |
| `sphere` | `radius = 0.5` |
| `capsule` | `radius = 0.5`, `height = 1.0` along the straight section |
| `convex_mesh` | Hull of the object's mesh renderer geometry. Hull construction limits are 4096 input points, 256 vertices and 256 iterations |
| `triangle_mesh` | Mesh renderer triangles. Dynamic bodies cannot use this shape |

`offset` defaults to local `[0,0,0]`. Set `trigger = true` to report overlaps without contact response (default false). Inline `friction` defaults to 0.5 and must be nonnegative. `restitution` defaults to 0 and ranges from 0 to 1. Optional `material` points to a declared physical material and overrides both values.

### Rigid body

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | dynamic | static, kinematic or dynamic |
| `mass` | number | 1 | Positive mass |
| `linear_damping` | number | 0 | Nonnegative translation damping |
| `angular_damping` | number | 0.05 | Nonnegative rotation damping |
| `gravity_scale` | number | 1 | Finite acceleration multiplier |
| `lock_rotation` | boolean | false | Prevent rotation |

A collider alone is static. Adding `[objects.rigid_body]` requires a collider. Its `kind` defaults to `dynamic` (simulation owns motion, no parent allowed). Use `static` for fixed scenery or `kinematic` for a moving platform driven by transforms. `mass` defaults to 1 and must be positive. Nonnegative `linear_damping` and `angular_damping` default to 0 and 0.05. `gravity_scale` multiplies acceleration (default 1). `lock_rotation` defaults to false.

### Joint

Use `[objects.joint]` to tie the body to another object or to the world. See [Joints](joints.md) for all fields, scripts and events.

### Character controller

Use `[objects.character_controller]` on a root. A separate collider or rigid body on that object fails validation. Add a [native player or NPC controller](../scenes/characters.md) for built-in movement. Its `locomotion` settings control gravity and jumping.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `radius` | number | 0.35 | Positive capsule radius |
| `height` | number | 1.1 | Positive straight section |
| `step_height` | number | 0.3 | Nonnegative maximum step up |
| `max_slope_deg` | number | 45 | Walkable angle strictly between 0 and 90 degrees |
| `snap_distance` | number | 0.2 | Nonnegative ground search distance |
| `skin` | number | 0.02 | Nonnegative sweep clearance |
| `push_strength` | number | 1 | Nonnegative push applied to dynamic bodies |
| `use_gravity` | boolean | false | Integrate vertical motion during simple movement |
| `gravity_scale` | number | 1 | Gravity multiplier |
| `jump_height` | number | 1 | Nonnegative target height |

All controller numbers must be finite. Distances and strengths must be nonnegative.

### Physical material

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `static_friction` | number | 0.6 | Nonnegative resistance at rest |
| `dynamic_friction` | number | 0.6 | Nonnegative resistance while sliding |
| `bounciness` | number | 0 | Restitution, 0–1 |
| `friction_combine` | string | average | average, minimum, multiply or maximum for friction |
| `bounce_combine` | string | average | Same choices for restitution |

A UTF-8 TOML `.rvephysmat` accepts nonnegative `static_friction` and `dynamic_friction` (both 0.6), `bounciness` from 0 to 1 (0), and `friction_combine` and `bounce_combine` (both `average`). For each property the higher priority rule wins, in increasing order `average`, `minimum`, `multiply`, `maximum`. The selected operation combines both surfaces' coefficients. Unknown fields, bad values or an unreadable reference fail loading.

## Examples

For a gravity-free scene set the project section below. Save the second block as `Assets/scenes/sensor.rvescene`.

```toml
[physics]
gravity = [0.0, 0.0, 0.0]
```

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

[[objects]]
id = "sensor"
[objects.collider]
trigger = true
[[objects]]
id = "crate"
[objects.transform]
position = [2.0, 0.0, 0.0]
[objects.collider]
[objects.rigid_body]
[[objects]]
id = "player"
[objects.transform]
position = [-2.0, 0.0, 0.0]
[objects.character_controller]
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

Save this as `Assets/scenes/ball.rvescene`. Attach the movement example from [Scripting](scripting.md) to the player.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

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

### Launch the ball from a script

Save one Lua example in `Assets/scripts/play.lua`, declare `[[assets]]` with `path = "/scripts/play.lua"` and add `[[objects.lite_scripts]]` with that path to the indicated object. Alternatively put the corresponding Rust file in `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with the exported `name`. These examples use the [sample scene](simulation.md).


Attach to `ball`. The impulse only happens once.

```lua
local Launch = {}
function Launch:on_start()
  rve.find("ball"):add_impulse({x=0,y=2,z=0})
end
return Launch
```

```rust
use rve_sdk::{Context, Params, Script};
struct Launch;
impl Script for Launch {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().add_impulse(ctx, [0.0, 2.0, 0.0]);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Launch))
}
rve_sdk::export_scripts! { "Launch" => create, }
```

## Pitfalls

Once an update reaches its substep limit, at most one step of backlog survives. A slow frame can therefore lose simulation time. The broad phase supports 16384 items and 1000000 candidate pairs. Each triangle mesh supports up to 262144 triangles. Use simpler shapes if a dense scene exceeds these budgets.

Nonuniform scaling uses the largest absolute axis for a sphere and the larger absolute X/Z scale for capsule radius. Capsule height scales along Y. A controller limits the speed used for pushing to 10 m/s.

A prefab collider override replaces the whole component. Include the material again if it should survive the override. For a hollow or concave environment use a static triangle mesh. A convex hull fills recesses.

## Large worlds

Bodies, joints, characters, contacts and queries keep centimetres up to 10,000 km from the origin. Place objects there with [precise positions](../scenes/scene-files.md#precise-positions). Several distant areas can be simulated at once, independently of the camera. Script functions still take and return 32-bit coordinates, about 1 metre apart at that distance: use relative calls such as character movement, velocities and impulses there.

A dynamic body that leaves the supported coordinate range, about 2.2 × 10¹² metres from the origin, is switched off together with its joints and a warning is written once. Its object stays at the last valid position. Moving the object back creates the body again at rest. Joints broken earlier stay broken.

## See also

[Movement, queries and contacts](scripting.md)

## Continuous collision detection

Only a dynamic body can request a sweep. With `auto`, the relative linear travel plus the two angular travel bounds must exceed half the smallest local half-extent of the requesting collider. This is the default for existing scenes, which can now get additional collisions and trigger events. With `on`, any relative motion qualifies. With `off`, the body still participates in discrete contacts and can be hit by another body's sweep. Static and kinematic bodies retain their setting when changing kind.

For a projectile that must detect slow moving doors too, set the mode on its prefab.

```toml
[[objects]]
id = "projectile"
[objects.collider]
shape = "sphere"
radius = 0.05
[objects.rigid_body]
ccd = "on"
gravity_scale = 0.0
```

The world advances to each earliest impact and solves the affected contact and joint islands within the same fixed step. The remaining motion uses the new velocities. Layer masks and connected-body exclusions still apply. Triggers report entry and exit along the travelled path without blocking it. Two triggers ignore each other.

Simultaneous triangles of one mesh can contribute different contact normals to the same solver pass. Rotating triggers use adaptive distance and penetration checks to separate intervals, including exit and re-entry within a step. Very short grazing intervals within the numerical tolerance can merge.

The solver handles up to eight impact groups per step. At that limit, on incomplete broadphase searches, or when a mesh or numerical limit prevents verification, potentially affected bodies and connected moving targets stay at the last verified pose. Only the eight-group limit stops all pending impacts. A local failure holds the affected trajectories for the rest of the step while independent impacts and trigger crossings still run. Repeated sweeps, impact updates and the final kinematic pair update share a comparison budget. Unchecked pairs retain their previous state until verified. Overlapping bounds may conservatively stop more bodies than the actual contacts would require. The fixed callback count and network packet layouts are unchanged. Apply runtime mode changes on the authority, as the mode has no separate replication field.
