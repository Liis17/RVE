# Movement, queries and contacts

Use an overlap to find nearby objects, a cast to test a path, or callbacks to react when two objects start or stop touching.

## Concepts

Component reads describe one object. Queries inspect a region now. Pair callbacks describe changes observed by the simulation.

## Reference

Direct movement, simple movement, jumping and controller replacement on this page apply to a physics capsule without a native role. On a [Player Controller or NPC Controller](../scenes/characters.md), use [Lua character commands](../scripting/lua/characters.md) or [Rust character commands](../scripting/rust/characters.md).

### Lua objects

Call these methods with `:` on a live object from `rve.find(id)`. Vectors have finite numeric `x,y,z`. Component settings follow [Simulation](simulation.md). Lua reports invalid arguments and rejected operations as script errors. Check that the object and component still exist before use.

| Call | Result and use |
|---|---|
| `get_velocity()`, `set_velocity(v)` | Read or replace linear velocity in m/s |
| `add_impulse(v)`, `add_force(v)` | Apply an instantaneous impulse or a force to a dynamic body |
| `get_collider()`, `set_collider(t)` | Shape, full box `size`, radius, height, offset and trigger. Mesh shapes are read-only |
| `get_rigid_body()`, `set_rigid_body(t)` | Read or edit the six body settings |
| `get_controller()`, `set_controller(t)` | Read or edit controller settings |
| `is_collider_enabled()`, `set_collider_enabled(bool)` | Read or toggle participation |
| `get_overlaps()` | Array of overlapping objects |
| `move(displacement)`, `simple_move(velocity)` | Move the controller by a displacement or supply speed for time integration. Returns `grounded` and `collided` flags |
| `is_grounded()`, `vertical_velocity()`, `jump()` | Ground flag, vertical speed and whether a jump started. Enable controller gravity and use simple movement for jumping |

Setters take a table of changes for components. Commands need no return value. Use `get_overlaps` for active trigger pairs. For a spatial search independent of those pairs, use a query.

Call `simple_move` during update or fixed update. It integrates X and Z and ignores the supplied Y. The controller retains vertical velocity between calls. Calling `jump` without gravity raises an error. An airborne character returns false. On the ground the launch speed is the square root of twice the downward acceleration times the jump height.

### Lua queries

Call with a dot on `rve.physics`. Brackets mark optional arguments.

A hit contains `object`, world `point`, surface `normal` and `distance`. Supply a nonzero ray direction and nonnegative range. Sweeps use the entire displacement vector. Boxes are axis aligned with full positive size. Capsules are upright with positive radius and nonnegative straight height.

By default queries skip triggers and ignore no objects. Set `include_triggers=true` or `ignore=object`. All except single-hit raycast also accept an array for `ignore` and `layer_mask` (0–4294967295, default all bits). Casts accept nonnegative `skin` (default 0.02).

### Events

Define `on_collision_enter(other, contact)`, `on_collision_exit(other)`, `on_trigger_enter(other)`, `on_trigger_stay(other)` or `on_trigger_exit(other)` as Lua script methods. Enter starts the pair, stay repeats during overlap and exit ends it. Contact contains `point` and `normal` pointing from this collider toward the other. Rust uses the same names on `Script` with `&mut self, ctx: &mut Context<'_>, other: Object` and an extra `contact: CollisionContact` for collision enter. Callbacks return nothing.

Joint methods and `on_joint_break` are described in [Joints](joints.md).

### Rust

Use `Context::physics()` for raycasts, overlaps by shape and sweeps. Other methods taking a context belong to `Object`. The spawn builder's `velocity` sets initial velocity. Short getters and their `get_` aliases are equivalent. `CharacterMove` also reports actual `translation`. `QueryOptions::default()` uses all layers, no triggers and an empty ignored slice. `QueryShape` variants are `Sphere { radius }`, `Box { size }` and `Capsule { radius, height }`. Missing callbacks return `Unavailable`, bad inputs can return `InvalidInput` and host refusal returns `Rejected`. An empty result or `Ok(None)` is a successful miss.

### Lua `object:get_velocity`

`object:get_velocity()`

Read or replace linear velocity in m/s.

No explicit arguments.

