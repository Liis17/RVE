# Physics queries and bodies

A ray uses a world origin, a nonzero direction and a distance. A successful miss differs from an invalid query. Use casts for swept shapes and overlaps for stationary volumes.

`QueryOptions::default()` includes every layer (`u32::MAX`), excludes triggers and ignores no objects.

## Concepts

Query the physics world from a callback. Use a ray for a line of sight and a shape query for an area.

## Precise world queries

`ctx.physics()` exposes `raycast64`, `raycast_with_options64`, `raycast_all64`, `overlap64` and `shape_cast64`. Use `[f64; 3]` for the origin or center. `PhysicsRaycastHit64::point` is also `[f64; 3]`.

The shape helpers are `overlap_sphere64`, `overlap_box64`, `overlap_capsule64`, `sphere_cast64`, `box_cast64` and `capsule_cast64`. They use the same options, trigger and layer filters, pending collider enable and disable overrides, hit ordering and limits as the original queries. Directions, normals, dimensions, displacement, velocity, force and joint parameters retain single precision.

`ctx.physics().contact_point64()` returns `Option<[f64; 3]>`. The precise contact is available only during the current `on_collision_enter`, on either side of the collision. The existing contact argument keeps its single-precision fields.

## Reference

### Physics

Physics query access available during one script callback.

```rust
pub struct Physics<'a> {
    // opaque
}
```

### PhysicsRaycastHit

Result of a physics raycast.

```rust
use rve_sdk::Object;

pub struct PhysicsRaycastHit {
    pub object: Object,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}
```

### CharacterMove

Result of character capsule movement.

```rust
pub struct CharacterMove {
    pub translation: [f32; 3],
    pub grounded: bool,
    pub collided: bool,
}
```

### ColliderShape

Collider shape of a script collider component. Mesh shapes can be read but not written. Appended in ABI v18.

```rust
pub enum ColliderShape {
    Box,
    Sphere,
    Capsule,
    ConvexMesh,
    TriangleMesh,
}
```

### Collider

Collider component read or written by scripts. `size` is the full box extent; `radius` and `height` apply to spheres and capsules. Appended in ABI v18.

```rust
use rve_sdk::ColliderShape;

pub struct Collider {
    pub shape: ColliderShape,
    pub size: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub offset: [f32; 3],
    pub trigger: bool,
}
```

### BodyKind

Rigid body kind. Appended in ABI v18.

```rust
pub enum BodyKind {
    Static,
    Kinematic,
    Dynamic,
}
```

### CcdMode

