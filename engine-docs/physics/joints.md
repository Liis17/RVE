# Joints

A joint ties a dynamic body to another body or to a fixed point of the world. Use it for doors, ropes, chains, springs and parts that break off.

## Concepts

The object with the `joint` component is the **owner**. `connected` names the second object. Without it the joint is anchored to the world. One object owns at most one joint, but any number of joints can connect to the same object, so a chain gives each link a joint to the previous one.

Both participants need a collider, and at least one of them must be a dynamic body. The other can be static, kinematic or dynamic. Character controllers cannot participate.

Each joint has two anchors. `anchor` is a point of the owner. `connected_anchor` is a point of the second object, or a world position when there is none. Omit it to use the place where the owner's anchor is when the joint is created. The starting relative rotation becomes the zero angle of a hinge and the pose kept by a fixed joint.

Connected bodies do not collide with each other unless `collide_connected` is true. Contacts and trigger events of that pair are both off. Collisions with everything else stay on.

Joined bodies sleep and wake together. A hinge with a running motor or a joint to a moving kinematic body keeps them awake.

## Reference

### Joint component

Write the settings under `[objects.joint]` of the owner. All fields are optional. Numbers must be finite. Fields of other kinds are checked and kept but have no effect.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | fixed | fixed, ball_socket, hinge, distance or spring |
| `connected` | string | absent | ID of the second object. Absent anchors the joint to the world. The object itself is not allowed |
| `anchor` | number[3] | [0,0,0] | Point in the owner's local space. The object's scale applies |
| `connected_anchor` | number[3] | absent | Point in the second object's local space, or a world position without one. Absent uses the owner's anchor at creation |
| `axis` | number[3] | [0,1,0] | Hinge axis in the owner's local space. Must not be zero |
| `limits_deg` | number[2] | absent | Hinge angle range, −180 ≤ min ≤ max ≤ 180. Absent rotates freely |
| `motor_speed_deg` | number | 0 | Target hinge speed in degrees per second. The sign selects the direction around `axis` |
| `motor_max_torque` | number | 0 | Largest motor torque in N·m. Zero turns the motor off |
| `min_distance` | number | 0 | Smallest anchor distance in metres, 0 ≤ min ≤ max |
| `max_distance` | number | 1 | Largest anchor distance in metres |
| `rest_length` | number | 1 | Nonnegative spring length in metres |
| `stiffness` | number | 100 | Nonnegative spring stiffness in N/m |
| `damping` | number | 1 | Nonnegative spring damping in N·s/m |
| `collide_connected` | boolean | false | Let the two bodies collide |
| `break_force` | number | absent | Positive reaction force in newtons that breaks the joint. Absent never breaks |
| `break_torque` | number | absent | Positive reaction torque in N·m that breaks the joint. Absent never breaks |

Unknown fields, a missing `connected` object, a participant without a collider or a pair without a dynamic body fail scene validation.

Distances and spring lengths are world metres and ignore object scale.

### Joint kinds

| Kind | What it keeps | Used fields |
|---|---|---|
| `fixed` | Relative position and rotation | anchors |
| `ball_socket` | Anchors together, rotation free | anchors |
| `hinge` | Anchors together, rotation only around `axis` | anchors, `axis`, `limits_deg`, `motor_speed_deg`, `motor_max_torque` |
| `distance` | Anchor distance between `min_distance` and `max_distance`. Equal values make a rigid rod | anchors, distances |
| `spring` | Pulls the anchors to `rest_length` | anchors, `rest_length`, `stiffness`, `damping` |

### Breaking

After each simulation step the reaction of the joint is compared with `break_force` and `break_torque`. Exceeding either one removes the joint and the component. Both objects then receive `on_joint_break` once at the start of a script update. The joint is not created again until a script sets a new one.

### Activation, scenes and networking

Deactivating a participant suspends the joint. Activating it again restores the joint with the original anchors and zero angle. Destroying the owner removes the joint. Destroying the connected object also removes the component from the owner. A scene switch keeps the joint when both of its objects use `keep_on_load`. If a kept object is joined to one that is not kept, the switch fails with an error, so remove the joint first.

In a prefab `connected` must name an object of the same prefab. Each copy connects its own objects. An override of the instance can name an object of the containing scene. See [prefab overrides](../scenes/prefabs.md).