Returns `velocity vector`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_velocity`

`object:set_velocity(v)`

Read or replace linear velocity in m/s.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `v` | `table` | required | Finite vector |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:add_impulse`

`object:add_impulse(v)`

Apply an instantaneous impulse or a force to a dynamic body.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `v` | `table` | required | Finite vector |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:add_force`

`object:add_force(v)`

Apply an instantaneous impulse or a force to a dynamic body.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `v` | `table` | required | Finite vector |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:get_collider`

`object:get_collider()`

Shape, full box `size`, radius, height, offset and trigger. Mesh shapes are read-only.

No explicit arguments.

Returns `collider table`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_collider`

`object:set_collider(t)`

Shape, full box `size`, radius, height, offset and trigger. Mesh shapes are read-only.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `t` | `table` | required | Component patch, see Simulation |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:get_rigid_body`

`object:get_rigid_body()`

Read or edit the six body settings.

No explicit arguments.

Returns `body table`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_rigid_body`

`object:set_rigid_body(t)`

Read or edit the six body settings.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `t` | `table` | required | Component patch, see Simulation |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:get_controller`

`object:get_controller()`

Read or edit controller settings.

No explicit arguments.

Returns `controller table`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_controller`

`object:set_controller(t)`

Read or edit controller settings.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `t` | `table` | required | Component patch, see Simulation |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:is_collider_enabled`

`object:is_collider_enabled()`

Read or toggle participation.

No explicit arguments.

Returns `boolean`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_collider_enabled`

`object:set_collider_enabled(bool)`

Read or toggle participation.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `bool` | `boolean` | required | Participation flag |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:get_overlaps`

`object:get_overlaps()`

Array of overlapping objects.

No explicit arguments.

Returns `object array`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:move`

`object:move(displacement)`

Move the controller by a displacement or supply speed for time integration. Returns `grounded` and `collided` flags.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `displacement` | `table` | required | Finite translation in metres |

Returns `table with grounded and collided`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:simple_move`

`object:simple_move(velocity)`

Move the controller by a displacement or supply speed for time integration. Returns `grounded` and `collided` flags.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `velocity` | `table` | required | Finite m/s vector |

Returns `table with grounded and collided`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:is_grounded`

`object:is_grounded()`

Ground flag, vertical speed and whether a jump started. Enable controller gravity and use simple movement for jumping.

No explicit arguments.

Returns `boolean`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:vertical_velocity`

`object:vertical_velocity()`

Ground flag, vertical speed and whether a jump started. Enable controller gravity and use simple movement for jumping.

No explicit arguments.

Returns `number in m/s`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:jump`

`object:jump()`

Ground flag, vertical speed and whether a jump started. Enable controller gravity and use simple movement for jumping.

No explicit arguments.

Returns `boolean`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.raycast`

`rve.physics.raycast(origin, direction, max_distance [, options]) -> hit or nil`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `origin` | `table` | required | Finite world point |
| `direction` | `table` | required | Nonzero finite vector |
| `max_distance` | `number` | required | Nonnegative metres |
| `options` | `table` | empty | Query filters above |

Returns `hit or nil`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.raycast_all`

`rve.physics.raycast_all(origin, direction, max_distance [, options]) -> hit[]`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `origin` | `table` | required | Finite world point |
| `direction` | `table` | required | Nonzero finite vector |
| `max_distance` | `number` | required | Nonnegative metres |
| `options` | `table` | empty | Query filters above |

Returns `hit[]`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.overlap_sphere`

`rve.physics.overlap_sphere(center, radius [, options]) -> object[]`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `radius` | `number` | required | Positive metres |
| `options` | `table` | empty | Query filters above |

Returns `object[]`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.overlap_box`

`rve.physics.overlap_box(center, size [, options]) -> object[]`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `size` | `table` | required | Positive full dimensions |
| `options` | `table` | empty | Query filters above |

Returns `object[]`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.overlap_capsule`

`rve.physics.overlap_capsule(center, radius, height [, options]) -> object[]`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `radius` | `number` | required | Positive metres |
| `height` | `number` | required | Nonnegative straight length |
| `options` | `table` | empty | Query filters above |

