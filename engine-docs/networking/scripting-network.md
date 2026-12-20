# Network scripting

Read session state, assign owners and exchange named messages from Lua lite scripts or Rust heavy scripts. A message invokes a callback. It has no automatic return message.

## Concepts

Peer numbers are unsigned 32-bit integers. Peer 0 is the server. Clients communicate with the server, which decides what to forward. Each script instance receives connection events for remote peers. Wait for the connection callback before sending a greeting.

| Lua mode | Rust `NetMode` | `is_server()` | `is_client()` |
|---|---|---|---|
| `"offline"` | `Offline` | true | false |
| `"host"` | `Host` | true | true |
| `"server"` | `Server` | true | false |
| `"client"` | `Client` | false | true |

Use the exact mode for logic that requires a live server. Offline mode has local authority and a listen server also runs a local player.

## Reference

### Context::net

`Context::net(&self) -> Net<'_>` gives call-scoped access. Below, `net` means `ctx.net()`, `obj` is an `Object` such as `ctx.object()`, and `ctx` is the current script context. Every Rust method below returns `Result<T, NetError>` with the success type T shown. Lua reads return the equivalent value, with `nil` for missing optional numbers and a 1-based table for a list. Lua writes return no values.

### mode

`rve.net.mode()` · `net.mode()`

Success returns `NetMode`, current role above.

### is_server

`rve.net.is_server()` · `net.is_server()`

Success returns `bool`, local server authority.

### is_client

`rve.net.is_client()` · `net.is_client()`

Success returns `bool`, player role above.

### local_peer

`rve.net.local_peer()` · `net.local_peer()`

Success returns `u32`, local number. Also returns 0 while the client number is unknown.

### peers

`rve.net.peers()` · `net.peers()`

Success returns `Vec<u32>`, remote numbers only. Clients see the server, servers see connected clients.

### send

`rve.net.send(target, name, value [, options])` · `net.send(target, name, value, reliable)`

| Parameter | Type and limits |
|---|---|
| `name` | UTF-8 string, at most 64 wire bytes |
| `value` | Message value within the limits below |
| `target` | Server, all or a peer number |
| `options` | Lua table, reliable by default. Rust requires a boolean |

Success returns `()`, stage a global message.

### net_id

`obj:net_id()` · `obj.net_id(ctx)`

| Parameter | Type and limits |
|---|---|
| `ctx` | Current Rust callback context |

Success returns `Option<u32>`, network number when registered.

### net_owner

`obj:net_owner()` · `obj.net_owner(ctx)`

| Parameter | Type and limits |
|---|---|
| `ctx` | Current Rust callback context |

Success returns `Option<u32>`, assigned peer if any.

### is_owner

`obj:is_owner()` · `obj.is_owner(ctx)`

| Parameter | Type and limits |
|---|---|
| `ctx` | Current Rust callback context |

Success returns `bool`, true only for a known matching local peer.

### has_authority

`obj:has_authority()` · `obj.has_authority(ctx)`

| Parameter | Type and limits |
|---|---|
| `ctx` | Current Rust callback context |

Success returns `bool`, true for live local-only objects, server roles, offline, or the assigned client under owner authority.

### set_net_owner

`obj:set_net_owner(peer)` · `obj.set_net_owner(ctx, peer)`

| Parameter | Type and limits |
|---|---|
| `peer` | Peer number, `u32` |
| `ctx` | Current Rust callback context |

Success returns `()`, stage assignment of a `u32` peer to an object with identity. Server or host only, ignored offline after identity validation.

### net_send

`obj:net_send(name, value, target [, options])` · `obj.net_send(ctx, name, value, target, reliable)`

| Parameter | Type and limits |
|---|---|
| `name` | UTF-8 string, at most 64 wire bytes |
| `value` | Message value within the limits below |
| `target` | Server, all or a peer number |
| `options` | Lua table, reliable by default. Rust requires a boolean |
| `ctx` | Current Rust callback context |

Success returns `()`, stage a message for scripts on the corresponding replicated object.

Rust object reads take `&Context<'_>`, writes take `&mut Context<'_>`. Lua reads on dead objects return `nil` or `false` and writes do nothing. Use a connected peer for assignment. Assigning 0 gives ownership to the server.

### Message arguments and errors

- `target` is Lua `"server"`, `"all"` or a peer number, corresponding to Rust `NetTarget::Server`, `NetTarget::All` or `NetTarget::Peer(u32)`. Clients must use the explicit server target, even for peer 0. On the server, all includes local delivery, and server or peer 0 delivers locally. Offline sends do nothing.
- `name` is a string (`&str`). Keep names within **64 UTF-8 bytes**. Script validation allows 256 bytes, but longer wire names cannot be encoded.
- `value` is one boolean, signed 64-bit integer, finite float, string, object reference, asset reference or ordered array, including nested arrays. Rust takes `&Value` with variants `Bool(bool)`, `Int(i64)`, `Float(f64)`, `String(String)`, `Object(Object)`, `Asset(String)` and `Array(Vec<Value>)`. Use dense Lua arrays. Object references carry IDs and asset references carry virtual paths. They do not transfer assets or create objects.
- Maximum depth 16 with root at 0, 1024 values including array containers, 65536 aggregate string bytes including IDs and paths. The encoded message must also fit the [transport limits](troubleshooting.md).
- Lua `options` is an optional table with boolean `reliable` defaulting to `true`. Rust requires a `bool`. Use true for ordered messages and false for replaceable updates.
- Writes during script creation, invalid arguments, client ownership changes and exceeding 4096 staged network requests per frame can fail. Lua raises an error catchable with `pcall`. Rust `NetError::Unavailable` indicates a missing host callback, `Rejected` a refused operation or state, and `InvalidInput` invalid data or target. Success does not confirm remote delivery.