A network client does not create joints whose owner or connected object has a [network transform](../networking/replication.md). The server simulates them and the client receives the poses. `on_joint_break` for such a joint runs only on the server.

### Lua `object:get_joint`

`object:get_joint()`

No explicit arguments.

Returns a table with the fields above, or nil when the object has no joint. `connected` is an object table instead of an ID. Vectors have `x`, `y` and `z`. `limits_deg` is a list of two numbers. Absent optional fields are nil. The result includes changes made earlier in the same callback.

### Lua `object:set_joint`

`object:set_joint(joint)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `joint` | table | required | Same fields as returned by `get_joint`. Omitted fields take the defaults of the component, not the current values |

Creates the joint or replaces the current one. `connected` accepts an object table or nil for the world. Returns true, or false when either object no longer exists. An unknown field, an invalid number or a pair that breaks the rules above raises an error. Changing only limits, motor, distances, spring settings, `collide_connected` or break limits keeps the zero angle. Changing the kind, participants, anchors or axis creates the joint again from the current poses.

The owner or the connected object can be an object spawned earlier in the same callback. The joint is then created together with the spawned objects. If one of them could not be spawned, the joint is dropped with a warning in the console. If physics rejects the spawned object, it is removed again and the owner gets back the joint it had before, unless a script changed the joint in the meantime.

### Lua `object:remove_joint`

`object:remove_joint()`

No explicit arguments.

Removes the joint owned by this object without calling `on_joint_break`. For an object spawned in the same callback this also removes the joint that comes from its prefab. Returns true, also when there was no joint, or false when the object no longer exists.

### Lua `script:on_joint_break`

`script:on_joint_break(other, force, torque)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `other` | object or nil | required | The other participant, nil for a joint to the world |
| `force` | number | required | Reaction force in newtons |
| `torque` | number | required | Reaction torque in N·m |

Runs on both participants. The joint is already removed. Return values are ignored.

### Rust

