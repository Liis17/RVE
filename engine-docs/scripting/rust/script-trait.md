# Script callbacks and values

Override only the hooks you need. Event hooks default to no action. Property hooks below describe their own defaults.

## Concepts

The factory creates private state once per instance. The host calls the hooks below on the scripts thread and supplies a borrowed context.

## Reference

### VERSION

Version of this SDK crate, as declared in its `Cargo.toml`.

```rust
pub const VERSION: &str = rve_sdk::VERSION;
```

### Value

Owned script value, independent of the borrowed ABI memory.

```rust
use rve_sdk::Object;

pub enum Value {
    /// Boolean value.
    Bool(bool),
    /// Signed integer value.
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// Owned UTF-8 string.
    String(String),
    /// Ordered array of values.
    Array(Vec<Value>),
    /// A reference to a world object.
    Object(Object),
    /// A virtual asset path.
    Asset(String),
}
```

### Params

Owned script parameters in deterministic key order.

```rust
use std::collections::BTreeMap;
use rve_sdk::Value;

pub type Params = BTreeMap<String, Value>;
```

### ValueError

A malformed borrowed ABI value.

```rust
pub struct ValueError(
    /// Description of malformed ABI data.
    pub String,
);
```

### Script

Lifecycle implemented by a guest script.

Implement `Script: 'static` for an owned type. Omit hooks that use the default behavior. Event hooks return unit. The host supplies every argument. An unwinding panic can fail the callback and discard its staged writes.

### Script::on_start

Called once before the first update.