### Callbacks

Define any subset on the returned Lua table or implement the corresponding `Script` methods. They return no value. The sender or remote participant is `peer`. The disconnect reason is descriptive text.

### on_peer_connected

`function Script:on_peer_connected(peer)` · `fn on_peer_connected(&mut self, ctx: &mut Context<'_>, peer: u32)`

| Argument | Supplied by the host |
|---|---|
| `peer` | Remote peer number, `u32` |
| `ctx` | Current Rust callback context |

### on_peer_disconnected

`function Script:on_peer_disconnected(peer, reason)` · `fn on_peer_disconnected(&mut self, ctx: &mut Context<'_>, peer: u32, reason: &str)`

| Argument | Supplied by the host |
|---|---|
| `peer` | Remote peer number, `u32` |
| `ctx` | Current Rust callback context |
| `reason` | String describing the disconnect |

### on_net_message

`function Script:on_net_message(peer, name, value)` · `fn on_net_message(&mut self, ctx: &mut Context<'_>, peer: u32, name: &str, value: &Value)`

| Argument | Supplied by the host |
|---|---|
| `peer` | Remote peer number, `u32` |
| `ctx` | Current Rust callback context |
| `name` | Message name string |
| `value` | Received payload, borrowed in Rust |

Global messages reach every instance implementing the callback. Object messages reach only the addressed object's instances. A callback failure counts against the sending peer and leaves the instance available. Per update, each peer gets 256 inbound messages and 512 KiB of estimated data. Excess messages are dropped. Repeated errors are rate-limited to eight log entries per source per second with summaries.

## Examples

