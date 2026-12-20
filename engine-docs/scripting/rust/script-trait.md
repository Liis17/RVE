# Script callbacks and values

Override only the hooks you need. Event hooks default to no action. Property hooks below describe their own defaults.

## Reference

### VERSION

Version of this SDK crate, as declared in its `Cargo.toml`.

```rust
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
```

### Value

Owned script value, independent of the borrowed ABI memory.

```rust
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

```rust
pub trait Script: 'static {

    /// Called once before the first update.
    fn on_start(&mut self, _ctx: &mut Context<'_>);

    /// Called for each update with the frame delta in seconds.
    fn on_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);

    /// Called zero or more times before `on_update`, with the fixed simulation delta.
    fn on_fixed_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);

    /// Called after updates, messages, timers, and coroutines for this frame.
    fn on_late_update(&mut self, _ctx: &mut Context<'_>, _dt: f32);

    /// Called when a timer scheduled by this instance expires.
    fn on_timer(&mut self, _ctx: &mut Context<'_>, _tag: &str);

    /// Reads a declared property of this instance. The default returns the value held in the instance's params: the creation value, or the latest write the host delivered.
    fn get_property(&self, ctx: &Context<'_>, name: &str) -> Option<Value>;

    /// Validates a property write made by another script or the editor before any property setter is called. This hook must be pure: it must not mutate script state, context state, or other externally visible state. Return an error to reject the pending property batch; no setter has run at this point.
    fn validate_property(&self, _ctx: &Context<'_>, _name: &str, _value: &Value) -> Result<(), String>;

    /// Commits a property write after every pending write has passed validation. The default stores the value in the instance's params. Overrides that keep their own state can return it from `get_property`. This is an infallible commit hook: it must not reject, panic, or change unrelated state, and should only update the backing value for this property. The host catches panics, but cannot roll back arbitrary script state changed by a panicking or stateful setter.
    fn set_property(&mut self, ctx: &mut Context<'_>, name: &str, value: Value);

    /// Called when a message is delivered to this script.
    fn on_message(&mut self, _ctx: &mut Context<'_>, _sender: &str, _name: &str, _value: &Value);

    /// Called when a named animation marker reaches this object's script.
    fn on_animation_marker(&mut self, _ctx: &mut Context<'_>, _marker: &AnimationMarker);

    /// Called when this object begins touching another collider.
    fn on_collision_enter(&mut self, _ctx: &mut Context<'_>, _other: Object, _contact: CollisionContact);

    /// Called when this object stops touching another collider.
    fn on_collision_exit(&mut self, _ctx: &mut Context<'_>, _other: Object);

    /// Called when this object begins overlapping a trigger.
    fn on_trigger_enter(&mut self, _ctx: &mut Context<'_>, _other: Object);

    /// Called when this object stops overlapping a trigger.
    fn on_trigger_exit(&mut self, _ctx: &mut Context<'_>, _other: Object);

    /// Called once per update frame while this object overlaps a trigger pair. Runs on every frame of an active pair, including the frame it begins, and not per physics substep.
    fn on_trigger_stay(&mut self, _ctx: &mut Context<'_>, _other: Object);

    /// Called when this instance starts running: it was enabled and its object is active. Runs right before `on_start` on the first run.
    fn on_enable(&mut self, _ctx: &mut Context<'_>);

    /// Called when a running instance stops: it was disabled or its object became inactive.
    fn on_disable(&mut self, _ctx: &mut Context<'_>);

    /// Called when the script host is destroyed after this instance has started.
    fn on_destroy(&mut self, _ctx: &mut Context<'_>);

    /// Called when a registered developer-console command is submitted.
    fn on_command(&mut self, _ctx: &mut Context<'_>, _name: &str, _args: &[&str]);

    /// Called when a network message for this object or broadcast reaches the script.
    fn on_net_message(&mut self, _ctx: &mut Context<'_>, _peer: u32, _name: &str, _value: &Value);

    /// Called when a peer connects; delivered to every instance with this callback.
    fn on_peer_connected(&mut self, _ctx: &mut Context<'_>, _peer: u32);

    /// Called when a peer disconnects; delivered to every instance with this callback.
    fn on_peer_disconnected(&mut self, _ctx: &mut Context<'_>, _peer: u32, _reason: &str);

    /// Called for a UI event on a canvas owned by this object, at the start of update.
    fn on_ui_event(&mut self, _ctx: &mut Context<'_>, _event: UiEvent);
}
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info("Ready");
    }
}
```

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(id) = ctx.object_id() {
            ctx.log_info(format!("Started {id}"));
        }
    }
}
```

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