Returns `object[]`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.sphere_cast`

`rve.physics.sphere_cast(center, radius, displacement [, options]) -> hit or nil`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `radius` | `number` | required | Positive metres |
| `displacement` | `table` | required | Finite translation in metres |
| `options` | `table` | empty | Query filters above |

Returns `hit or nil`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.box_cast`

`rve.physics.box_cast(center, size, displacement [, options]) -> hit or nil`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `size` | `table` | required | Positive full dimensions |
| `displacement` | `table` | required | Finite translation in metres |
| `options` | `table` | empty | Query filters above |

Returns `hit or nil`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.physics.capsule_cast`

`rve.physics.capsule_cast(center, radius, height, displacement [, options]) -> hit or nil`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `table` | required | Finite world point |
| `radius` | `number` | required | Positive metres |
| `height` | `number` | required | Nonnegative straight length |
| `displacement` | `table` | required | Finite translation in metres |
| `options` | `table` | empty | Query filters above |

Returns `hit or nil`. Invalid arguments or rejected operations can raise a Lua error.

### Rust `SpawnOptions::velocity`

Set the initial velocity of a spawned body.

`SpawnOptions::velocity(mut self, value: [f32; 3]) -> Self`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `value` | `[f32; 3]` | required | Finite initial velocity in m/s |

Returns the updated spawn options. The prefab is created only when passed to `spawn`.

### Rust `Context::physics`

Borrow the query interface for the current scene.

`Context::physics(&self) -> Physics<'_>`

No explicit arguments.

Returns `Physics<'_>`. No fallible operation at this step.

### Rust `Object::get_velocity`

Read the dynamic body’s linear velocity in metres per second.

`Object::get_velocity(&self, ctx: &Context<'_>) -> Result<[f32; 3], PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<[f32; 3], PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_velocity`

Replace the dynamic body’s linear velocity.

`Object::set_velocity(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `velocity` | `[f32; 3]` | required | Finite m/s vector |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::add_impulse`

Apply a single impulse to a dynamic body.

`Object::add_impulse(&self, ctx: &mut Context<'_>, impulse: [f32; 3]) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `impulse` | `[f32; 3]` | required | Finite impulse vector |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::add_force`

Apply a force to a dynamic body during this update.

`Object::add_force(&self, ctx: &mut Context<'_>, force: [f32; 3]) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `force` | `[f32; 3]` | required | Finite force vector |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::move_character`

Sweep the controller by a displacement and report the actual translation.