`CcdMode::Auto` (default), `CcdMode::Off` and `CcdMode::On` select [continuous collision detection](../../physics/simulation.md#continuous-collision-detection). The mode is separate from `RigidBody`. Editing mass or kind keeps it.

### Object::get_ccd

```rust
pub fn get_ccd(&self, ctx: &Context<'_>) -> Result<CcdMode, PhysicsError>;
```

Reads the current mode including staged writes. Unknown codes return `InvalidInput`.

### Object::set_ccd

```rust
pub fn set_ccd(&self, ctx: &mut Context<'_>, mode: CcdMode) -> Result<(), PhysicsError>;
```

For a projectile, call `ctx.object().set_ccd(ctx, rve_sdk::CcdMode::On)?` in a function returning a physics result. Both calls require ABI 38. A missing callback returns `Unavailable` and a refused operation returns `Rejected`. Changes roll back with a failed callback.

### RigidBody

Rigid body component values. Appended in ABI v18.

```rust
use rve_sdk::BodyKind;

pub struct RigidBody {
    pub kind: BodyKind,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}
```

### Joint

Joint component of an object. An object owns at most one joint. See [Joints](../../physics/joints.md) for behavior. Appended in ABI v37.

```rust
use rve_sdk::{JointKind, Object};

pub struct Joint {
    pub kind: JointKind,
    pub connected: Option<Object>,
    pub anchor: [f32; 3],
    pub connected_anchor: Option<[f32; 3]>,
    pub axis: [f32; 3],
    pub collide_connected: bool,
    pub break_force: Option<f32>,
    pub break_torque: Option<f32>,
}
```

| Field | Default in `Joint::new` | Meaning |
|---|---|---|
| `kind` | argument | What the joint keeps |
| `connected` | argument | Second object, `None` for the world |
| `anchor` | `[0.0; 3]` | Point in the owner's local space |
| `connected_anchor` | `None` | Point in the second object's local space, or a world position. `None` uses the owner's anchor at creation |
| `axis` | `[0.0, 1.0, 0.0]` | Nonzero hinge axis in the owner's local space |
| `collide_connected` | `false` | Allow contacts between the two bodies |
| `break_force` | `None` | Positive force in newtons that breaks the joint |
| `break_torque` | `None` | Positive torque in N·m that breaks the joint |

### Joint::new

Creates joint settings with the defaults above. It does not change any object.

```rust
pub fn new(kind: JointKind, connected: Option<Object>) -> Joint;
```

| Parameter | Type | Requirement |
|---|---|---|
| `kind` | `JointKind` | Required |
| `connected` | `Option<Object>` | Second object or `None` |

### JointKind

What a joint keeps between its two bodies. Appended in ABI v37.

```rust
use rve_sdk::HingeMotor;

pub enum JointKind {
    Fixed,
    BallSocket,
    Hinge {
        limits_deg: Option<[f32; 2]>,
        motor: Option<HingeMotor>,
    },
    Distance { min: f32, max: f32 },
    Spring {
        rest_length: f32,
        stiffness: f32,
        damping: f32,
    },
}
```

`limits_deg` lies within −180..180 with the smaller value first. Distances need `0 <= min <= max` in metres. Spring values are nonnegative, in m, N/m and N·s/m.

### HingeMotor

Motor of a hinge joint. Appended in ABI v37.

```rust
pub struct HingeMotor {
    pub speed_deg: f32,
    pub max_torque: f32,
}
```

`speed_deg` is the target speed around the axis in degrees per second. `max_torque` is the largest torque in N·m. A motor with zero torque is off and reads back as `None`.

### JointBreak

Argument of [`Script::on_joint_break`](script-trait.md#scripton_joint_break). Appended in ABI v37.

```rust
use rve_sdk::Object;

pub struct JointBreak {
    pub other: Option<Object>,
    pub force: f32,
    pub torque: f32,
}
```

`other` is the second participant, `None` for a joint to the world. `force` is in newtons and `torque` in N·m.

### CharacterController

Character controller component values. `jump_height` and `use_gravity` drive `Object::simple_move` and `Object::jump`. Appended in ABI v18.

```rust
pub struct CharacterController {
    pub radius: f32,
    pub height: f32,
    pub step_height: f32,
    pub max_slope_deg: f32,
    pub snap_distance: f32,
    pub skin: f32,
    pub push_strength: f32,
    pub jump_height: f32,
    pub gravity_scale: f32,
    pub use_gravity: bool,
}
```

### QueryShape

Shape of an overlap or cast query. Appended in ABI v18.

```rust
pub enum QueryShape {
    Sphere { radius: f32 },
    Box { size: [f32; 3] },
    Capsule { radius: f32, height: f32 },
}
```

### QueryOptions

Options of overlap, raycast-all and shape-cast queries. Appended in ABI v18.

```rust
use rve_sdk::Object;

pub struct QueryOptions<'a> {
    /// Bit `n` enables collider layer `n`.
    pub layer_mask: u32,
    pub include_triggers: bool,
    /// Objects whose bodies are skipped by the query.
    pub ignore: &'a [Object],
}
```

### CollisionContact

Contact data for collision-enter callbacks.

```rust
pub struct CollisionContact {
    pub point: [f32; 3],
    /// Points from this script object's collider toward the other collider.
    pub normal: [f32; 3],
}
```

### PhysicsError

```rust
pub enum PhysicsError {
    Unavailable,
    Rejected,
    InvalidInput,
}
```

### Object::get_velocity

Reads a dynamic body's latest linear velocity.

```rust
pub fn get_velocity(&self, ctx: &Context<'_>) -> Result<[f32; 3], PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_velocity

Stages a dynamic body's linear velocity.

```rust
pub fn set_velocity(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `velocity` | `[f32; 3]` | Required |

### Object::add_impulse

Stages an impulse on a dynamic body.

```rust
pub fn add_impulse(&self, ctx: &mut Context<'_>, impulse: [f32; 3]) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `impulse` | `[f32; 3]` | Required |

### Object::add_force

Stages a force on a dynamic body for the next physics substeps.

```rust
pub fn add_force(&self, ctx: &mut Context<'_>, force: [f32; 3]) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `force` | `[f32; 3]` | Required |

### Object::move_character

Moves a character-controller capsule and returns its blocked translation and ground state.

```rust
pub fn move_character(&self, ctx: &mut Context<'_>, displacement: [f32; 3]) -> Result<CharacterMove, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `displacement` | `[f32; 3]` | Required |

### Object::is_grounded

Reads whether this object's character controller is grounded.

```rust
pub fn is_grounded(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_collider_enabled

Stages whether this object's collider participates in queries and contacts.

```rust
pub fn set_collider_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `enabled` | `bool` | Required |

### Object::is_collider_enabled

Reads the collider's latest enabled state, including writes earlier in this callback.

```rust
pub fn is_collider_enabled(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Physics::raycast

Casts a ray without including triggers or ignoring an object.

```rust
pub fn raycast(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `origin` | `[f32; 3]` | Required |
| `direction` | `[f32; 3]` | Nonzero direction |
| `max_distance` | `f32` | Finite positive distance |

### Physics::raycast_with_options

Casts a ray with trigger and self-exclusion options.

```rust
pub fn raycast_with_options(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, include_triggers: bool, ignore: Option<Object>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `origin` | `[f32; 3]` | Required |
| `direction` | `[f32; 3]` | Nonzero direction |
| `max_distance` | `f32` | Finite positive distance |
| `include_triggers` | `bool` | Required |
| `ignore` | `Option<Object>` | Pass `None` to omit |

### Object::collider

Reads the collider component, including writes earlier in this callback.

```rust
pub fn collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::get_collider

Reads the collider component. This name mirrors Lua's `get_collider` method.

```rust
pub fn get_collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_collider

Stages a replacement collider component; applied when the callback commits.

```rust
pub fn set_collider(&self, ctx: &mut Context<'_>, collider: Collider) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `collider` | `Collider` | Required |

### Object::rigid_body

Reads the rigid body component, including writes earlier in this callback.

```rust
pub fn rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::get_rigid_body

Reads the rigid body component. This name mirrors Lua's `get_rigid_body` method.

```rust
pub fn get_rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_rigid_body

Stages a replacement rigid body component.

```rust
pub fn set_rigid_body(&self, ctx: &mut Context<'_>, body: RigidBody) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `body` | `RigidBody` | Required |

### Object::joint

Reads the joint component, including writes earlier in this callback. `Ok(None)` means the object owns no joint.

```rust
pub fn joint(&self, ctx: &Context<'_>) -> Result<Option<Joint>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::get_joint

Reads the joint component. This name mirrors Lua's `get_joint` method.

```rust
pub fn get_joint(&self, ctx: &Context<'_>) -> Result<Option<Joint>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_joint

Stages a joint for this object, replacing its current one. Either object may have been spawned in this callback. The joint is then created after the spawn. Returns `InvalidInput` for a break limit that is zero, negative or NaN. Other invalid values, missing colliders, a pair without a dynamic body and dead objects return `Rejected`.

```rust
pub fn set_joint(&self, ctx: &mut Context<'_>, joint: Joint) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `joint` | `Joint` | Required |

### Object::remove_joint

Stages removal of the joint. `on_joint_break` is not called. Removing a missing joint succeeds.

```rust
pub fn remove_joint(&self, ctx: &mut Context<'_>) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::controller

Reads the character controller component, including writes earlier in this callback.

```rust
pub fn controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::get_controller

Reads the character controller component. This name mirrors Lua's `get_controller` method.

```rust
pub fn get_controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_controller

Stages a replacement character controller component.

```rust
pub fn set_controller(&self, ctx: &mut Context<'_>, controller: CharacterController) -> Result<(), PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `controller` | `CharacterController` | Required |

### Object::simple_move

Moves a character horizontally by `velocity.x/z` per second plus gravity. `velocity.y` is ignored. Only valid during update.

```rust
pub fn simple_move(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<CharacterMove, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `velocity` | `[f32; 3]` | Required |

### Object::jump

Starts a jump when the character is grounded; `Ok(false)` if it is airborne.

```rust
pub fn jump(&self, ctx: &mut Context<'_>) -> Result<bool, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::vertical_velocity

Reads the character's vertical velocity, including writes earlier in this callback.

```rust
pub fn vertical_velocity(&self, ctx: &Context<'_>) -> Result<f32, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::overlaps

Objects whose colliders overlap this object's body through an active trigger pair.

```rust
pub fn overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::get_overlaps

Lists the objects in active trigger pairs with this object. Mirrors Lua's `get_overlaps`.

```rust
pub fn get_overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Physics::overlap

Objects whose colliders intersect a convex shape at `center`.

```rust
pub fn overlap(&self, shape: QueryShape, center: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `shape` | `QueryShape` | Required |
| `center` | `[f32; 3]` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::overlap_sphere

Objects intersecting a sphere centered at `center`.

```rust
pub fn overlap_sphere(&self, center: [f32; 3], radius: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `radius` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::overlap_box

Objects intersecting an axis-aligned box with full extents `size`.

```rust
pub fn overlap_box(&self, center: [f32; 3], size: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `size` | `[f32; 3]` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::overlap_capsule

Objects intersecting an upright capsule centered at `center`.

```rust
pub fn overlap_capsule(&self, center: [f32; 3], radius: f32, height: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `radius` | `f32` | Required |
| `height` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::raycast_all

Every ray hit, nearest first. Triggers and layers follow `options`.

```rust
pub fn raycast_all(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, options: QueryOptions<'_>) -> Result<Vec<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `origin` | `[f32; 3]` | Required |
| `direction` | `[f32; 3]` | Nonzero direction |
| `max_distance` | `f32` | Finite positive distance |
| `options` | `QueryOptions<'_>` | Required |

### Physics::shape_cast

Sweeps a convex shape from `center` along `displacement` and returns the first hit.

```rust
pub fn shape_cast(&self, shape: QueryShape, center: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `shape` | `QueryShape` | Required |
| `center` | `[f32; 3]` | Required |
| `displacement` | `[f32; 3]` | Required |
| `skin` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::sphere_cast

Sweeps a sphere from `center` along `displacement` and returns the first hit.

```rust
pub fn sphere_cast(&self, center: [f32; 3], radius: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `radius` | `f32` | Required |
| `displacement` | `[f32; 3]` | Required |
| `skin` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::box_cast

Sweeps an axis-aligned box with full extents `size` and returns the first hit.

```rust
pub fn box_cast(&self, center: [f32; 3], size: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `size` | `[f32; 3]` | Required |
| `displacement` | `[f32; 3]` | Required |
| `skin` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

### Physics::capsule_cast

Sweeps an upright capsule from `center` and returns the first hit.

```rust
pub fn capsule_cast(&self, center: [f32; 3], radius: f32, height: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `center` | `[f32; 3]` | Required |
| `radius` | `f32` | Required |
| `height` | `f32` | Required |
| `displacement` | `[f32; 3]` | Required |
| `skin` | `f32` | Required |
| `options` | `QueryOptions<'_>` | Required |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.physics().raycast([0.0; 3], [0.0, -1.0, 0.0], 2.0);
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(p) = ctx.object().world_position(ctx) {
            match ctx.physics().raycast(p, [0.0, -1.0, 0.0], 10.0) {
                Ok(Some(_)) => ctx.log_info("Surface below"),
                Ok(None) => ctx.log_info("Clear"),
                Err(e) => ctx.log_warn(e.to_string()),
            }
        }
    }
}
```

Attach to a character controller. Request a jump only on a grounded press.

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if !ctx.input().key_pressed(Key::Space) { return; }
        let actor = ctx.object();
        match actor.is_grounded(ctx) {
            Ok(true) => {
                if let Err(e) = actor.jump(ctx) { ctx.log_warn(e.to_string()); }
            }
            Ok(false) => {}
            Err(e) => ctx.log_warn(e.to_string()),
        }
    }
}
```

## Pitfalls

Distinguish an empty hit from a failed query. A staged transform edit does not guarantee a new physics pose in the same callback.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