`Object::joint`, `Object::get_joint`, `Object::set_joint` and `Object::remove_joint` provide the same operations. `Joint::new(kind, connected)` fills the defaults. `Script::on_joint_break` receives a `JointBreak`. See the [Rust reference](../scripting/rust/physics.md#joint).

## Examples

### Hang a weight in a scene

Save as `Assets/scenes/pendulum.rvescene` and register it in the project. The weight swings around a world point two metres above and one metre to the left.

```toml
[[objects]]
id = "camera"
[objects.transform]
position = [0.0, 2.0, 8.0]
[objects.camera]
active = true

[[objects]]
id = "weight"
[objects.transform]
position = [1.0, 2.0, 0.0]
[objects.collider]
shape = "sphere"
radius = 0.25
[objects.rigid_body]
[objects.joint]
kind = "ball_socket"
anchor = [-1.0, 2.0, 0.0]
```

### Build a motorized door and a shelf that breaks

Save as `Assets/scenes/door.rvescene`. The motor swings the door to its 100 degree limit. The shelf carries its own weight of about 20 N and breaks when the crate lands on it. The next example handles the break, so save its script first.

```toml
[[assets]]
path = "/scripts/breakable.lua"

[[objects]]
id = "camera"
[objects.transform]
position = [2.0, 2.0, 10.0]
[objects.camera]
active = true

[[objects]]
id = "post"
[objects.transform]
position = [0.0, 1.0, 0.0]
[objects.collider]
half_extents = [0.1, 1.0, 0.1]

[[objects]]
id = "door"
[objects.transform]
position = [0.6, 1.05, 0.0]
[objects.collider]
half_extents = [0.5, 0.95, 0.05]
[objects.rigid_body]
mass = 5.0
[objects.joint]
kind = "hinge"
connected = "post"
anchor = [-0.5, 0.0, 0.0]
axis = [0.0, 1.0, 0.0]
limits_deg = [0.0, 100.0]
motor_speed_deg = 30.0
motor_max_torque = 4.0

[[objects]]
id = "shelf"
[objects.transform]
position = [4.0, 2.0, 0.0]
[objects.collider]
half_extents = [1.0, 0.1, 0.5]
[objects.rigid_body]
mass = 2.0
[objects.joint]
break_force = 80.0
[[objects.lite_scripts]]
path = "/scripts/breakable.lua"

[[objects]]
id = "crate"
[objects.transform]
position = [4.0, 5.0, 0.0]
[objects.collider]
[objects.rigid_body]
mass = 10.0
```

### React to a break in Lua

Save as `Assets/scripts/breakable.lua`.

```lua
local Breakable = {}

function Breakable:on_joint_break(other, force, torque)
  local partner = other and other.name or "the world"
  rve.log(self.object.name .. " broke off " .. partner .. " at " .. math.floor(force) .. " N")
end

return Breakable
```

### Grab and release an object in Lua

Save as `Assets/scripts/grabber.lua` and attach it to an object with a collider and a kinematic body, such as a crane hook. Add an `Interact` button to the project's [input actions](../input/README.md) first. The script holds the crate on a spring and lets go on the second press.

```lua
local Grabber = {}

function Grabber:on_update(dt)
  if not rve.input.action_pressed("Interact") then return end
  local crate = rve.find("crate")
  if not crate then return end
  if crate:get_joint() then
    crate:remove_joint()
  else
    crate:set_joint({
      kind = "spring",
      connected = self.object,
      connected_anchor = { x = 0, y = 0, z = 0 },
      rest_length = 0.5,
      stiffness = 200,
      damping = 10,
    })
  end
end

return Grabber
```

### Pin an object in Rust

Use the Probe project from the [Rust SDK guide](../scripting/rust/README.md) and replace the implementation in `Scripts/src/lib.rs`. Attach the script to an object with a dynamic body.

```rust
use rve_sdk::{Context, Joint, JointKind, Params, Script};

struct Pin;

impl Script for Pin {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let object = ctx.object();
        if let Err(error) = object.set_joint(ctx, Joint::new(JointKind::BallSocket, None)) {
            ctx.log_warn(error.to_string());
        }
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Pin))
}
rve_sdk::export_scripts! { "Pin" => create, }
```

### Reverse a hinge motor in Rust

This script swings a door between its limits. It reads the joint, changes the motor and writes it back, so other settings stay. It also reports a break.

```rust
use rve_sdk::{Context, HingeMotor, JointBreak, JointKind, Params, Script};

struct Swing {
    elapsed: f32,
    speed: f32,
}

impl Script for Swing {
    fn on_fixed_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        self.elapsed += dt;
        if self.elapsed < 4.0 {
            return;
        }
        self.elapsed = 0.0;
        self.speed = -self.speed;
        let door = ctx.object();
        let Ok(Some(mut joint)) = door.joint(ctx) else {
            return;
        };
        if let JointKind::Hinge { motor, .. } = &mut joint.kind {
            *motor = Some(HingeMotor {
                speed_deg: self.speed,
                max_torque: 4.0,
            });
            if let Err(error) = door.set_joint(ctx, joint) {
                ctx.log_warn(error.to_string());
            }
        }
    }

    fn on_joint_break(&mut self, ctx: &mut Context<'_>, event: JointBreak) {
        ctx.log_info(format!("Door broke off at {} N", event.force));
    }
}

fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Swing { elapsed: 0.0, speed: 30.0 }))
}
rve_sdk::export_scripts! { "Swing" => create, }
```

## Pitfalls

- Removing the collider, or the last dynamic body, of a joined pair is rejected while the joint exists. Remove the joint first.
- `set_joint` replaces the whole joint. Read it with `get_joint`, change fields and write it back to keep the other settings.
- Anchors that are apart when a scene starts are pulled together. Leave `connected_anchor` out to start without a jerk.
- Very different masses in one chain, or a very stiff spring on a light body, need a higher `fixed_hz`. See [simulation settings](simulation.md#project-simulation-settings).
- Impacts produce short but large forces. Choose `break_force` well above the resting load and test with the real scene.
- Joint correction does not push bodies through static or kinematic colliders, so a blocked joint can stay stretched until the way is clear.

## See also

[Simulation and components](simulation.md) · [Movement, queries and contacts](scripting.md) · [Scene components](../scenes/components.md#joint) · [Lua physics](../scripting/lua/physics.md) · [Rust physics](../scripting/rust/physics.md)