Use the SDK new-project layout. Enable [networking](dedicated-server.md) and add the [pilot object](replication.md#single-pilot) once to `Assets/scenes/main.rvescene`. Choose one implementation and install it on both machines.

For Lua save either listing as `Assets/scripts/room.lua`. Add the first table to the scene asset list and the second under the pilot object.

```toml
[[assets]]
path = "/scripts/room.lua"
```

```toml
[[objects.lite_scripts]]
path = "/scripts/room.lua"
```

For Rust use `Scripts/src/lib.rs` with `heavy_scripts = "Scripts"` at project top level. In a fresh template keep the existing Orbit code and add `"Room" => create_room` to its existing export list. Copy the remaining definitions from one listing, merging imports. Each listing includes its own complete export for a module with only Room. Add this table under the pilot, then run `rve-build scripts game` from the project's parent.

```toml
[[objects.heavy_scripts]]
name = "Room"
```

### Connection probe

Log the mode and remote peer count. Send a disposable object ping when the client connects. The server logs the sender.

```lua
local Script = {}
function Script:on_peer_connected(peer)
  rve.log_info(rve.net.mode() .. " peers=" .. #rve.net.peers())
  rve.log_info("local=" .. rve.net.local_peer() .. " client=" .. tostring(rve.net.is_client()))
  rve.log_info("id=" .. tostring(self.object:net_id()) .. " owner=" .. tostring(self.object:is_owner())
    .. " authority=" .. tostring(self.object:has_authority()))
  if rve.net.mode() == "client" then
    self.object:net_send("ping", true, "server", {reliable = false})
  end
end
function Script:on_net_message(peer, name, value)
  if name == "ping" and value == true then
    rve.log_info("ping from " .. peer)
  end
end
return Script
```

```rust
use rve_sdk::{Context, NetMode, NetTarget, Params, Script, Value};

struct Room;
impl Script for Room {
    fn on_peer_connected(&mut self, ctx: &mut Context<'_>, _: u32) {
        if let (Ok(mode), Ok(peers)) = (ctx.net().mode(), ctx.net().peers()) {
            ctx.log_info(format!("{mode:?} peers={}", peers.len()));
            let obj = ctx.object();
            ctx.log_info(format!("local={:?} client={:?} id={:?} owner={:?} authority={:?}",
                ctx.net().local_peer(), ctx.net().is_client(), obj.net_id(ctx),
                obj.is_owner(ctx), obj.has_authority(ctx)));
            if mode == NetMode::Client {
                if let Err(e) = ctx.object().net_send(
                    ctx, "ping", &Value::Bool(true), NetTarget::Server, false
                ) {
                    ctx.log_info(e.to_string());
                }
            }
        }
    }
    fn on_net_message(&mut self, ctx: &mut Context<'_>, peer: u32, name: &str, value: &Value) {
        if name == "ping" && matches!(value, Value::Bool(true)) {
            ctx.log_info(format!("ping from {peer}"));
        }
    }
}
fn create_room(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Room))
}
rve_sdk::export_scripts! { "Room" => create_room }
```

### Single pilot and room chat

Set `max_clients = 1` under `[network]`. The server assigns the pilot to the joining client, accepts a short greeting and broadcasts a line labeled with the real sender. It takes ownership back on disconnect. Run one Room instance to avoid duplicate global replies.

```lua
local Script = {}
function Script:on_peer_connected(peer)
  if rve.net.mode() == "client" then
    rve.net.send("server", "say", "Ready")
  elseif rve.net.is_server() then
    self.object:set_net_owner(peer)
  end
end
function Script:on_net_message(peer, name, value)
  if type(value) ~= "string" then return end
  if name == "say" and rve.net.is_server() and peer ~= 0
      and #value > 0 and #value <= 120 then
    rve.net.send("all", "line", peer .. "> " .. value)
  elseif name == "line" and peer == 0 then
    rve.log_info(value)
  end
end
function Script:on_peer_disconnected(peer, reason)
  rve.log_info(peer .. " left " .. reason)
  if rve.net.is_server() and self.object:net_owner() == peer then
    self.object:set_net_owner(0)
  end
end
return Script
```

```rust
use rve_sdk::{Context, NetMode, NetTarget, Params, Script, Value};

struct Room;
impl Script for Room {
    fn on_peer_connected(&mut self, ctx: &mut Context<'_>, peer: u32) {
        let result = match ctx.net().mode() {
            Ok(NetMode::Client) => ctx.net().send(
                NetTarget::Server, "say", &Value::String("Ready".into()), true
            ),
            Ok(NetMode::Host | NetMode::Server) => ctx.object().set_net_owner(ctx, peer),
            _ => return,
        };
        if let Err(e) = result { ctx.log_info(e.to_string()); }
    }
    fn on_net_message(&mut self, ctx: &mut Context<'_>, peer: u32, name: &str, value: &Value) {
        let Value::String(text) = value else { return };
        if name == "say" && peer != 0 && ctx.net().is_server().unwrap_or(false)
            && (1..=120).contains(&text.len())
        {
            let line = Value::String(format!("{peer}> {text}"));
            if let Err(e) = ctx.net().send(NetTarget::All, "line", &line, true) {
                ctx.log_info(e.to_string());
            }
        } else if name == "line" && peer == 0 {
            ctx.log_info(text);
        }
    }
    fn on_peer_disconnected(&mut self, ctx: &mut Context<'_>, peer: u32, reason: &str) {
        ctx.log_info(format!("{peer} left {reason}"));
        let pilot = ctx.object();
        if ctx.net().is_server().unwrap_or(false)
            && pilot.net_owner(ctx).ok().flatten() == Some(peer)
        {
            if let Err(e) = pilot.set_net_owner(ctx, 0) { ctx.log_info(e.to_string()); }
        }
    }
}
fn create_room(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Room))
}
rve_sdk::export_scripts! { "Room" => create_room }
```

### One server-controlled avatar per connection

Use a single Room instance. Register a ready `prefabs/player.rveprefab` on both machines with network identity and network transform on its root. Leave `interest_radius` at zero. Reserve IDs starting with `player-` for this script. The server creates one avatar per remote client and removes it on departure. The peer number in the ID does not grant ownership.

Replace the Lua module or the `Room` implementation from the connection probe. For Rust keep the same factory and export.

```lua
local Room = {}
function Room:on_peer_connected(peer)
    if rve.net.is_server() then
        rve.spawn("prefabs/player.rveprefab", { id = "player-" .. peer })
    end
end
function Room:on_peer_disconnected(peer, reason)
    if rve.net.is_server() then
        local avatar = rve.find("player-" .. peer)
        if avatar then rve.destroy(avatar) end
    end
end
return Room
```

```rust
use rve_sdk::{Context, Script};

struct Room;

impl Script for Room {
    fn on_peer_connected(&mut self, ctx: &mut Context<'_>, peer: u32) {
        if !ctx.net().is_server().unwrap_or(false) { return; }
        let options = rve_sdk::SpawnOptions::new().id(&format!("player-{peer}"));
        if ctx.spawn("prefabs/player.rveprefab", &options).is_none() {
            ctx.log_warn(format!("Could not spawn player {peer}"));
        }
    }
    fn on_peer_disconnected(&mut self, ctx: &mut Context<'_>, peer: u32, _: &str) {
        if !ctx.net().is_server().unwrap_or(false) { return; }
        if let Some(avatar) = ctx.find(&format!("player-{peer}")) {
            if !avatar.destroy(ctx, 0.0) { ctx.log_warn("Avatar removal refused"); }
        }
    }
}
```

## Pitfalls

Clients cannot spawn prefabs containing any network identity locally. A heavy prefab can fail this check when loading finishes. Request a spawn from the server and validate the request there. Use `is_owner()` for ownership checks because an unknown client number also reads as zero.

## See also

[Replication](replication.md) · [Transport and troubleshooting](troubleshooting.md)
