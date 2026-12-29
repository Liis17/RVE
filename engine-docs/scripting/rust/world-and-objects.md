# World and objects

Use local coordinates for relative motion. Resolve object IDs in the current scene and check handles again after destruction.

## Concepts

Object IDs locate scene objects. Handles refer to particular instances. The local transform is relative to the parent, while world queries use the phase snapshot.

## Precise positions in metres

With SDK 0.42.0, `Object::local_position64(ctx)` and `Object::world_position64(ctx)` return `Option<[f64; 3]>`. An unavailable precise position yields `None`. Both `set_local_position64(ctx, point)` and `set_world_position64(ctx, point)` take `[f64; 3]` and return `bool`. Static, pending and dead objects reject writes, as do non-finite or out-of-range values. `Object::world_matrix` retains its `f32` translation. Use `world_position64` to measure small movements at distance.

```rust
if let Some(mut p) = object.world_position64(ctx) {
    p[0] += 0.01;
    assert!(object.set_world_position64(ctx, p));
}
```

`SpawnOptions::position64([x, y, z])` overrides the local position of the prefab root even when a parent is supplied. The last call to `position` or `position64` wins. The override is in place before physics registration and the first `on_start`, including deferred loads.

Local getters see earlier local writes in this call. World getters read committed transforms, including the current parent chain. The engine commits all local poses first, then applies hierarchy and world edits in request order. A world write therefore wins over a local write even when the local call came later. A failed conversion through a singular parent rolls back the whole callback, including queued spawns and physics commands. A valid local offset can still be stored when the absolute position cannot be computed.

Legacy transform writes preserve each axis that matches the pending local float value bit for bit. Legacy world writes first compare each axis with the matrix translation shown when the request was staged. A match restores that committed precise axis, even after a parent moved or a precise world write was queued. Otherwise a match with the current matrix translation keeps the current precise axis. A different float explicitly replaces it. An exact setter always replaces all three axes.

## Reference

### Scene wind

Access runtime wind through `Context::scene(&self) -> scene::Scene<'_>`.
Types live in `rve_sdk::scene`.

```rust
pub struct Wind {
    pub direction: f32,
    pub strength: f32,
    pub gust_strength: f32,
    pub gust_frequency: f32,
}
pub struct WindUpdate {
    pub direction: Option<f32>,
    pub strength: Option<f32>,
    pub gust_strength: Option<f32>,
    pub gust_frequency: Option<f32>,
}
impl scene::Scene<'_> {
    pub fn wind(&self) -> Option<Wind>;
    pub fn set_wind(&self, update: WindUpdate) -> Result<(), scene::Error>;
}
```

`wind()` returns `Some(Wind)` for the current scene including changes staged by this callback,
or `None` if the host callback or active world is unavailable.
`direction` is clockwise from +Z in degrees, accepts any finite value and wraps
into `[0, 360)`. `strength` is metres per second in `0..=50`.
`gust_strength` is a fraction in `0..=1`; `gust_frequency` is Hz in `0..=4`.
All values must be finite. Scene defaults are `0`, `0`, `0`, `0.5` respectively;
scene settings may override these. `WindUpdate::default()` has all fields `None`:
omitted fields keep their current values, and an empty update is a no-op even during read-only script creation (no write permission check).

`set_wind` returns `Ok(())` after staging the entire validated update.
`Error::Rejected` means invalid values, no active world, or a phase that disallows
writes. No fields change on rejection. `Error::Unavailable` means the host callback
is absent. Both errors implement `Display` and `std::error::Error`.
A later callback failure rolls back the staged change. `wind()` returns `None` if its host
callback or active world is unavailable. Scene access is valid only during a script callback.

### Transform

Local transform exposed to a guest script. Rotation is in degrees.

```rust
pub struct Transform {
    /// Local position.
    pub position: [f32; 3],
    /// Local Euler rotation in degrees.
    pub rotation_deg: [f32; 3],
    /// Local scale.
    pub scale: [f32; 3],
}
```

### Context

Call-scoped access to the host and this script's object.  The host pointer is valid only while a guest callback is running. `Context` is deliberately neither `Send` nor `Sync`.

```rust
use rve_sdk::{Console, Transform};

pub struct Context<'a> {
    /// Mutable local transform of this script's object.
    pub transform: Transform,
    /// Console logging and command registration for this script instance.
    pub console: Console<'a>,
}
```

