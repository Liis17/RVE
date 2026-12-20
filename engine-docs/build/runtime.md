# Player and server

The player opens a game window. The dedicated server runs headless and requires `[network] enabled = true`. Substitute the packaged game executable for `rve-player` when testing a distribution.

## Reference

```text
rve-player [--project DIR] [--scripts FILE] [--frames N] [--debug-view MODE]
           [--host [--host-addr ADDRESS] | --connect ADDRESS (--server-fingerprint HEX | --insecure-no-pin)]
           [--server-key FILE] [--password-file FILE]
           [--editor-ipc] [--save-path FILE] [--prefab-catalog FILE]
rve-server [--project DIR] [--scripts FILE] [--frames N] [--bind ADDRESS]
           [--server-key FILE] [--password-file FILE]
```

| Option | Behavior when supplied or omitted |
|---|---|
| `--project DIR` | Read loose project files. Without it use the [distribution layout](distribution.md). |
| `--scripts FILE` | Explicit compiled Rust script library, relative to the working directory or absolute. Overrides packaged lookup. Loose projects have no automatic lookup. Use `rve-build run` to build and pass it. |
| `--frames N` | Positive u64. Stop after N successful presentations or N headless updates. Otherwise run until stopped. |
| `--debug-view MODE` | Development player with `--project` only. Default `lit`. Alternatives `wireframe`, `normals`, `overdraw`, `lod`, `cascades`. Developer console support is built into development and debug players. There is no console CLI switch. |
| `--editor-ipc` | Editor-controlled Play. Wait for editor startup instructions and report logs and exit status. Requires `--project`. Leave off for an ordinary launch. |
| `--save-path FILE`, `--prefab-catalog FILE` | Player with `--project` only. Override the user save location and project heavy prefab list respectively, for example with Play session snapshots. |
| `--host`, `--connect ADDRESS` | Player defaults to offline. Choose one for a listen server or a client. Network modes require an enabled project. |
| `--host-addr ADDRESS`, `--bind ADDRESS` | Listen address for `--host` and dedicated server respectively. Default all IPv4 interfaces on the project port. Use numeric IP and port, e.g. `127.0.0.1:7777` or `[::1]:7777`. |
| `--server-key FILE` | Host or server only. Load or create a persistent identity here. Default ephemeral identity. |
| `--server-fingerprint HEX`, `--insecure-no-pin` | With `--connect` select exactly one. Supply 64 hex digits in either case to pin the server identity. Disabling pinning is for isolated testing. |
| `--password-file FILE` | Network mode only. Read the room password from a file before considering editor input or `RVE_NET_PASSWORD`. Trailing CR and LF bytes are removed. An empty password file is an error. Without a password source the room has no password. |

### Exit status

| Code | Meaning |
|---|---|
| 0 | Normal shutdown, frame limit reached or successful activation of an existing instance. |
| 1 | OS, socket bind, runtime, window, renderer, worker or shutdown failure. |
| 2 | Bad or repeated arguments, invalid layout, project, bootstrap, resources, scene, icon, network configuration or initial script load. |
| 3 | Unmet system requirements or Vulkan device checks. The player can also display a system dialog. |
| 4 | A running instance could not be activated. |

Read stderr for diagnostics. A headless server has no window or Vulkan presentation requirement.

### Crash reports

Look in `Logs/` under the loose project, beside the packaged executable or beside the macOS app. If unavailable the runtime tries `Logs/` next to the user save file. A panic can write `crash-YYYYMMDD-HHMMSS-PID-N.txt` (UTC, up to eight reports per process) with version, role, project, thread, message, location, backtrace and up to 200 recent log lines when available.

The companion crash monitor can write `crash-YYYYMMDD-HHMMSS-PID.dmp` on native crashes. Missing monitor or unwritable storage can leave a warning and no dump. Retention targets 20 crash files with a ten-second grace period. Copy relevant files promptly and review them for private data before sharing.

## Examples

For an exported Windows game named Orbit and a network-enabled combined build in `Bundle/`, test each executable separately.

```sh
./Bundle/Orbit.exe --frames 120
./Bundle/rve-server.exe --bind 127.0.0.1:7777 --frames 120
```

For local multiplayer, start the server in one terminal from the parent of `Bundle/`. Keep the generated key outside the export.

```sh
./Bundle/rve-server.exe --bind 127.0.0.1:7777 --server-key local.key
```

In another terminal connect a test client on loopback. After stopping both processes, try the player as the host.

```sh
./Bundle/Orbit.exe --connect 127.0.0.1:7777 --insecure-no-pin
./Bundle/Orbit.exe --host --host-addr 127.0.0.1:7777
```

## Pitfalls

Do not use an unpinned connection for public play. Use matching game versions and scenes on both ends. For a reproducible crash, record the command, game version and exit code alongside any reports.

## See also

[Networking](../networking/README.md) · [Console](../console/README.md) · [Builder commands](builder.md)