```rust
fn on_start(&mut self, _ctx: &mut Context<'_>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |

### Script::on_update

Called for each update with the frame delta in seconds.

```rust
fn on_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_dt` | `f32` | Seconds |

### Script::on_fixed_update

Called zero or more times before `on_update`, with the fixed simulation delta.

```rust
fn on_fixed_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_dt` | `f32` | Seconds |

### Script::on_late_update

Called after updates, messages, timers, and coroutines for this frame.

```rust
fn on_late_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_dt` | `f32` | Seconds |

### Script::on_timer

Called when a timer scheduled by this instance expires.

```rust
fn on_timer(&mut self, _ctx: &mut Context<'_>, _tag: &str);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_tag` | `&str` | Timer label supplied at scheduling |

### Script::get_property

Reads a declared property of this instance. The default returns the value held in the instance's params: the creation value, or the latest write the host delivered.

```rust
fn get_property(&self, ctx: &Context<'_>, name: &str) -> Option<Value>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |
| `name` | `&str` | Required |

### Script::validate_property

Validates a property write made by another script or the editor before any property setter is called. This hook must be pure: it must not mutate script state, context state, or other externally visible state. Return an error to reject the pending property batch; no setter has run at this point.

```rust
fn validate_property(&self, _ctx: &Context<'_>, _name: &str, _value: &Value) -> Result<(), String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&Context<'_>` | Current callback only |
| `_name` | `&str` | Required |
| `_value` | `&Value` | Required |

### Script::set_property

Commits a property write after every pending write has passed validation. The default stores the value in the instance's params. Overrides that keep their own state can return it from `get_property`. This is an infallible commit hook: it must not reject, panic, or change unrelated state, and should only update the backing value for this property. The host catches panics, but cannot roll back arbitrary script state changed by a panicking or stateful setter.

```rust
fn set_property(&mut self, ctx: &mut Context<'_>, name: &str, value: Value);
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `value` | `Value` | Required |

### Script::on_message

Called when a message is delivered to this script.

```rust
fn on_message(&mut self, _ctx: &mut Context<'_>, _sender: &str, _name: &str, _value: &Value);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_sender` | `&str` | Sending object ID |
| `_name` | `&str` | Required |
| `_value` | `&Value` | Required |

### Script::on_animation_marker

Runs after `on_late_update` in the script frame that crosses the marker. Animation commands from this callback take effect on the next animation step. When a non-looping motion finishes, the host queues `animation_finished` for the next script frame. Crossing an intermediate marker does not trigger this message.

```rust
fn on_animation_marker(&mut self, _ctx: &mut Context<'_>, _marker: &AnimationMarker);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_marker` | `&AnimationMarker` | Marker reached during playback |

### Script::on_collision_enter

Called when this object begins touching another collider.

```rust
fn on_collision_enter(&mut self, _ctx: &mut Context<'_>, _other: Object, _contact: CollisionContact);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_other` | `Object` | Other object in this pair |
| `_contact` | `CollisionContact` | Contact details for this collision |

### Script::on_collision_exit

Called when this object stops touching another collider.

```rust
fn on_collision_exit(&mut self, _ctx: &mut Context<'_>, _other: Object);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_other` | `Object` | Other object in this pair |

### Script::on_joint_break

Called when a joint between this object and another body or the world breaks. Runs on both objects. The joint is already removed. Libraries built with an ABI older than 37 do not receive it.

```rust
fn on_joint_break(&mut self, _ctx: &mut Context<'_>, _event: JointBreak);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_event` | `JointBreak` | Other object, force and torque. See [JointBreak](physics.md#jointbreak) |

### Script::on_trigger_enter

Called when this object begins overlapping a trigger.

```rust
fn on_trigger_enter(&mut self, _ctx: &mut Context<'_>, _other: Object);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_other` | `Object` | Other object in this pair |

### Script::on_trigger_exit

Called when this object stops overlapping a trigger.

```rust
fn on_trigger_exit(&mut self, _ctx: &mut Context<'_>, _other: Object);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_other` | `Object` | Other object in this pair |

### Script::on_trigger_stay

Called once per update frame while this object overlaps a trigger pair. Runs on every frame of an active pair, including the frame it begins, and not per physics substep.

```rust
fn on_trigger_stay(&mut self, _ctx: &mut Context<'_>, _other: Object);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_other` | `Object` | Other object in this pair |

### Script::on_enable

Called when this instance starts running: it was enabled and its object is active. Runs right before `on_start` on the first run.

```rust
fn on_enable(&mut self, _ctx: &mut Context<'_>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |

### Script::on_disable

Called when a running instance stops: it was disabled or its object became inactive.

```rust
fn on_disable(&mut self, _ctx: &mut Context<'_>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |

### Script::on_destroy

Called when the script host is destroyed after this instance has started.

```rust
fn on_destroy(&mut self, _ctx: &mut Context<'_>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |

### Script::on_command

Called when a registered developer-console command is submitted.

```rust
fn on_command(&mut self, _ctx: &mut Context<'_>, _name: &str, _args: &[&str]);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_name` | `&str` | Required |
| `_args` | `&[&str]` | Command arguments |

### Script::on_net_message

Called when a network message for this object or broadcast reaches the script.

```rust
fn on_net_message(&mut self, _ctx: &mut Context<'_>, _peer: u32, _name: &str, _value: &Value);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_peer` | `u32` | Peer number, 0 for server |
| `_name` | `&str` | Required |
| `_value` | `&Value` | Required |

### Script::on_peer_connected

Called when a peer connects; delivered to every instance with this callback.

```rust
fn on_peer_connected(&mut self, _ctx: &mut Context<'_>, _peer: u32);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_peer` | `u32` | Peer number, 0 for server |

### Script::on_peer_disconnected

Called when a peer disconnects; delivered to every instance with this callback.

```rust
fn on_peer_disconnected(&mut self, _ctx: &mut Context<'_>, _peer: u32, _reason: &str);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_peer` | `u32` | Peer number, 0 for server |
| `_reason` | `&str` | Disconnect description |

### Script::on_ui_event

Called for a UI event on a canvas owned by this object, at the start of update.

```rust
fn on_ui_event(&mut self, _ctx: &mut Context<'_>, _event: UiEvent);
```

| Parameter | Type | Requirement |
|---|---|---|
| `_ctx` | `&mut Context<'_>` | Current callback only |
| `_event` | `UiEvent` | Canvas event |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info("Ready");
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(id) = ctx.object_id() {
            ctx.log_info(format!("Started {id}"));
        }
    }
}
```

## Pitfalls

Keep validation pure. A failing callback can lose staged host writes while retaining mutations to private fields. Never rely on destruction to recover a failed instance.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
