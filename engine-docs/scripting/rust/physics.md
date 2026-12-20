# Physics queries and bodies

A ray uses a world origin, a nonzero direction and a distance. A successful miss differs from an invalid query. Use casts for swept shapes and overlaps for stationary volumes.

`QueryOptions::default()` includes every layer (`u32::MAX`), excludes triggers and ignores no objects.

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

### RigidBody

Rigid body component values. Appended in ABI v18.

```rust
pub struct RigidBody {
    pub kind: BodyKind,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}
```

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

### Object::set_velocity

Stages a dynamic body's linear velocity.

```rust
pub fn set_velocity(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<(), PhysicsError>;
```

### Object::add_impulse

Stages an impulse on a dynamic body.

```rust
pub fn add_impulse(&self, ctx: &mut Context<'_>, impulse: [f32; 3]) -> Result<(), PhysicsError>;
```

### Object::add_force

Stages a force on a dynamic body for the next physics substeps.

```rust
pub fn add_force(&self, ctx: &mut Context<'_>, force: [f32; 3]) -> Result<(), PhysicsError>;
```

### Object::move_character

Moves a character-controller capsule and returns its blocked translation and ground state.

```rust
pub fn move_character(&self, ctx: &mut Context<'_>, displacement: [f32; 3]) -> Result<CharacterMove, PhysicsError>;
```

### Object::is_grounded

Reads whether this object's character controller is grounded.

```rust
pub fn is_grounded(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>;
```

### Object::set_collider_enabled

Stages whether this object's collider participates in queries and contacts.

```rust
pub fn set_collider_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), PhysicsError>;
```

### Object::is_collider_enabled

Reads the collider's latest enabled state, including writes earlier in this callback.

```rust
pub fn is_collider_enabled(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>;
```

### Physics::raycast

Casts a ray without including triggers or ignoring an object.

```rust
pub fn raycast(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

### Physics::raycast_with_options

Casts a ray with trigger and self-exclusion options.

```rust
pub fn raycast_with_options(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, include_triggers: bool, ignore: Option<Object>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

### Object::collider

Reads the collider component, including writes earlier in this callback.

```rust
pub fn collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>;
```

### Object::get_collider

Reads the collider component. This name mirrors Lua's `get_collider` method.

```rust
pub fn get_collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>;
```

### Object::set_collider

Stages a replacement collider component; applied when the callback commits.

```rust
pub fn set_collider(&self, ctx: &mut Context<'_>, collider: Collider) -> Result<(), PhysicsError>;
```

### Object::rigid_body

Reads the rigid body component, including writes earlier in this callback.

```rust
pub fn rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>;
```

### Object::get_rigid_body

Reads the rigid body component. This name mirrors Lua's `get_rigid_body` method.

```rust
pub fn get_rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>;
```

### Object::set_rigid_body

Stages a replacement rigid body component.

```rust
pub fn set_rigid_body(&self, ctx: &mut Context<'_>, body: RigidBody) -> Result<(), PhysicsError>;
```

### Object::controller

Reads the character controller component, including writes earlier in this callback.

```rust
pub fn controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>;
```

### Object::get_controller

Reads the character controller component. This name mirrors Lua's `get_controller` method.

```rust
pub fn get_controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>;
```

### Object::set_controller

Stages a replacement character controller component.

```rust
pub fn set_controller(&self, ctx: &mut Context<'_>, controller: CharacterController) -> Result<(), PhysicsError>;
```

### Object::simple_move

Moves a character horizontally by `velocity.x/z` per second plus gravity. `velocity.y` is ignored. Only valid during update.

```rust
pub fn simple_move(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<CharacterMove, PhysicsError>;
```

### Object::jump

Starts a jump when the character is grounded; `Ok(false)` if it is airborne.

```rust
pub fn jump(&self, ctx: &mut Context<'_>) -> Result<bool, PhysicsError>;
```

### Object::vertical_velocity

Reads the character's vertical velocity, including writes earlier in this callback.

```rust
pub fn vertical_velocity(&self, ctx: &Context<'_>) -> Result<f32, PhysicsError>;
```

### Object::overlaps

Objects whose colliders overlap this object's body through an active trigger pair.

```rust
pub fn overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Object::get_overlaps

Lists the objects in active trigger pairs with this object. Mirrors Lua's `get_overlaps`.

```rust
pub fn get_overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Physics::overlap

Objects whose colliders intersect a convex shape at `center`.

```rust
pub fn overlap(&self, shape: QueryShape, center: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Physics::overlap_sphere

Objects intersecting a sphere centered at `center`.

```rust
pub fn overlap_sphere(&self, center: [f32; 3], radius: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Physics::overlap_box

Objects intersecting an axis-aligned box with full extents `size`.

```rust
pub fn overlap_box(&self, center: [f32; 3], size: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Physics::overlap_capsule

Objects intersecting an upright capsule centered at `center`.

```rust
pub fn overlap_capsule(&self, center: [f32; 3], radius: f32, height: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>;
```

### Physics::raycast_all

Every ray hit, nearest first. Triggers and layers follow `options`.

```rust
pub fn raycast_all(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, options: QueryOptions<'_>) -> Result<Vec<PhysicsRaycastHit>, PhysicsError>;
```

### Physics::shape_cast

Sweeps a convex shape from `center` along `displacement` and returns the first hit.

```rust
pub fn shape_cast(&self, shape: QueryShape, center: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

### Physics::sphere_cast

Sweeps a sphere from `center` along `displacement` and returns the first hit.

```rust
pub fn sphere_cast(&self, center: [f32; 3], radius: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

### Physics::box_cast

Sweeps an axis-aligned box with full extents `size` and returns the first hit.

```rust
pub fn box_cast(&self, center: [f32; 3], size: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

### Physics::capsule_cast

Sweeps an upright capsule from `center` and returns the first hit.

```rust
pub fn capsule_cast(&self, center: [f32; 3], radius: f32, height: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.physics().raycast([0.0; 3], [0.0, -1.0, 0.0], 2.0);
    }
}
```

```rust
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

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