### ConsoleLevel

```rust
pub enum ConsoleLevel {
    Log,
    Warning,
    Error,
}
```

### Console

Call-scoped console API exposed to a script.

```rust
pub struct Console<'a> {
    // opaque
}
```

### SpawnOptions

Optional settings for `Context::spawn`. Unset fields keep the prefab's own values.

```rust
pub struct SpawnOptions {
    // opaque
}
```

### SpawnOptions::new

Creates options with every field unset.

```rust
pub fn new() -> Self;
```

### SpawnOptions::position

Sets the new root's local position.

```rust
pub fn position(mut self, value: [f32; 3]) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `value` | `[f32; 3]` | Required |

### SpawnOptions::rotation_deg

Sets the new root's local Euler rotation in degrees.

```rust
pub fn rotation_deg(mut self, value: [f32; 3]) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `value` | `[f32; 3]` | Required |

### SpawnOptions::scale

Sets the new root's local scale.

```rust
pub fn scale(mut self, value: [f32; 3]) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `value` | `[f32; 3]` | Required |

### SpawnOptions::velocity

Sets the initial velocity. The host applies it only to a dynamic root.

```rust
pub fn velocity(mut self, value: [f32; 3]) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `value` | `[f32; 3]` | Required |

### SpawnOptions::parent

Makes the new root a child of `parent`, which must be a live object.

```rust
pub fn parent(mut self, parent: Object) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `parent` | `Object` | Required |

### SpawnOptions::name

Sets the new root's display name.

```rust
pub fn name(mut self, name: &str) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### SpawnOptions::id

Sets the new root's scene id, `[A-Za-z0-9_-]{1,64}`. The host refuses an id in use.

