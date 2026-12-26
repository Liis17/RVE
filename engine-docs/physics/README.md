# Physics

Start with a collider on the floor and a dynamic body above it. Use a character controller for a player that must climb steps.

## Concepts

A collider defines geometry. A rigid body determines how the simulation moves it. A character controller supplies a capsule for scripted movement or a [native player or NPC](../scenes/characters.md).

## Reference

- [Simulation and components](simulation.md) covers timing, layers, shapes, bodies, controllers and physical materials.
- [Movement, queries and contacts](scripting.md) covers Lua and Rust scripts, filters and event callbacks.
- [Joints](joints.md) covers hinges, ball sockets, springs, distance limits, motors and breaking.
- [Terrain collision](terrain-collision.md) covers chunk bodies, limits, materials, seams and query ownership.

## Examples

Save either scene as `Assets/scenes/test.rvescene`. The first uses default collider and controller dimensions.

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

For a bouncing ball create both [physical materials](simulation.md#examples) first and use default gravity.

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

## Pitfalls

Keep dynamic bodies at the scene root. Give each one a collider.

## See also

[Lua scripts](../scripting/lua/README.md) · [Rust scripts](../scripting/rust/README.md)
