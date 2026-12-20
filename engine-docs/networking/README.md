# Networking

RVE connects game clients to one authoritative server over UDP. Start with a matching project and scene on each machine.

## Concepts

Use a listen server for a playable host or a dedicated server for a headless room. Each client loads its own assets. Replication synchronizes selected objects and transforms.

## Reference

### Setup and operation

- [Project setup and dedicated server](dedicated-server.md) covers settings, Play, packaging, launch commands and shutdown.
- [Replication](replication.md) explains identity, authority, visibility and transform smoothing.
- [Network scripting](scripting-network.md) lists the Lua and Rust APIs and shows connection and chat handlers.
- [Transport and troubleshooting](troubleshooting.md) explains connection security, delivery guarantees, limits and recovery.

## Examples

In `game/project.rveproject` enable a local room.

```toml
[network]
enabled = true
```

Check server startup, then run a longer session with a persistent identity. Use the fingerprint printed by the second command as described in [Persistent room](dedicated-server.md#persistent-room).

```sh
rve-server --project game --bind 127.0.0.1:7777 --frames 30
```

```sh
rve-server --project game --bind 127.0.0.1:7777 --server-key room.key
```

## Pitfalls

Enabling networking leaves an ordinary player launch offline. Choose a role explicitly. Keep the private key outside the game package.

## See also

[Scripting](../scripting/README.md) · [Network diagnostics](troubleshooting.md)