`Object::move_character(&self, ctx: &mut Context<'_>, displacement: [f32; 3]) -> Result<CharacterMove, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `displacement` | `[f32; 3]` | required | Finite translation in metres |

Returns `Result<CharacterMove, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::is_grounded`

Check whether the controller has ground support.

`Object::is_grounded(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<bool, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_collider_enabled`

Toggle collider participation.

`Object::set_collider_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `enabled` | `bool` | required | Participation flag |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::is_collider_enabled`

Check whether the collider participates in simulation.

`Object::is_collider_enabled(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<bool, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::raycast`

Return the nearest hit, excluding triggers. A miss returns an empty option.

`Physics::raycast(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `origin` | `[f32; 3]` | required | Finite world point |
| `direction` | `[f32; 3]` | required | Nonzero finite vector |
| `max_distance` | `f32` | required | Nonnegative metres |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::raycast_with_options`

Find the nearest hit with explicit trigger and exclusion settings.

`Physics::raycast_with_options(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, include_triggers: bool, ignore: Option<Object>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `origin` | `[f32; 3]` | required | Finite world point |
| `direction` | `[f32; 3]` | required | Nonzero finite vector |
| `max_distance` | `f32` | required | Nonnegative metres |
| `include_triggers` | `bool` | required | Whether triggers count |
| `ignore` | `Option<Object>` | required | Object to exclude or None |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::collider`

Read the object’s collider settings.

`Object::collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<Collider, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::get_collider`

Read the object’s collider settings.

`Object::get_collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<Collider, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_collider`

Replace the collider settings.

`Object::set_collider(&self, ctx: &mut Context<'_>, collider: Collider) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `collider` | `Collider` | required | Valid collider settings |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::rigid_body`

Read the rigid body settings.

`Object::rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<RigidBody, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::get_rigid_body`

Read the rigid body settings.

`Object::get_rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<RigidBody, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_rigid_body`

Replace the rigid body settings.

`Object::set_rigid_body(&self, ctx: &mut Context<'_>, body: RigidBody) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `body` | `RigidBody` | required | Valid rigid body settings |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::controller`

Read the character controller settings.

`Object::controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<CharacterController, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::get_controller`

Read the character controller settings.

`Object::get_controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<CharacterController, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_controller`

Replace the character controller settings.

`Object::set_controller(&self, ctx: &mut Context<'_>, controller: CharacterController) -> Result<(), PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `controller` | `CharacterController` | required | Valid character settings |

Returns `Result<(), PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::simple_move`

Integrate horizontal speed and controller gravity during an update. The Y input is ignored.

`Object::simple_move(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<CharacterMove, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `velocity` | `[f32; 3]` | required | Finite m/s vector |

Returns `Result<CharacterMove, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::jump`

Launch a grounded controller with gravity enabled. An airborne controller returns false.

`Object::jump(&self, ctx: &mut Context<'_>) -> Result<bool, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |

Returns `Result<bool, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::vertical_velocity`

Read the controller’s vertical speed in metres per second.

`Object::vertical_velocity(&self, ctx: &Context<'_>) -> Result<f32, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<f32, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::overlaps`

Read the objects in active trigger pairs.

`Object::overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::get_overlaps`

Read the objects in active trigger pairs.

`Object::get_overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::overlap`

Collect objects intersecting the search volume. A miss gives an empty list.

`Physics::overlap(&self, shape: QueryShape, center: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `shape` | `QueryShape` | required | Sphere, box or upright capsule |
| `center` | `[f32; 3]` | required | Finite world point |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::overlap_sphere`

Collect objects intersecting the search volume. A miss gives an empty list.

`Physics::overlap_sphere(&self, center: [f32; 3], radius: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `radius` | `f32` | required | Positive metres |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::overlap_box`

Collect objects intersecting the search volume. A miss gives an empty list.

`Physics::overlap_box(&self, center: [f32; 3], size: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `size` | `[f32; 3]` | required | Positive full dimensions |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::overlap_capsule`

Collect objects intersecting the search volume. A miss gives an empty list.

`Physics::overlap_capsule(&self, center: [f32; 3], radius: f32, height: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `radius` | `f32` | required | Positive metres |
| `height` | `f32` | required | Nonnegative straight length |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Vec<Object>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::raycast_all`

Collect matching hits along a ray. A miss gives an empty list.

`Physics::raycast_all(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, options: QueryOptions<'_>) -> Result<Vec<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `origin` | `[f32; 3]` | required | Finite world point |
| `direction` | `[f32; 3]` | required | Nonzero finite vector |
| `max_distance` | `f32` | required | Nonnegative metres |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Vec<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::shape_cast`

Sweep the shape along the displacement. A clear path returns an empty option.

`Physics::shape_cast(&self, shape: QueryShape, center: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `shape` | `QueryShape` | required | Sphere, box or upright capsule |
| `center` | `[f32; 3]` | required | Finite world point |
| `displacement` | `[f32; 3]` | required | Finite translation in metres |
| `skin` | `f32` | required | Nonnegative clearance |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::sphere_cast`

Sweep the shape along the displacement. A clear path returns an empty option.

`Physics::sphere_cast(&self, center: [f32; 3], radius: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `radius` | `f32` | required | Positive metres |
| `displacement` | `[f32; 3]` | required | Finite translation in metres |
| `skin` | `f32` | required | Nonnegative clearance |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::box_cast`

Sweep the shape along the displacement. A clear path returns an empty option.

`Physics::box_cast(&self, center: [f32; 3], size: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `size` | `[f32; 3]` | required | Positive full dimensions |
| `displacement` | `[f32; 3]` | required | Finite translation in metres |
| `skin` | `f32` | required | Nonnegative clearance |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Physics::capsule_cast`

Sweep the shape along the displacement. A clear path returns an empty option.

`Physics::capsule_cast(&self, center: [f32; 3], radius: f32, height: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `center` | `[f32; 3]` | required | Finite world point |
| `radius` | `f32` | required | Positive metres |
| `height` | `f32` | required | Nonnegative straight length |
| `displacement` | `[f32; 3]` | required | Finite translation in metres |
| `skin` | `f32` | required | Nonnegative clearance |
| `options` | `QueryOptions<'_>` | required | Query filters above |

Returns `Result<Option<PhysicsRaycastHit>, PhysicsError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Lua `script:on_collision_enter`

`script:on_collision_enter(other, contact)`

Contact began.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `other` | `object` | required | Other object in pair |
| `contact` | `table` | required | World point and normal |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Rust `Script::on_collision_enter`

`Script::on_collision_enter(&mut self, ctx: &mut Context<'_>, other: Object, contact: CollisionContact)`

Contact began.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `other` | `Object` | required | Other object in pair |
| `contact` | `CollisionContact` | required | World point and normal |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Lua `script:on_collision_exit`

`script:on_collision_exit(other)`

Contact ended.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `other` | `object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Rust `Script::on_collision_exit`

`Script::on_collision_exit(&mut self, ctx: &mut Context<'_>, other: Object)`

Contact ended.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `other` | `Object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Lua `script:on_trigger_enter`

`script:on_trigger_enter(other)`

A trigger pair began.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `other` | `object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Rust `Script::on_trigger_enter`

`Script::on_trigger_enter(&mut self, ctx: &mut Context<'_>, other: Object)`

A trigger pair began.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `other` | `Object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Lua `script:on_trigger_stay`

`script:on_trigger_stay(other)`

Runs once per update for an active pair, including its first update.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `other` | `object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Rust `Script::on_trigger_stay`

`Script::on_trigger_stay(&mut self, ctx: &mut Context<'_>, other: Object)`

Runs once per update for an active pair, including its first update.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `other` | `Object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Lua `script:on_trigger_exit`

`script:on_trigger_exit(other)`

The trigger pair ended.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `other` | `object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

### Rust `Script::on_trigger_exit`

`Script::on_trigger_exit(&mut self, ctx: &mut Context<'_>, other: Object)`

The trigger pair ended.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `other` | `Object` | required | Other object in pair |

Returns no value. The engine supplies the arguments. No acknowledgement is required.

## Examples

Save one Lua example in `Assets/scripts/play.lua`, declare `[[assets]]` with `path = "/scripts/play.lua"` and add `[[objects.lite_scripts]]` with that path to the indicated object. Alternatively put the corresponding Rust file in `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with the exported `name`. These examples use the [sample scene](simulation.md).

### Launch the ball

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

### Stop before a wall

Attach to `player`. Sweep ahead without hitting the player itself. Continue supplying zero speed when blocked so gravity still runs.

```lua
local Walk = {}
function Walk:on_update()
  local p = rve.find("player")
  local hit = rve.physics.sphere_cast(p:get_world_position(), 0.3,
    {x=0,y=0,z=0.6}, {ignore=p})
  p:simple_move({x=0,y=0,z=hit and 0 or 2})
end
function Walk:on_trigger_enter(other)
  rve.find("player"):jump()
end
return Walk
```

```rust
use rve_sdk::{Context, Params, Script, Object, QueryOptions};
struct Walk;
impl Script for Walk {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let p = ctx.object();
        let Some(center) = p.world_position(ctx) else { return };
        let ignore = [p];
        let opts = QueryOptions { ignore: &ignore, ..Default::default() };
        let Ok(hit) = ctx.physics().sphere_cast(center, 0.3, [0.0, 0.0, 0.6], 0.02, opts)
            else { return };
        let speed = if hit.is_some() { 0.0 } else { 2.0 };
        let _ = p.simple_move(ctx, [0.0, 0.0, speed]);
    }
    fn on_trigger_enter(&mut self, ctx: &mut Context<'_>, _: Object) {
        let _ = ctx.object().jump(ctx);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Walk))
}
rve_sdk::export_scripts! { "Walk" => create, }
```

### Inspect a spawn point

Attach to the player. The checks use three alternative footprints, then compare the nearest ray against the path a moving box or capsule would actually occupy. The filtered checks exclude the player. The Rust example also checks an unfiltered ray. A ray can clear an edge that a wider shape hits. The query budget is 16384 candidates, with up to 32 iterations for a shape cast.

```lua
local Inspect = {}
function Inspect:on_start()
  local p = rve.find("player")
  local q = rve.physics
  local c, size = {x=2,y=2,z=0}, {x=1,y=1,z=1}
  local d, opts = {x=0,y=0,z=3}, {ignore=p,layer_mask=1}
  local spheres = q.overlap_sphere(c,0.5,opts)
  local boxes = q.overlap_box(c,size,opts)
  local capsules = q.overlap_capsule(c,0.3,1,opts)
  local ray = q.raycast(c,d,3,{ignore=p})
  local hits = q.raycast_all(c,d,3,opts)
  local box = q.box_cast(c,size,d,opts)
  local capsule = q.capsule_cast(c,0.3,1,d,opts)
  self.clear = #spheres + #boxes + #capsules + #hits == 0
    and not ray and not box and not capsule
end
return Inspect
```

```rust
use rve_sdk::{Context, Params, Script, QueryOptions};
struct Inspect;
impl Script for Inspect {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let p = ctx.object();
        let c = [2.0, 2.0, 0.0];
        let d = [0.0, 0.0, 3.0];
        let ignore = [p];
        let opts = QueryOptions { ignore: &ignore, layer_mask: 1, ..Default::default() };
        let q = ctx.physics();
        let shape = rve_sdk::QueryShape::Sphere { radius: 0.5 };
        let clear = q.overlap(shape, c, opts).is_ok_and(|v| v.is_empty())
            && matches!(q.shape_cast(shape, c, d, 0.02, opts), Ok(None))
            && matches!(q.raycast(c, d, 3.0), Ok(None))
            && q.overlap_sphere(c, 0.5, opts).is_ok_and(|v| v.is_empty())
            && q.overlap_box(c, [1.0; 3], opts).is_ok_and(|v| v.is_empty())
            && q.overlap_capsule(c, 0.3, 1.0, opts).is_ok_and(|v| v.is_empty())
            && matches!(q.raycast_with_options(c, d, 3.0, false, Some(p)), Ok(None))
            && q.raycast_all(c, d, 3.0, opts).is_ok_and(|v| v.is_empty())
            && matches!(q.box_cast(c, [1.0; 3], d, 0.02, opts), Ok(None))
            && matches!(q.capsule_cast(c, 0.3, 1.0, d, 0.02, opts), Ok(None));
        ctx.log_info(format!("Spawn path clear: {clear}"));
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Inspect))
}
rve_sdk::export_scripts! { "Inspect" => create, }
```

### Tune the ball and track impacts

Attach to the dynamic ball. On the first impact, stop applying the sideways force. The collider and body setters preserve the other settings by reading them first.

```lua
local Ball = {}
function Ball:on_start()
  local b = rve.find("ball")
  local c, body = b:get_collider(), b:get_rigid_body()
  c.radius, body.mass = 0.4, 2
  b:set_collider(c)
  b:set_rigid_body(body)
  if not b:is_collider_enabled() then b:set_collider_enabled(true) end
  b:set_velocity({x=0,y=0,z=0})
end
function Ball:on_fixed_update()
  local b = rve.find("ball")
  if not self.hit and b:get_velocity().x < 2 then
    b:add_force({x=1,y=0,z=0})
  end
end
function Ball:on_collision_enter(other, contact)
  self.hit = contact.point
end
return Ball
```

```rust
use rve_sdk::{CollisionContact, Context, Object, Params, Script};
struct Ball(bool);
impl Script for Ball {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let b = ctx.object();
        if let (Ok(mut c), Ok(mut body)) = (b.collider(ctx), b.rigid_body(ctx)) {
            c.radius = 0.4;
            body.mass = 2.0;
            let _ = b.set_collider(ctx, c);
            let _ = b.set_rigid_body(ctx, body);
            if b.is_collider_enabled(ctx) == Ok(false) {
                let _ = b.set_collider_enabled(ctx, true);
            }
            let _ = b.set_velocity(ctx, [0.0; 3]);
        }
    }
    fn on_fixed_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let b = ctx.object();
        if !self.0 && b.get_velocity(ctx).is_ok_and(|v| v[0] < 2.0) {
            let _ = b.add_force(ctx, [1.0, 0.0, 0.0]);
        }
    }
    fn on_collision_enter(&mut self, _: &mut Context<'_>, _: Object, _: CollisionContact) {
        self.0 = true;
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Ball(false))) }
rve_sdk::export_scripts! { "Ball" => create, }
```

### Configure a controller and inspect trigger pairs

Attach to the player instead of Walk. The initial movement uses an explicit displacement. Subsequent updates use gravity and horizontal velocity. The character jumps when grounded inside a trigger. To test this, move the sensor from the [simulation example](simulation.md#examples) onto the player's path.

```lua
local Hop = {}
function Hop:on_start()
  local p = rve.find("player")
  local controller = p:get_controller()
  controller.use_gravity = true
  p:set_controller(controller)
end
function Hop:on_fixed_update()
  local p = rve.find("player")
  if not self.started then
    p:move({x=0,y=0,z=0.05})
    self.started = true
    return
  end
  if p:is_grounded() and p:vertical_velocity() <= 0 and #p:get_overlaps() > 0 then
    p:jump()
  end
  p:simple_move({x=0,y=0,z=1})
end
return Hop
```

```rust
use rve_sdk::{Context, Params, Script};
struct Hop(bool);
impl Script for Hop {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let p = ctx.object();
        if let Ok(mut c) = p.get_controller(ctx) {
            c.use_gravity = true;
            let _ = p.set_controller(ctx, c);
        }
    }
    fn on_fixed_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let p = ctx.object();
        if p.controller(ctx).is_err() { return; }
        if !self.0 {
            let _ = p.move_character(ctx, [0.0, 0.0, 0.05]);
            self.0 = true;
            return;
        }
        if p.is_grounded(ctx) == Ok(true)
            && p.vertical_velocity(ctx).is_ok_and(|y| y <= 0.0)
            && p.overlaps(ctx).is_ok_and(|v| !v.is_empty()) {
            let _ = p.jump(ctx);
        }
        let _ = p.simple_move(ctx, [0.0, 0.0, 1.0]);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Hop(false))) }
