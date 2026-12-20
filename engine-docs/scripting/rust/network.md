# Networking

Check session availability before sending. Peer identity and object ownership are separate. Handle errors when running offline.

## Reference

### NetMode

Network mode seen by a guest script.

```rust
pub enum NetMode {
    /// No network: the local process is the only authority.
    Offline,
    /// Listen server: the local process is the server and also has a local player.
    Host,
    /// Dedicated server.
    Server,
    /// Client connected to a server.
    Client,
}
```

### NetTarget

Destination of a network message.

```rust
pub enum NetTarget {
    /// The server.
    Server,
    /// Every connected peer.
    All,
    /// One peer by number.
    Peer(u32),
}
```

### NetError

Failure of a network call.

```rust
pub enum NetError {
    /// The host does not provide network callbacks.
    Unavailable,
    /// The host refused the call in the current phase or state.
    Rejected,
    /// The name or value violates the message limits, or the target is not valid here.
    InvalidInput,
}
```

### Net

Call-scoped network access from `Context::net`.

```rust
pub struct Net<'a> {
    // opaque
}
```

### Net::mode

Returns the network mode; without host callbacks it is `NetMode::Offline`.

```rust
pub fn mode(&self) -> Result<NetMode, NetError>;
```

### Net::is_server

True for offline, listen-server and dedicated-server modes.

```rust
pub fn is_server(&self) -> Result<bool, NetError>;
```

### Net::is_client

True for listen-server and client modes.

```rust
pub fn is_client(&self) -> Result<bool, NetError>;
```

### Net::local_peer

Returns the number of this process's peer.

```rust
pub fn local_peer(&self) -> Result<u32, NetError>;
```

### Net::peers

Returns the remote peers, without the local one.

```rust
pub fn peers(&self) -> Result<Vec<u32>, NetError>;
```

### Net::send

Stages a message for `target`. `reliable` selects ordered delivery.

```rust
pub fn send(&self, target: NetTarget, name: &str, value: &Value, reliable: bool) -> Result<(), NetError>;
```

### Object::net_id

Network number of this object, or `None` without a network identity.

```rust
pub fn net_id(&self, ctx: &Context<'_>) -> Result<Option<u32>, NetError>;
```

### Object::net_owner

Owner peer of this object, or `None` when no owner is assigned.

```rust
pub fn net_owner(&self, ctx: &Context<'_>) -> Result<Option<u32>, NetError>;
```

### Object::is_owner

True when the local peer owns this object.

```rust
pub fn is_owner(&self, ctx: &Context<'_>) -> Result<bool, NetError>;
```

### Object::has_authority

True when this process may change the state of this object.

```rust
pub fn has_authority(&self, ctx: &Context<'_>) -> Result<bool, NetError>;
```

### Object::set_net_owner

Assigns the owner peer; only the server, a listen server or offline mode may do it.

```rust
pub fn set_net_owner(&self, ctx: &mut Context<'_>, peer: u32) -> Result<(), NetError>;
```

### Object::net_send

Stages a message for the same object on `target`'s side.

```rust
pub fn net_send(&self, ctx: &mut Context<'_>, name: &str, value: &Value, target: NetTarget, reliable: bool) -> Result<(), NetError>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.net().mode();
    }
}
```

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        match ctx.net().local_peer() {
            Ok(id) => ctx.log_info(format!("Peer {id}")),
            Err(e) => ctx.log_warn(e.to_string()),
        }
    }
}
```

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
