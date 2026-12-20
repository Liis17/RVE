# Movement, queries and contacts

Use an overlap to find nearby objects, a cast to test a path, or callbacks to react when two objects start or stop touching.

## Reference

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

```text
raycast(origin, direction, max_distance [, options]) -> hit or nil
raycast_all(origin, direction, max_distance [, options]) -> hit[]
overlap_sphere(center, radius [, options]) -> object[]
overlap_box(center, size [, options]) -> object[]
overlap_capsule(center, radius, height [, options]) -> object[]
sphere_cast(center, radius, displacement [, options]) -> hit or nil
box_cast(center, size, displacement [, options]) -> hit or nil
capsule_cast(center, radius, height, displacement [, options]) -> hit or nil
```

A hit contains `object`, world `point`, surface `normal` and `distance`. Supply a nonzero ray direction and nonnegative range. Sweeps use the entire displacement vector. Boxes are axis aligned with full positive size. Capsules are upright with positive radius and nonnegative straight height.

By default queries skip triggers and ignore no objects. Set `include_triggers=true` or `ignore=object`. All except single-hit raycast also accept an array for `ignore` and `layer_mask` (0–4294967295, default all bits). Casts accept nonnegative `skin` (default 0.02).

### Events

Define `on_collision_enter(other, contact)`, `on_collision_exit(other)`, `on_trigger_enter(other)`, `on_trigger_stay(other)` or `on_trigger_exit(other)` as Lua script methods. Enter starts the pair, stay repeats during overlap and exit ends it. Contact contains `point` and `normal` pointing from this collider toward the other. Rust uses the same names on `Script` with `&mut self, ctx: &mut Context<'_>, other: Object` and an extra `contact: CollisionContact` for collision enter. Callbacks return nothing.

### Rust

Use `Context::physics()` for raycasts, overlaps by shape and sweeps. Other methods taking a context belong to `Object`. The spawn builder's `velocity` sets initial velocity. Short getters and their `get_` aliases are equivalent. `CharacterMove` also reports actual `translation`. `QueryOptions::default()` uses all layers, no triggers and an empty ignored slice. `QueryShape` variants are `Sphere { radius }`, `Box { size }` and `Capsule { radius, height }`. Missing callbacks return `Unavailable`, bad inputs can return `InvalidInput` and host refusal returns `Rejected`. An empty result or `Ok(None)` is a successful miss.

```text
velocity(mut self, value: [f32; 3]) -> Self
physics(&self) -> Physics<'_>
get_velocity(&self, ctx: &Context<'_>) -> Result<[f32; 3], PhysicsError>
set_velocity(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<(), PhysicsError>
add_impulse(&self, ctx: &mut Context<'_>, impulse: [f32; 3]) -> Result<(), PhysicsError>
add_force(&self, ctx: &mut Context<'_>, force: [f32; 3]) -> Result<(), PhysicsError>
move_character(&self, ctx: &mut Context<'_>, displacement: [f32; 3]) -> Result<CharacterMove, PhysicsError>
is_grounded(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>
set_collider_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> Result<(), PhysicsError>
is_collider_enabled(&self, ctx: &Context<'_>) -> Result<bool, PhysicsError>
raycast(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
raycast_with_options(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, include_triggers: bool, ignore: Option<Object>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>
get_collider(&self, ctx: &Context<'_>) -> Result<Collider, PhysicsError>
set_collider(&self, ctx: &mut Context<'_>, collider: Collider) -> Result<(), PhysicsError>
rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>
get_rigid_body(&self, ctx: &Context<'_>) -> Result<RigidBody, PhysicsError>
set_rigid_body(&self, ctx: &mut Context<'_>, body: RigidBody) -> Result<(), PhysicsError>
controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>
get_controller(&self, ctx: &Context<'_>) -> Result<CharacterController, PhysicsError>
set_controller(&self, ctx: &mut Context<'_>, controller: CharacterController) -> Result<(), PhysicsError>
simple_move(&self, ctx: &mut Context<'_>, velocity: [f32; 3]) -> Result<CharacterMove, PhysicsError>
jump(&self, ctx: &mut Context<'_>) -> Result<bool, PhysicsError>
vertical_velocity(&self, ctx: &Context<'_>) -> Result<f32, PhysicsError>
overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>
get_overlaps(&self, ctx: &Context<'_>) -> Result<Vec<Object>, PhysicsError>
overlap(&self, shape: QueryShape, center: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>
overlap_sphere(&self, center: [f32; 3], radius: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>
overlap_box(&self, center: [f32; 3], size: [f32; 3], options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>
overlap_capsule(&self, center: [f32; 3], radius: f32, height: f32, options: QueryOptions<'_>) -> Result<Vec<Object>, PhysicsError>
raycast_all(&self, origin: [f32; 3], direction: [f32; 3], max_distance: f32, options: QueryOptions<'_>) -> Result<Vec<PhysicsRaycastHit>, PhysicsError>
shape_cast(&self, shape: QueryShape, center: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
sphere_cast(&self, center: [f32; 3], radius: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
box_cast(&self, center: [f32; 3], size: [f32; 3], displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
capsule_cast(&self, center: [f32; 3], radius: f32, height: f32, displacement: [f32; 3], skin: f32, options: QueryOptions<'_>) -> Result<Option<PhysicsRaycastHit>, PhysicsError>
```

## Examples

Save either Lua example in `Assets/scripts/play.lua`, declare `[[assets]]` with `path = "/scripts/play.lua"` and add `[[objects.lite_scripts]]` with that path to the indicated object. Alternatively put the corresponding Rust file in `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with the exported `name`. These examples use the [sample scene](simulation.md).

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

Attach to the player. The checks use three alternative footprints, then compare the nearest ray against the path a moving box or capsule would actually occupy. Exclude the player. A ray can clear an edge that a wider shape hits. The query budget is 16384 candidates, with up to 32 iterations for a shape cast.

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
        let clear = q.overlap_sphere(c, 0.5, opts).is_ok_and(|v| v.is_empty())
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
        if !self.0 {
            let _ = p.move_character(ctx, [0.0, 0.0, 0.05]);
            self.0 = true;
            return;
        }
        if p.is_grounded(ctx) == Ok(true)
            && p.vertical_velocity(ctx).is_ok_and(|y| y <= 0.0)
            && p.get_overlaps(ctx).is_ok_and(|v| !v.is_empty()) {
            let _ = p.jump(ctx);
        }
        let _ = p.simple_move(ctx, [0.0, 0.0, 1.0]);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Hop(false))) }
rve_sdk::export_scripts! { "Hop" => create, }
```

## See also

[Lua reference](../scripting/lua/README.md) · [Rust reference](../scripting/rust/README.md)