rve_sdk::export_scripts! { "Hop" => create, }
```

### Track occupancy and spawn a ball

Attach to the sensor in [Simulation](simulation.md). Declare a prefab at `/ball.rveprefab` with a dynamic root for the Rust launch. The callbacks track the most recent pair in a single-visitor scene.

```lua
local Sensor = {}
function Sensor:on_trigger_stay(other)
  self.inside = true
end
function Sensor:on_trigger_exit(other)
  self.inside = false
end
function Sensor:on_collision_exit(other)
  self.touching = false
end
return Sensor
```

```rust
use rve_sdk::{Context, Object, Params, Script, SpawnOptions};
struct Sensor(bool);
impl Script for Sensor {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let sensor = ctx.object();
        if sensor.get_collider(ctx).is_err() { return; }
        self.0 = sensor.get_overlaps(ctx).is_ok_and(|v| !v.is_empty());
        let opts = SpawnOptions::default().velocity([1.0, 0.0, 0.0]);
        if let Some(ball) = ctx.spawn("/ball.rveprefab", &opts) {
            let _ = ball.get_rigid_body(ctx);

        }
    }
    fn on_trigger_stay(&mut self, _: &mut Context<'_>, _: Object) { self.0 = true; }
    fn on_trigger_exit(&mut self, _: &mut Context<'_>, _: Object) { self.0 = false; }
    fn on_collision_exit(&mut self, _: &mut Context<'_>, _: Object) { self.0 = false; }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Sensor(false))) }
rve_sdk::export_scripts! { "Sensor" => create, }
```

### Leave a crack at the impact point

Cast a ray from the striking object along its local −Z and put a [decal](../scenes/components.md#decal) on the first surface of the floor layer. Give that layer a name in `project.rveproject`.

```toml
[layers]
names = ["Default", "UI", "Floor"]
```

Set `layer = 2` on every object that should crack, including walls and terrain. The object needs both a visible surface and a collider. Leave characters and debris on other layers. Bit 2 of a mask has the value 4. The script uses it to find the surface and the decal uses it to skip everything else inside the box.

Save the mark as `Assets/prefabs/crack.rveprefab`. The material needs a base color texture with a transparent background.

```toml
[[assets]]
path = "/materials/crack.rvemat"

[[objects]]
id = "crack"
[objects.decal]
size = [1.0, 1.0, 0.2]
material = "/materials/crack.rvemat"
layer_mask = 4
```

Declare the prefab in the scene. When a new mark exceeds `max_instances`, the oldest one is removed. Twelve marks leave room for four other decals on the same floor.

```toml
[[assets]]
path = "/prefabs/crack.rveprefab"
max_instances = 12
```

Attach the script to an object aimed at the surface, for example an empty child of a camera or weapon. It strikes twice a second. Replace the timer with your attack event. `raycast_all` sorts hits by distance and accepts a layer mask, unlike the single `raycast`. `look_rotation` points local +Z along the normal, so the decal projects into the surface. The top of the image follows the striker's local +Y. Pass another direction along the surface to turn the crack with the swing. In Lua, math functions return userdata, while queries and spawn options take plain tables, hence the two helpers.

```lua
local Strike = {}
local FLOOR = 4
local function vec(v) return rve.vec3(v.x, v.y, v.z) end
local function xyz(v) return {x=v.x, y=v.y, z=v.z} end

function Strike:on_start()
  self.wait = 0
end
function Strike:on_update(dt)
  self.wait = self.wait - dt
  if self.wait > 0 then return end
  self.wait = 0.5
  local striker = rve.find(self.object.id)
  local turn = rve.quat(vec(striker:get_world_rotation()))
  local hit = rve.physics.raycast_all(striker:get_world_position(),
    xyz(turn * rve.vec3(0,0,-1)), 3, {layer_mask=FLOOR})[1]
  if not hit then return end
  local facing = rve.look_rotation(vec(hit.normal), turn * rve.vec3(0,1,0))
  local crack = rve.spawn("/prefabs/crack.rveprefab",
    {position=hit.point, rotation=xyz(rve.quat_to_euler(facing))})
  crack:destroy(8)
end
return Strike
```

```rust
use rve_sdk::{Context, Params, Quat, QueryOptions, Script, SpawnOptions, Vec3};
const FLOOR: u32 = 4;
fn vec([x, y, z]: [f32; 3]) -> Vec3 { Vec3::new(x, y, z) }
fn array(v: Vec3) -> [f32; 3] { [v.x, v.y, v.z] }
struct Strike(f32);
impl Script for Strike {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        self.0 -= dt;
        if self.0 > 0.0 { return; }
        self.0 = 0.5;
        let striker = ctx.object();
        let (Some(origin), Some(angles)) =
            (striker.world_position(ctx), striker.world_rotation(ctx)) else { return };
        let turn = Quat::from_euler(vec(angles));
        let aim = turn.rotate_vec3(Vec3::new(0.0, 0.0, -1.0));
        let opts = QueryOptions { layer_mask: FLOOR, ..Default::default() };
        let Ok(hits) = ctx.physics().raycast_all(origin, array(aim), 3.0, opts)
            else { return };
        let Some(hit) = hits.first() else { return };
        let facing = Quat::look_rotation(vec(hit.normal), turn.rotate_vec3(Vec3::Y));
        let opts = SpawnOptions::new()
            .position(hit.point)
            .rotation_deg(array(facing.to_euler()));
        if let Some(crack) = ctx.spawn("/prefabs/crack.rveprefab", &opts) {
            crack.destroy(ctx, 8.0);
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Strike(0.0))) }
rve_sdk::export_scripts! { "Strike" => create, }
```

To mark a surface from `on_collision_enter` on the striking body, use `contact.point` and the reversed `contact.normal`, because that normal points from the body into the surface. Check the layer of `other` first.

## Pitfalls

A jump needs gravity and a grounded controller. A query miss is a valid result. Handle rejected queries separately before treating a path as clear.

## See also

[Lua reference](../scripting/lua/README.md) · [Rust reference](../scripting/rust/README.md)
