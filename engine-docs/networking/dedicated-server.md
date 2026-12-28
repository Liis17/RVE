# Project setup and dedicated server

Enable networking in the project, then choose a role each time you launch the game. Deploy or roll back clients and servers together. [Protocol 4](replication.md#position-encoding-in-protocol-4) rejects version 3 peers at the handshake.

## Concepts

A listen server runs the game and accepts remote clients. A dedicated server runs the scene, physics and scripts without a window, GPU probe, rendering, gamepad devices or audio output. Its background script rate follows `network.tick_hz`. Keep authoritative logic independent of rendering and local input.

## Reference

### [network]

All keys in the optional `[network]` table of `project.rveproject` are optional. Invalid ranges fail project validation even when networking is disabled.

| Key | Default | Accepted value and effect |
|---|---|---|
| `enabled` | `false` | Boolean. Required for Host, Client and dedicated runs. A player without network flags stays offline. |
| `port` | `7777` | Integer 1–65535, default UDP listening port |
| `max_clients` | `8` | Integer 1–64, remote client slots |
| `tick_hz` | `30` | Integer 1–240, network ticks per second |
| `timeout_ms` | `10000` | Integer 1000–120000, established connection timeout in milliseconds |
| `position_step` | `0.01` | Number 0.00001–1.0, position quantization step in world units |
| `interest_radius` | `0.0` | Finite nonnegative world distance. Zero disables filtering of spawned subtrees. |

### Launch options

```text
rve-server [--project DIR] [--scripts PATH] [--frames N] [--bind IP:PORT] [--server-key FILE] [--password-file FILE]
rve-player --host [--host-addr IP:PORT] [--server-key FILE] [--password-file FILE]
rve-player --connect IP:PORT (--server-fingerprint HEX | --insecure-no-pin) [--password-file FILE]
```

The player also accepts the common project, scripts and frame options. Supply each option once. Unknown options, missing values and incompatible combinations fail argument parsing.

### --project

| Syntax | Value, default and restrictions |
|---|---|
| `--project DIR` | Use a development project directory. Omit for the packaged layout. |

### --scripts

| Syntax | Value, default and restrictions |
|---|---|
| `--scripts PATH` | Override the game’s heavy script dynamic library path. Otherwise use the project or package layout. |

### --frames

| Syntax | Value, default and restrictions |
|---|---|
| `--frames N` | Positive unsigned 64-bit count. Stop after N script ticks on the server or frames on the player. Default unlimited. |

### --bind

| Syntax | Value, default and restrictions |
|---|---|
| `--bind IP:PORT` | Override `0.0.0.0` and the project port on the dedicated server or listen server respectively. Use numeric addresses such as `127.0.0.1:7777` or `[::1]:7777`. |

### --host-addr

| Syntax | Value, default and restrictions |
|---|---|
| `--host-addr IP:PORT` | Override `0.0.0.0` and the project port on the dedicated server or listen server respectively. Use numeric addresses such as `127.0.0.1:7777` or `[::1]:7777`. |

### --host

| Syntax | Value, default and restrictions |
|---|---|
| `--host` | Mutually exclusive player roles. Connect requires a destination with port and exactly one trust option. |

### --connect

| Syntax | Value, default and restrictions |
|---|---|
| `--connect IP:PORT` | Mutually exclusive player roles. Connect requires a destination with port and exactly one trust option. |

### --server-key

| Syntax | Value, default and restrictions |
|---|---|
| `--server-key FILE` | Host (`rve-player --host`) or dedicated server only. Read a 32-byte private key or create the file if absent. Without it a fresh identity is generated each run. |

### --server-fingerprint

| Syntax | Value, default and restrictions |
|---|---|
| `--server-fingerprint HEX` | Client only. Pin the 64 hexadecimal digits logged by the server. Obtain them through a trusted channel. |

### --insecure-no-pin

| Syntax | Value, default and restrictions |
|---|---|
| `--insecure-no-pin` | Client only. Skip identity pinning for isolated tests. |

### --password-file

| Syntax | Value, default and restrictions |
|---|---|
| `--password-file FILE` | Network runs only. Read room password bytes, stripping trailing CR/LF. Overrides `RVE_NET_PASSWORD`. Empty supplied passwords fail. Omit both sources for no password. |

### quit

```text
quit
```

Type `quit` on its own line on server stdin for orderly shutdown. Surrounding whitespace is allowed. Ctrl+C can interrupt the process. Normal completion returns 0, runtime failures such as UDP bind or thread startup errors return 1, and invalid arguments, project or script loading errors and disabled networking return 2.

### Editor and packaging

In editor Play choose Offline, Host or Client. Host uses the project port when the port field is blank. Client needs a numeric address with port and either the fingerprint or insecure mode. Enter the same optional room password on both ends. Use the Host session fingerprint for the current run.

`rve-build build DIR --output OUT` includes the player by default. Add `--with-server` for both programs or `--server-only` for a dedicated package without the player. Repeated or combined server switches are errors. Packaging does not enable networking in the project.

## Examples

### Local smoke test

Add this table once to `game/project.rveproject` in an existing game.

```toml
[network]
enabled = true
```

From its parent directory run the first command in one terminal and the second in another while the server is active. Use SDK executables on PATH and a project with its scripts built.

```sh
rve-server --project game --bind 127.0.0.1:7777 --frames 1800
rve-player --project game --connect 127.0.0.1:7777 --insecure-no-pin
```

For a listen server run `rve-player --project game --host --host-addr 127.0.0.1:7777` instead of the first command. Use another machine with a reachable bind address if the game restricts multiple player instances.

### Persistent room

Replace the table for a 16-client game. Give each player an owned observer as explained in [Replication](replication.md).

```toml
[network]
enabled = true
port = 9100
max_clients = 16
tick_hz = 60
timeout_ms = 15000
position_step = 0.005
interest_radius = 80.0
```

Create a nonempty private `room.txt` outside the project on both machines. Build into separate output directories. The following PowerShell launch uses development projects on both machines so the commands also work before distribution.

```powershell
rve-build build game --output full --with-server
rve-build build game --output dedicated --server-only
rve-server --project game --server-key room.key --password-file room.txt
```

On the client enter the server IP and verified fingerprint at the prompts.

```powershell
$ip = Read-Host "Server IPv4 address"
$pin = Read-Host "Verified server fingerprint"
rve-player --project game --connect "${ip}:9100" --server-fingerprint $pin --password-file room.txt
```

## Pitfalls

The default bind exposes all IPv4 interfaces. Restrict it for local tests. Never ship the server key or password in game assets. Keep the key across deployments or distribute the new fingerprint before switching servers.

## See also

[Transport and troubleshooting](troubleshooting.md)
