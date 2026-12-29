# Replication

Use network identity for shared object lifetime and addressing. Add network transform for motion. Send other gameplay state explicitly with [script messages](scripting-network.md).

## Concepts

Each machine loads its own scene and prefab assets. Scene objects with identity have stable network numbers derived from object IDs. A collision fails scene validation. Rename one object consistently across builds. Server-spawned objects use a separate range of numbers.

When a peer joins, the server sends a snapshot including visible spawns, ownership, poses and scene deletions. Subsequent spawn, despawn and ownership changes travel reliably. While a heavy prefab loads, the client tracks ownership of the root and its children, including nested spawns waiting for a parent. It applies the initial child pose before buffered state from the same appearance. Despawning the root cancels pending creation. Messages sent earlier in the game are not replayed to late joiners. Send current scores or inventory explicitly when a peer joins.

## Reference

Add these optional tables after the corresponding `[[objects]]` entry in a scene or prefab. Unknown fields and invalid values fail loading. A transform requires identity.

### [objects.network_identity]

| Table and field | Default | Contract |
|---|---|---|
| `network_identity.authority` | `"server"` | `"server"` accepts server motion only. `"owner"` also accepts transform updates from the peer assigned by the server. |
| `network_identity.always_relevant` | `false` | Boolean. Keep this spawn root visible regardless of observer distance. |

### [objects.network_transform]

| Table and field | Default | Contract |
|---|---|---|
| `network_transform.sync_position` | `true` | Boolean. Include position. |
| `network_transform.sync_rotation` | `true` | Boolean. Include rotation. |
| `network_transform.sync_scale` | `false` | Boolean. Include scale. |
| `network_transform.send_rate_hz` | `20` | Integer 1–60, requested update frequency, subject to network ticks and traffic limits |
| `network_transform.interpolate` | `true` | Boolean. Smooth remote samples or use the latest pose directly. |
| `network_transform.interpolation_delay_ms` | `100` | Integer 0–1000, extra playback delay on top of average network delay |
| `network_transform.snap_distance` | `5.0` | Positive finite world distance. A larger position jump clears interpolation history. |

The server retains authority even when an owner is assigned. An owner can also be assigned under `"server"` for visibility or gameplay purposes. Ownership alone grants no permission to execute a gameplay request. Gate local movement with `has_authority` and check the sender of every request.

### Position encoding in protocol 4

Both the transport and replication messages require version 4. Upgrade clients and servers together. For rollback, restore matching builds on both sides along with compatible script modules and SDK. The handshake compares the exact bits of the configured `position_step`. Scene identity hashes exclude positions.

The position mask uses bits 3 and 4 for one encoding across all three local axes. The table shows bit 4 first. Integers and floats use big-endian byte order.

| Bits | Bytes | Sender selection |
|---|---:|---|
| 00 | 9 | Three signed 24-bit values with magnitude up to 8,388,607 |
| 01 | 12 | Three signed 32-bit values with magnitude up to 2,147,483,647 when the step exceeds 2⁻¹⁵ m |
| 10 | 24 | Three signed sector numbers and three single-precision offsets in [−512, 512) metres |
| 11 | 12 | Legacy finite single-precision positions outside the sector range |

The sender tries the integer forms in order. It divides metres by the negotiated `f32` step in double precision and rounds halfway values away from zero. Integer encoding contributes at most half a step per axis before storage rounding. Around ±10,000 km allow another 0.00002 m per axis. Sector parts preserve the stored position. They trigger a delta after any axis moves more than half a step from the last position accepted by the outgoing queue for that peer. Smaller changes accumulate. Movement below the resolution of the stored offset can be lost.

Each state packet fits in 1,000 bytes including a 14-byte header. The version and tag take one byte each, followed by the server tick (u32) and snapshot generation (u64). A packet holds up to 27, 25 or 19 complete poses for 9, 12 or 24 position bytes. Interpolation, snap distance and interest tests use relative differences before conversion to single precision.

Server updates identify the latest snapshot generation issued before transmission. An update tagged with generation G follows snapshot G. The client tracks this order separately for position, rotation and scale, including during prefab loading. A delayed snapshot can correct an older position while preserving a newer rotation. This ordering works when ticks coincide or wrap. A new owner starts from the latest received state.

Rotation interpolation takes the short path. The client keeps up to 32 samples per object. Periodic keyframes refresh state approximately once per second.

