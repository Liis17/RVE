# Networking

Inspect roles, route messages and manage replicated object ownership.

## Reference

`rve.net.mode() → string` returns offline, host, server or client. `rve.net.is_server() → boolean` includes offline, host and server. `rve.net.is_client() → boolean` includes host and client. `rve.net.local_peer() → integer`, `rve.net.peers() → integer[]` report peer IDs (unsigned 32-bit).

`rve.net.send(target,name,value,options?)` sends a global message. `object:net_send(name,value,target,options?)` addresses a network object. Target is `"server"`, `"all"` or a peer ID. Options default to `{reliable=true}`. Use [message values](lifecycle.md). Invalid targets, values or reliability types raise errors. Clients can target only `"server"`. Offline sends do nothing. A staged send does not confirm delivery. The outgoing request budget is 4096 per frame. Inbound limits per peer are 256 messages and 512 KiB.

`object:net_id() → integer?`, `object:net_owner() → integer?` return nil for unavailable identity or owner. `object:is_owner() → boolean`, `object:has_authority() → boolean` inspect local rights. `object:set_net_owner(peer)` requests ownership assignment. Clients cannot assign owners. The object needs a network identity. Dead objects ignore ownership and send requests.

`on_net_message(peer,name,value)` receives a payload with sender peer and string name. `on_peer_connected(peer)`, `on_peer_disconnected(peer,reason)` report membership and a string disconnect reason.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