```rust
pub fn id(mut self, id: &str) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `id` | `&str` | Required |

### PrefabState

Heavy-prefab state reported by `Prefabs::state`.

```rust
pub enum PrefabState {
    /// The path is not in the project's prefab list.
    Unknown,
    /// A fast prefab of the scene; it is always in memory.
    Resident,
    /// A heavy prefab that is not in memory.
    Unloaded,
    /// A heavy prefab whose load is in progress.
    Loading,
    /// A heavy prefab in memory.
    Loaded,
    /// A heavy prefab whose unload is in progress.
    Unloading,
    /// A heavy prefab whose load failed.
    Failed,
    /// The host predates ABI v9 and provides no prefab callbacks.
    Unavailable,
}
```

### Prefabs

Heavy-prefab loading and state, from `Context::prefabs`. Load and unload requests take effect when the current phase ends; `Prefabs::state` reports what the host knows now.

```rust
pub struct Prefabs<'a> {
    // opaque
}
```

### Prefabs::load

Requests a heavy prefab load. Returns `false` for an unknown path, a refused request, or a host without ABI v9.

```rust
pub fn load(&self, path: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Prefabs::unload

Requests a heavy prefab unload once its last instance and pending spawns are gone. Returns `false` for an unknown path, a refused request, or a host without ABI v9.

```rust
pub fn unload(&self, path: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Prefabs::state

Returns the prefab's state.

```rust
pub fn state(&self, path: &str) -> PrefabState;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Context::spawn

Spawns a prefab by its project path with or without a leading slash, for example `prefabs/bullet.rveprefab`, and returns its pending object.  The object enters the world when the current phase ends. Its `on_start` runs at the next update, before messages. `None` means the host refused the request (the reason is in the script events), an option is not finite, or the host predates ABI v9.

```rust
pub fn spawn(&mut self, prefab: &str, options: &SpawnOptions) -> Option<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `prefab` | `&str` | Project-relative path with or without a leading slash |
| `options` | `&SpawnOptions` | Required |

### Context::prefabs

Returns the heavy-prefab API for this call.

```rust
pub fn prefabs(&self) -> Prefabs<'_>;
```

### Object

Copyable handle to a scene object. It remains stable while its scene is loaded and may be stored in a script struct. Every operation on it requires the current callback's `Context`.

```rust
pub struct Object {
    // opaque
}
```

### ScriptRef

Handle to another script instance, from `Object::script`. It becomes stale when that instance is removed (its object was destroyed or its scene was replaced). Stale handles never reach a different instance. Refused calls (stale handle, undeclared name, out-of-range value, or a call outside update callbacks) return `None` or `false` and do not fail the calling callback; a malformed value does fail it.

```rust
pub struct ScriptRef {
    // opaque
}
```

### ScriptRef::get

Reads a declared property. Returns `None` for a stale handle or an undeclared name.

```rust
pub fn get(&self, ctx: &Context<'_>, name: &str) -> Option<Value>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |
| `name` | `&str` | Required |

### ScriptRef::set

Stages a declared property write. The value is validated and coerced by the host when the call is made; the write commits with the calling callback.

```rust
pub fn set(&self, ctx: &mut Context<'_>, name: &str, value: &Value) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `value` | `&Value` | Required |

### ScriptRef::send

Sends a message to this instance only, not to other scripts on its object.

```rust
pub fn send(&self, ctx: &mut Context<'_>, name: &str, value: &Value) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `value` | `&Value` | Required |

### ScriptRef::enabled

Reads the enabled flag. Returns `None` for a stale handle.

```rust
pub fn enabled(&self, ctx: &Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### ScriptRef::set_enabled

Stages the enabled flag; it takes effect at the end of the current phase.

```rust
pub fn set_enabled(&self, ctx: &mut Context<'_>, enabled: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `enabled` | `bool` | Required |

### Object::destroy

Queues this object's subtree for removal, including a pending object from `Context::spawn`.  A zero delay removes it at the end of the current phase. A positive delay is measured on the script clock; when several destroys target the same object, the earliest due time wins. Returns `false` for a dead object, a refused request, a negative or non-finite delay, or a host without ABI v9.

```rust
pub fn destroy(&self, ctx: &mut Context<'_>, delay: f32) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `delay` | `f32` | Finite, nonnegative seconds |

### Object::is_alive

Returns `true` while the object is in the world.

```rust
pub fn is_alive(&self, ctx: &Context<'_>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::is_pending

Returns `true` from `Context::spawn` until the phase that applies the spawn ends.

```rust
pub fn is_pending(&self, ctx: &Context<'_>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Context::object

Returns the object this script instance is attached to.

```rust
pub fn object(&self) -> Object;
```

### Context::save

Returns call-scoped access to project save data.

```rust
pub fn save(&self) -> Save<'_>;
```

### Context::is_interrupted

Whether the host asked this callback to stop, for example after the editor watchdog fired. Every engine call made afterwards panics and the instance is disabled; a long computation that does not call the engine should check this and return.

```rust
pub fn is_interrupted(&self) -> bool;
```

### Context::time

Returns the host's time snapshot for this lifecycle call.

```rust
pub fn time(&self) -> RveTime;
```

### Context::script_time

Returns the full scaled and unscaled time snapshot for this callback.

```rust
pub fn script_time(&self) -> RveScriptTime;
```

### Context::set_time_scale

Stages a finite nonnegative time scale for the next frame.

```rust
pub fn set_time_scale(&self, scale: f32) -> Result<(), String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `scale` | `f32` | Required |

### Context::schedule

Schedules a timer owned by this script. Repeating timers require a positive interval.

```rust
pub fn schedule(&self, delay: f64, repeat: Option<f64>, tag: impl AsRef<str>) -> Result<TimerId, String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `delay` | `f64` | Finite, nonnegative seconds |
| `repeat` | `Option<f64>` | None or a finite positive interval in seconds |
| `tag` | `impl AsRef<str>` | Required |

### Context::cancel_timer

Cancels a timer previously scheduled by this script instance.

```rust
pub fn cancel_timer(&self, id: TimerId) -> Result<bool, String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `id` | `TimerId` | Required |

### Context::input

Returns the input snapshot available during this callback.

```rust
pub fn input(&self) -> Input<'_>;
```

### Context::net

Network state and messaging. Methods return `NetError::Unavailable` without host callbacks.

```rust
pub fn net(&self) -> Net<'_>;
```

### Context::ui

Game UI: canvases of preloaded `.rveui` documents and their elements.

```rust
pub fn ui(&self) -> Ui<'_>;
```

### Context::physics

Returns physics queries available during this callback.

```rust
pub fn physics(&self) -> Physics<'_>;
```

### Context::object_id

Returns this script object's stable runtime handle.

```rust
pub fn object_id(&self) -> Option<String>;
```

### Context::object_name

Returns this script object's display name.

```rust
pub fn object_name(&self) -> Option<String>;
```

### Context::find

Finds a scene object by its stable scene id.

```rust
pub fn find(&self, id: &str) -> Option<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `id` | `&str` | Required |

### Context::active_camera

Returns the currently active scene camera, or `None` if this host lacks ABI v2 camera callbacks.

```rust
pub fn active_camera(&self) -> Option<Object>;
```

### Context::send

Stages a message for the object with `target_id`. Returns false for an unknown target or when the current phase does not allow mutations.

```rust
pub fn send(&mut self, target_id: &str, name: &str, value: &Value) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `target_id` | `&str` | Required |
| `name` | `&str` | Required |
| `value` | `&Value` | Required |

### Context::load_scene

Requests loading a project scene. The request is checked against the project's enabled scenes now and runs after this frame; the current scene changes only if that load succeeds. Returns `false` for an undeclared path or a call outside update callbacks, without failing the calling callback.

```rust
pub fn load_scene(&mut self, path: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Context::quit

Requests graceful application shutdown after the current successful callback. Returns `false` when this host lacks the callback or disallows writes in this phase.

```rust
pub fn quit(&mut self) -> bool;
```

### Context::current_scene

Returns the name of the current scene, or `None` if the host does not report one.

```rust
pub fn current_scene(&self) -> Option<String>;
```

### Context::broadcast

Stages a message for every enabled script instance.

```rust
pub fn broadcast(&mut self, name: &str, value: &Value) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |
| `value` | `&Value` | Required |

### Context::log_info

Appends an informational event to the host's script event queue.

```rust
pub fn log_info(&self, message: impl AsRef<str>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `message` | `impl AsRef<str>` | Required |

### Context::log_warn

Appends a warning event to the host's script event queue.

```rust
pub fn log_warn(&self, message: impl AsRef<str>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `message` | `impl AsRef<str>` | Required |

### Context::log_error

Appends an error event to the host's script event queue.

```rust
pub fn log_error(&self, message: impl AsRef<str>);
```

| Parameter | Type | Requirement |
|---|---|---|
| `message` | `impl AsRef<str>` | Required |

### Context::set_input_context

Stages an input context change. Returns false when unavailable or invalid.

```rust
pub fn set_input_context(&mut self, name: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Context::set_cursor_visible

Stages cursor visibility for this callback. Returns false when the host lacks ABI v8 support.

```rust
pub fn set_cursor_visible(&mut self, visible: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `visible` | `bool` | Required |

### Context::set_cursor_locked

Stages cursor locking for this callback. Returns false when the host lacks ABI v8 support.

```rust
pub fn set_cursor_locked(&mut self, locked: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `locked` | `bool` | Required |

### Context::rebind

Replaces one action binding slot. Returns false when unavailable or invalid.

```rust
pub fn rebind(&mut self, context: &str, action: &str, slot: &str, inputs: &[PhysicalInput]) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `context` | `&str` | Required |
| `action` | `&str` | Required |
| `slot` | `&str` | Required |
| `inputs` | `&[PhysicalInput]` | Required |

### Context::reset_bindings

Stages restoration of all input bindings to their project defaults.

```rust
pub fn reset_bindings(&mut self) -> bool;
```

### TimerId

Opaque identifier returned by `Context::schedule`.

```rust
pub struct TimerId; // opaque
```

### Console::write

Log a message at the selected level for this instance.

```rust
pub fn write(&self, message: impl AsRef<str>, level: ConsoleLevel);
```

| Parameter | Type | Requirement |
|---|---|---|
| `message` | `impl AsRef<str>` | Required |
| `level` | `ConsoleLevel` | Required |

### Console::register

Register a command for on_command. None supplies an empty description. Returns an error if the host lacks command support or rejects the name.

```rust
pub fn register(&self, name: &str, description: Option<&str>) -> Result<(), String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |
| `description` | `Option<&str>` | Pass `None` to omit |

### Console::unregister

Remove a registered command by name. Unsupported or rejected removals return an error. Disabling or destroying the owner also removes its commands.

```rust
pub fn unregister(&self, name: &str) -> Result<(), String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Object::transform

Returns this object's local transform, including earlier writes in the current callback.

```rust
pub fn transform(&self, ctx: &mut Context<'_>) -> Option<Transform>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_transform

Stages this object's local transform.

```rust
pub fn set_transform(&self, ctx: &mut Context<'_>, transform: Transform) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `transform` | `Transform` | Required |

### Object::world_matrix

Returns this object's column-major world matrix snapshot. For precise translation use [`Object::world_position64`](#precise-positions-in-metres).

```rust
pub fn world_matrix(&self, ctx: &mut Context<'_>) -> Option<[f32; 16]>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::id

Returns this object's stable scene id.

```rust
pub fn id(&self, ctx: &mut Context<'_>) -> Option<String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::name

Returns this object's display name.

```rust
pub fn name(&self, ctx: &mut Context<'_>) -> Option<String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::parent

Returns the parent object, or `None` for a root object or an unavailable one.

```rust
pub fn parent(&self, ctx: &mut Context<'_>) -> Option<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::children

Returns direct children in document and spawn order; empty for an unavailable object.

```rust
pub fn children(&self, ctx: &mut Context<'_>) -> Vec<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_parent

Sets the parent (`None` makes a root). `keep_world` keeps the world pose.

```rust
pub fn set_parent(&self, ctx: &mut Context<'_>, parent: Option<Object>, keep_world: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `parent` | `Option<Object>` | Pass `None` to omit |
| `keep_world` | `bool` | Required |

### Object::is_active

Returns this object's own active flag; `None` if the object is unavailable.

```rust
pub fn is_active(&self, ctx: &mut Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::active_in_hierarchy

Returns whether this object and all its ancestors are active.

```rust
pub fn active_in_hierarchy(&self, ctx: &mut Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_active

Sets this object's own active flag. Returns false if the write is refused.

```rust
pub fn set_active(&self, ctx: &mut Context<'_>, active: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `active` | `bool` | Required |

### Object::keep_on_load

Returns whether this root object persists when a scene is loaded.

```rust
pub fn keep_on_load(&self, ctx: &Context<'_>) -> Option<bool>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_keep_on_load

Stages whether this root object persists when a scene is loaded.

```rust
pub fn set_keep_on_load(&self, ctx: &mut Context<'_>, keep: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `keep` | `bool` | Required |

### Object::script

Finds another script instance on this object: a lite script is found by its virtual path and a heavy script by its registered name. Returns `None` if no such instance exists.

```rust
pub fn script(&self, ctx: &Context<'_>, key: &str) -> Option<ScriptRef>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |
| `key` | `&str` | Required |

### Object::world_position

Returns the world position.

```rust
pub fn world_position(&self, ctx: &mut Context<'_>) -> Option<[f32; 3]>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_world_position

Sets the world position, keeping the parent space in mind.

```rust
pub fn set_world_position(&self, ctx: &mut Context<'_>, position: [f32; 3]) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `position` | `[f32; 3]` | Required |

### Object::world_rotation

Returns the world rotation as Euler angles in degrees.

```rust
pub fn world_rotation(&self, ctx: &mut Context<'_>) -> Option<[f32; 3]>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_world_rotation

Sets the world rotation from Euler angles in degrees.

```rust
pub fn set_world_rotation(&self, ctx: &mut Context<'_>, rotation_deg: [f32; 3]) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `rotation_deg` | `[f32; 3]` | Required |

### Object::tag

Returns the tag; an empty string means no tag.

```rust
pub fn tag(&self, ctx: &mut Context<'_>) -> Option<String>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_tag

Sets the tag `[A-Za-z0-9_-]{1,64}`, or an empty string to clear it.

```rust
pub fn set_tag(&self, ctx: &mut Context<'_>, tag: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `tag` | `&str` | Required |

### Object::layer

Returns the layer index `0..32`.

```rust
pub fn layer(&self, ctx: &mut Context<'_>) -> Option<u32>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::set_layer

Sets the layer index `0..32`.

```rust
pub fn set_layer(&self, ctx: &mut Context<'_>, layer: u32) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `layer` | `u32` | Required |

### Object::has_component

Returns whether the object has the named component (see `rve_sdk::abi::RVE_COMPONENT_NAMES`), or `script:<path>` for an attached Lua script.

```rust
pub fn has_component(&self, ctx: &mut Context<'_>, name: &str) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |

### Object::components

Returns the names of the built-in components this object has.

```rust
pub fn components(&self, ctx: &mut Context<'_>) -> Vec<&'static str>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Context::find_by_name

Finds the first live object with this display name, including inactive ones.

```rust
pub fn find_by_name(&self, name: &str) -> Option<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Context::find_all_by_name

Finds every live object with this display name.

```rust
pub fn find_all_by_name(&self, name: &str) -> Vec<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |

### Context::find_with_tag

Finds the first live object with this tag.

```rust
pub fn find_with_tag(&self, tag: &str) -> Option<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `tag` | `&str` | Required |

### Context::find_all_with_tag

Finds every live object with this tag.

```rust
pub fn find_all_with_tag(&self, tag: &str) -> Vec<Object>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `tag` | `&str` | Required |

### Context::set_enabled

Sets this script instance's enabled flag. Applied after this callback commits.

```rust
pub fn set_enabled(&self, enabled: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `enabled` | `bool` | Required |

### Context::enabled

Returns this script instance's enabled flag; `false` if the host lacks the callback.

```rust
pub fn enabled(&self) -> bool;
```

## Examples

### Minimal wind script

Put this in `Scripts/src/lib.rs` of the script crate described in
[Getting started](getting-started.md), build the scripts and attach `WindStarter`
as a heavy script to an object in the scene.

```rust
use rve_sdk::{Context, Params, Script};
use rve_sdk::scene::WindUpdate;
struct WindStarter;
impl Script for WindStarter {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.scene().set_wind(WindUpdate {
            strength: Some(5.0), ..Default::default()
        }).expect("valid wind update");
        if let Some(wind) = ctx.scene().wind() {
            ctx.log_info(format!("Wind: {wind:?}"));
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(WindStarter)) }
rve_sdk::export_scripts! { "WindStarter" => create }
```

### Timed gusts

Use this alternative `Scripts/src/lib.rs`, build and attach `TimedGusts` as a heavy
script. A repeating timer alternates gust intensity every three seconds while
preserving the scene's direction and frequency.

```rust
use rve_sdk::{Context, Params, Script};
use rve_sdk::scene::WindUpdate;
struct TimedGusts { strong: bool }
impl Script for TimedGusts {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.schedule(3.0, Some(3.0), "gust").expect("valid timer");
    }
    fn on_timer(&mut self, ctx: &mut Context<'_>, tag: &str) {
        if tag != "gust" { return; }
        let Some(wind) = ctx.scene().wind() else { return; };
        ctx.log_info(format!("Previous strength: {}", wind.strength));
        self.strong = !self.strong;
        if let Err(error) = ctx.scene().set_wind(WindUpdate {
            strength: Some(if self.strong { 12.0 } else { 3.0 }),
            gust_strength: Some(if self.strong { 0.8 } else { 0.1 }),
            ..Default::default()
        }) { ctx.log_info(error.to_string()); }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(TimedGusts { strong: false }))
}
rve_sdk::export_scripts! { "TimedGusts" => create }
```


Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.transform.position[1] += 1.0;
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Some(player) = ctx.find("player") {
            if let Some(p) = player.world_position(ctx) {
                ctx.transform.position = p;
            }
        }
    }
}
```

Follow an active player even when the player and follower have different parents.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_late_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let Some(player) = ctx.find("player") else { return };
        if player.active_in_hierarchy(ctx) != Some(true) { return; }
        if let Some(mut p) = player.world_position(ctx) {
            p[1] += 2.0;
            if !ctx.object().set_world_position(ctx, p) { ctx.log_warn("Move refused"); }
        }
    }
}
```

### Spawn a marker and disable its controller

Create `prefabs/marker.rveprefab` and attach Probe to its intended parent. If Probe’s own parent has a script keyed `Blink`, Probe disables it on its first update. Probe then disables itself.

```rust
use rve_sdk::{Context, Script, SpawnOptions};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let options = SpawnOptions::new().parent(ctx.object());
        if let Some(marker) = ctx.spawn("prefabs/marker.rveprefab", &options) {
            if marker.is_pending(ctx) {
                ctx.log_info("Marker queued");
            }
        }
    }

    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if let Some(parent) = ctx.object().parent(ctx) {
            if let Some(blink) = parent.script(ctx, "Blink") {
                blink.set_enabled(ctx, false);
            }
        }
        ctx.set_enabled(false);
    }
}
```

## Pitfalls

Handle `None` from `wind()` when the host callback or active world is unavailable.
Runtime wind changes are not saved, reset when the scene changes and are not
synchronized over the network. Guests require a host with the same or a newer ABI:
older hosts reject them during loading. The current host accepts guests with
ABI 3 through 43.

After destruction, reacquire the object by ID. Copying a world position into a local transform requires an untransformed parent or conversion to parent space.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