### Snapshot recovery

Each attempt has a new generation. Chunks use up to 60 KiB each, including an 18-byte header with version, tag, generation, zero-based index and payload length. The final message carries the generation and chunk count. Even an empty snapshot includes one chunk.

The client applies valid chunks in order as they arrive. It waits for a matching end and a complete sequence before applying scene deletions or removing objects absent from the snapshot. A gap, duplicate chunk or decoding error invalidates the attempt. Only a complete sequence advances the confirmed generation. A damaged generation number in a partial reply or a stray end message cannot block the next valid snapshot. Previously applied poses and spawns can remain visible until the next successful snapshot.

If a snapshot or a spawn cannot be sent, the server retries the snapshot for the affected peer. New spawns for that peer wait for the snapshot to enter the reliable queue so that parents arrive first. While waiting for recovery, the client skips spawns with missing parents. A failed creation, including a deferred spawn, requests recovery. Two consecutive creation failures disconnect the client. The client combines recovery requests and retries at intervals of at least five seconds until a complete reply arrives. The server counts more frequent requests as protocol errors.

### Spawns and interest

Spawn a prefab on the server with identity on its root. Its parent, if present, must already be replicated. Include identity on children requiring individual network addresses. Keep prefab paths within 512 bytes, spawn IDs within 64 bytes and network children within 1024 per root. An invalid parent or overlong prefab path prevents replication. Larger child lists can be truncated.

A positive `interest_radius` filters spawned subtrees per peer. Scene objects remain visible. Objects owned by the peer act as observers. A root enters within radius R of any observer and leaves beyond 1.1 R from all observers. Without observers, distance alone reveals nothing. Owned and always-relevant roots stay visible along with required ancestors. Nested roots need a visible parent.

Leaving removes the local copy. Returning creates a new appearance with a new epoch, so delayed packets from previous appearances are discarded. Object messages follow visibility. Global messages do not. Interest controls traffic and does not authorize actions.

## Examples

Append either example to your existing startup `.rvescene`, preserving its camera. Run the same scene on host and client.

### Server-controlled platform

```toml
[[objects]]
id = "platform"
[objects.network_identity]
[objects.network_transform]
```

Move the platform on the server. Clients smooth its position and rotation and retain local scale.

### Single pilot

```toml
[[objects]]
id = "pilot"
[objects.network_identity]
authority = "owner"
[objects.network_transform]
sync_position = true
sync_rotation = true
sync_scale = true
send_rate_hz = 30
interpolate = true
interpolation_delay_ms = 75
snap_distance = 3.0
```

Use the [pilot example](scripting-network.md#single-pilot-and-room-chat) on this object. For a shared beacon prefab, put the following tables under its existing root object before spawning it on the server.

```toml
[objects.network_identity]
always_relevant = true
[objects.network_transform]
sync_rotation = false
interpolate = false
```

### Move only on the authority

Attach either script to the platform using the [network scripting setup](scripting-network.md#examples). Replace the Lua module or the Rust `Room` implementation. This moves along the local X axis at one unit per second.

```lua
return { on_update = function(self, dt)
    if self.object:has_authority() then
        local p = self.transform.position
        p.x = p.x + dt
    end
end }
```

```rust
use rve_sdk::{Context, Script};

struct Room;

impl Script for Room {
    fn on_update(&mut self, ctx: &mut Context<'_>, dt: f32) {
        if ctx.object().has_authority(ctx).unwrap_or(false) {
            ctx.transform.position[0] += dt;
        }
    }
}
```

## Pitfalls

Owner-driven movement allows an untrusted client to influence the shared pose. Keep competitive movement server-controlled and send input requests. Replication does not automatically synchronize arbitrary script fields, physics simulation or game rules.

Clients do not simulate [joints](../physics/joints.md) of objects with a network transform. They receive the poses from the server. A joint break is not replicated, so `on_joint_break` runs only on the server. Send a message if clients must react.

The [spline](../scenes/splines.md) component is not replicated. Each machine loads it from its own scene, so a script that changes a spline must do so on every machine or send the change in a message. The same applies to [ribbons and trails](../scenes/ribbons.md): run the script that adds trail points on every client that must see them.

## See also

[Project setup](dedicated-server.md) · [Transport limits](troubleshooting.md)
