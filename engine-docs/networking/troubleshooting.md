# Transport and troubleshooting

Use the server log, connection callbacks and peer list to distinguish startup failures from dropped gameplay messages.

## Concepts

The client contacts the UDP listener, returns a short-lived address cookie and negotiates session keys. RVE checks protocol and network scene compatibility. The handshake uses X25519 key agreement and an Ed25519 server identity. The client checks the configured fingerprint before sending a password proof. Session traffic uses ChaCha20-Poly1305 with replay protection. Encryption without pinning leaves the server identity unverified.

A room password controls admission. Treat connected peers as untrusted. Validate message names, types, sizes, allowed actions and rates against server state. Use the callback sender for identity. A client-supplied player number is just data.

## Reference

| Traffic | Delivery |
|---|---|
| Object lifecycle and snapshots | Reliable, ordered, with retransmission and fragmentation |
| Reliable script messages | Separate ordered RPC channel. Ordering across channels is not guaranteed. |
| Transform state | Sequenced, stale updates discarded, no retransmission of individual lost updates |
| Unreliable script messages | Best effort, no ordering guarantee or fragmentation |

UDP datagrams are capped at 1200 bytes. Keep unreliable encoded messages within 1000 bytes and reliable ones within 65536 bytes including metadata. Snapshots split into chunks up to 60 KiB. A successful send call only stages work. Disconnection, serialization limits and congestion can still prevent delivery.

| Symptom | Check |
|---|---|
| No connection | Check UDP routing, firewall, numeric address, listener and capacity. Handshake retries are spaced 250 ms apart with a 5-second deadline. Up to 256 incomplete sessions are held, at most four per IP limit key. |
| Wrong password or temporarily blocked | Verify file contents and environment fallback. Five authentication failures trigger throttling with backoff up to 60 seconds. Avoid tight reconnect loops. |
| Protocol or scene rejection | Match game versions, network components and object IDs. Formatting, object order and objects without network components do not affect the network scene hash. A matching hash does not verify every asset. |
| Idle disconnect | Keepalives use a 500 ms interval. Check `timeout_ms` and sustained packet loss. On server loss the client goes offline, retains last known objects and cancels pending network spawns. Restart with `--connect` to join again. |
| Missing object messages | Check identity and visibility. Messages ahead of creation can wait in a queue of 256 messages or 256 KiB. Oldest entries drop under pressure. Dead or unknown targets receive nothing. |
| Missing spawns | Verify prefab availability and replicated parent. A refused spawn triggers resynchronization. Repeated refusal can disconnect the client. |
| Disconnect during bursts | Reduce sends. Reliable retry backlog is limited to 4 MiB per peer. A stalled peer can be disconnected. A peer accumulating 32 faults in 10 seconds can also be disconnected. |

## Examples

### Check startup in isolation

With networking enabled, run `rve-server --project game --bind 127.0.0.1:7777 --frames 30`. Expect a normal exit after 30 script ticks. Resolve project or bind errors before testing a remote client.

### Diagnose a changed fingerprint

Restart the trusted server with `rve-server --project game --server-key room.key` from the original key directory. Compare the logged fingerprint with the expected one. If the key was deliberately rotated, verify the replacement through a trusted channel and follow the [pinned client example](dedicated-server.md#persistent-room). Do not disable pinning to suppress a mismatch.

## See also

[Network scripting](scripting-network.md) · [Replication](replication.md)
