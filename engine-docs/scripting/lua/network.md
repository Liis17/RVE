# Networking

Inspect roles, route messages and manage replicated object ownership.

## Concepts

Use global messages for session events. Address an object when the receiver needs a replicated identity. A host can execute both client and server branches.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/network.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

`rve.net.mode() → string` returns offline, host, server or client. `rve.net.is_server() → boolean` includes offline, host and server. `rve.net.is_client() → boolean` includes host and client. `rve.net.local_peer() → integer`, `rve.net.peers() → integer[]` report peer IDs (unsigned 32-bit).

`rve.net.send(target,name,value,options?)` sends a global message. `object:net_send(name,value,target,options?)` addresses a network object. Target is `"server"`, `"all"` or a peer ID. Options default to `{reliable=true}`. Use [message values](lifecycle.md). Invalid targets, values or reliability types raise errors. Clients can target only `"server"`. Offline sends do nothing. A staged send does not confirm delivery. The outgoing request budget is 4096 per frame. Inbound limits per peer are 256 messages and 512 KiB.

`object:net_id() → integer?`, `object:net_owner() → integer?` return nil for unavailable identity or owner. `object:is_owner() → boolean`, `object:has_authority() → boolean` inspect local rights. `object:set_net_owner(peer)` requests ownership assignment. Clients cannot assign owners. The object needs a network identity. Dead objects ignore ownership and send requests.

`on_net_message(peer,name,value)` receives a payload with sender peer and string name. `on_peer_connected(peer)`, `on_peer_disconnected(peer,reason)` report membership and a string disconnect reason.

| Message field | Type | Default | Meaning |
|---|---|---|---|
| reliable | boolean | true | Request reliable transport |

For replicated objects, offline, host and server have authority. A client needs owner authority configured on the object and a known owner matching its local peer ID.

## Reference

### rve.net.mode

`rve.net.mode()`

No parameters.

Returns the session mode string. No network connection is required to inspect the role.

```lua
local S = {}
function S:on_start()
  rve.log(rve.net.mode())
end
return S
```

### rve.net.is_server

`rve.net.is_server()`

No parameters.

Returns true for offline, host and server. No network connection is required to inspect the role.

```lua
local S = {}
function S:on_start()
  rve.log(rve.net.is_server())
end
return S
```

### rve.net.is_client

`rve.net.is_client()`

No parameters.

Returns true for host and client. No network connection is required to inspect the role.

```lua
local S = {}
function S:on_start()
  rve.log(rve.net.is_client())
end
return S
```

### rve.net.local_peer

`rve.net.local_peer()`

No parameters.

Returns the local numeric peer ID. No network connection is required to inspect the role.

```lua
local S = {}
function S:on_start()
  rve.log(rve.net.local_peer())
end
return S
```

### rve.net.peers

`rve.net.peers()`

No parameters.

Returns an array of peer IDs. No network connection is required to inspect the role.

```lua
local S = {}
function S:on_start()
  for _,id in ipairs(rve.net.peers()) do rve.log(id) end
end
return S
```

### rve.net.send

`rve.net.send(target, name, value, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| target | string or integer | Required | server, all or unsigned 32-bit peer ID |
| name | string | Required | Up to 256 bytes |
| value | message | Required | Serializable message value |
| options | table | Reliable delivery requested | Boolean reliable |

Queues a global message and returns nothing. Offline sends have no effect. Invalid routing, payloads or exceeded request budgets raise an error.

```lua
local S = {}
function S:on_start()
  rve.net.send("server","ping",1,{reliable=true})
end
return S
```

### object:net_id

`self.object:net_id()`

No parameters.

Returns the replicated object ID. Missing identity yields nil for IDs or false for predicates.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:net_id())
end
return S
```

### object:net_owner

`self.object:net_owner()`

No parameters.

Returns the owning peer ID or nil when unowned. Missing identity yields nil for IDs or false for predicates.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:net_owner())
end
return S
```

### object:is_owner

`self.object:is_owner()`

No parameters.

Returns whether the local peer owns this object. Missing identity yields nil for IDs or false for predicates.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:is_owner())
end
return S
```

### object:has_authority

`self.object:has_authority()`

No parameters.

Returns whether the local side has authority. A live object without network identity returns true. A dead object returns false.

```lua
local S = {}
function S:on_start()
  rve.log(self.object:has_authority())
end
return S
```

### object:net_send

`self.object:net_send(name, value, target, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Up to 256 bytes |
| value | message | Required | Serializable message value |
| target | string or integer | Required | server, all or unsigned 32-bit peer ID |
| options | table | Reliable delivery requested | Boolean reliable |

Queues an object message and returns nothing. Dead objects ignore requests. Invalid permissions or missing network identity can raise an error.

```lua
local S = {}
function S:on_start()
  if self.object:net_id() then self.object:net_send("ping",1,"server") end
end
return S
```

### object:set_net_owner

`self.object:set_net_owner(peer)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| peer | integer | Required | 0–4294967295 |

Requests a new owner and returns nothing. Dead objects ignore requests. Invalid permissions or missing network identity can raise an error.

```lua
local S = {}
function S:on_start()
  if rve.net.is_server() and self.object:net_id() then self.object:set_net_owner(rve.net.local_peer()) end
end
return S
```

### on_net_message

`S:on_net_message(peer, name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| peer | integer | Required | 0–4294967295 |
| name | string | Required | Up to 256 bytes |
| value | message | Required | Serializable message value |

Receives the sender, message name and decoded payload. The engine ignores return values.

```lua
local S = {}
function S:on_net_message(peer, name, value)
  rve.log(peer,name,value)
end
return S
```

### on_peer_connected

`S:on_peer_connected(peer)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| peer | integer | Required | 0–4294967295 |

Reports a joining peer. The engine ignores return values.

```lua
local S = {}
function S:on_peer_connected(peer)
  rve.log("Joined",peer)
end
return S
```

### on_peer_disconnected

`S:on_peer_disconnected(peer, reason)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| peer | integer | Required | 0–4294967295 |
| reason | string | Required | Disconnect description |

Reports the departing peer and reason. The engine ignores return values.

```lua
local S = {}
function S:on_peer_disconnected(peer, reason)
  rve.log(peer,reason)
end
return S
```

## Examples

Save as `Assets/scripts/network1.lua` and attach [as a lite script](lifecycle.md). Inspect network role.

```lua
local S = {}
function S:on_start()
  rve.log(rve.net.mode(),rve.net.local_peer())
end
return S
```

Save as `Assets/scripts/network2.lua` and attach [as a lite script](lifecycle.md). Attach once on each side of a network session.

```lua
local S = {}
function S:on_start()
  if rve.net.mode() == "client" then rve.net.send("server","ping",1) end
end
function S:on_net_message(peer,name,value)
  if rve.net.is_server() and name == "ping" then
    rve.net.send(peer,"pong",value)
  elseif name == "pong" then rve.log("Reply",peer) end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        match ctx.net().local_peer() {
            Ok(id) => ctx.log_info(format!("Peer {id}")),
            Err(e) => ctx.log_warn(e.to_string()),
        }
    }
}
```

## Pitfalls

Treat the sender ID supplied by the callback as the source of the message. Check ownership before acting on a request. Keep peer IDs separate from object IDs.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
