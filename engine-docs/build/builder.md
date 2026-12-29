# Builder commands

Run `rve-build` from a shell with the SDK tool directory on your search path. Supply project directories, never the manifest filename.

## Concepts

Check the saved project first. Run it against loose files to test scripts. Export into a new directory and test that copy too. A build targets the host platform.

## Reference

The shell examples show successful exit status after each command. Use independent fresh destinations. The SDK assembly examples require the distributor environment. For example, help starts with `Usage:` and the first line of a successful scene explanation is


```text
/scenes/main.rvescene → архив base
```

### `rve-build --help`

`rve-build -h | --help`

Print usage and exit successfully.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `-h, --help` | switch | off | Print usage alone |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build --help
printf "status=%s\n" "$?"
# status=0
rve-build -h
printf "status=%s\n" "$?"
# status=0
```

### `rve-build check`

`rve-build check PROJECT`

Validate project and reachable assets, print project, scene, asset and per-archive counts. No export, Rust compilation, player build or Vulkan test. Does not generally verify Windows DLLs. Acoustic probes require a valid Steam Audio library even for this check. For scenes with `[navigation]`, Check validates collision models and terrain chunks and computes the mesh input hash. Check and Explain plan the same [terrain files](archives.md#terrain-data) as a graphical build without baking navigation, generating far files or updating caches.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `PROJECT` | directory | required | Saved project root |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build check Orbit
printf "status=%s\n" "$?"
# status=0
rve-build check Arena
printf "status=%s\n" "$?"
# status=0
```

### `rve-build explain`

`rve-build explain PROJECT VIRTUAL_PATH`

Print archive, assignment reason and shortest reference chains to the supplied virtual path from build roots. An excluded path is an input error.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `PROJECT` | directory | required | Saved project root |
| `VIRTUAL_PATH` | string | required | Included asset path |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build explain Orbit /scenes/main.rvescene
printf "status=%s\n" "$?"
# status=0
rve-build explain Arena /models/cube.fbx
printf "status=%s\n" "$?"
# status=0
```

### `rve-build scripts`

`rve-build scripts PROJECT`

Build the project's Rust dynamic library in debug mode and check script uses. Prints the resulting path or a blank line without a Rust crate.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `PROJECT` | directory | required | Saved project root |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build scripts Orbit
printf "status=%s\n" "$?"
# status=0
rve-build scripts Arena
printf "status=%s\n" "$?"
# status=0
```

### `rve-build run`

`rve-build run PROJECT [-- PLAYER_ARGS...]`

Prepare the project, build Rust scripts and launch the development player with `--project` and the resulting `--scripts` path when applicable. Pass extra player arguments after a separate `--`. Returns the player's exit status.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `PROJECT` | directory | required | Saved project root |
| `--` | separator | absent | Remaining arguments go to player |

Exit 0 on success, 1 on operational failure, 2 on invalid input. Player status propagates.

```sh
rve-build run Orbit -- --frames 60
printf "status=%s\n" "$?"
# status=0
rve-build run Arena -- --frames 120 --debug-view normals
printf "status=%s\n" "$?"
# status=0
```

### `rve-build build`

`rve-build build PROJECT --output DIR [--debug] [--vulkan-sdk DIR] [--with-server | --server-only] [--compression none|lz4|zstd]`

Package runtime files, compiled scripts and archives. Defaults to release player only.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `PROJECT` | directory | required | Saved project root |
| `--output` | directory | required | New destination |
| `--debug` | switch | off | Debug profile |
| `--compression` | enum | zstd | none, lz4 or zstd |
| `--with-server, --server-only` | switches | off | Mutually exclusive |
| `--vulkan-sdk` | directory | automatic | macOS Vulkan SDK |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build build Orbit --output Release
printf "status=%s\n" "$?"
# status=0
rve-build build Arena --output Combined --with-server --compression lz4
printf "status=%s\n" "$?"
# status=0
```

### `rve-build sdk`

`rve-build sdk --output DIR (--rust-toolchain DIR | --no-rust-toolchain) [--vulkan-sdk DIR]`

SDK assembly for engine distributors. Requires an engine checkout with build tools. An installed SDK cannot rebuild itself.

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--output` | directory | required | New destination |
| `--rust-toolchain` | directory | exclusive choice | Rust installation |
| `--no-rust-toolchain` | switch | exclusive choice | Omit Rust |
| `--vulkan-sdk` | directory | automatic | macOS Vulkan SDK |

Exit 0 on success, 1 on operational failure, 2 on invalid input.

```sh
rve-build sdk --output SDK --no-rust-toolchain
printf "status=%s\n" "$?"
# status=0
rve-build sdk --output Full --rust-toolchain ../rust
printf "status=%s\n" "$?"
# status=0
```

### `--output DIR`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--output DIR` | argument | required | New export directory |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport0
echo "$?"  # 0
rve-build build Arena --output ArenaExport0
echo "$?"  # 0
```

### `--debug`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--debug` | switch | off | Debug binaries |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport1 --debug
echo "$?"  # 0
rve-build build Arena --output ArenaExport1 --debug
echo "$?"  # 0
```

### `--with-server`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--with-server` | switch | off | Include server |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport2 --with-server
echo "$?"  # 0
rve-build build Arena --output ArenaExport2 --with-server
echo "$?"  # 0
```

### `--server-only`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--server-only` | switch | off | Only server |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport3 --server-only
echo "$?"  # 0
rve-build build Arena --output ArenaExport3 --server-only
echo "$?"  # 0
```

### `--compression CODEC`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--compression CODEC` | argument | zstd | none, lz4, zstd |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport4 --compression none
echo "$?"  # 0
rve-build build Arena --output ArenaExport4 --compression lz4
echo "$?"  # 0
```

### `--vulkan-sdk DIR`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--vulkan-sdk DIR` | argument | automatic | macOS SDK directory |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build build Orbit --output OrbitExport5 --vulkan-sdk ../VulkanSDK
echo "$?"  # 0
rve-build build Arena --output ArenaExport5 --vulkan-sdk ../VulkanSDK
echo "$?"  # 0
```

### `--rust-toolchain DIR`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--rust-toolchain DIR` | argument | exclusive choice | Rust installation |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build sdk --output OrbitSDK --rust-toolchain ../rust
echo "$?"  # 0
rve-build sdk --output ArenaSDK --rust-toolchain ../rust
echo "$?"  # 0
```

### `--no-rust-toolchain`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--no-rust-toolchain` | switch | exclusive choice | Omit toolchain |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build sdk --output OrbitSDK --no-rust-toolchain
echo "$?"  # 0
rve-build sdk --output ArenaSDK --no-rust-toolchain
echo "$?"  # 0
```

### `--`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `--` | switch | absent | Forward player arguments |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build run Orbit -- --frames 60
echo "$?"  # 0
rve-build run Arena -- --frames 120
echo "$?"  # 0
```

### `-h`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `-h` | switch | off | Show usage |

Returns the command status (0 success, 1 operational error, 2 invalid usage).

```sh
rve-build -h
echo "$?"  # 0
rve-build --help
echo "$?"  # 0
```

### Export options

Save the project before exporting. Keep the scenes, prefabs, terrain chunks, collision models, external model buffers and baked files unchanged until the build finishes. If an input changes during preparation or packing, the builder can reject the export with exit code 2 even when the replacement has the same length. Finish or recover any interrupted terrain save in the editor before retrying. An operating system read or write failure returns code 1. Leave room on the project volume for temporary model, audio, texture and terrain data.

- `--output DIR` is required by build and sdk. The destination must not already exist. Use a fresh name for each export.
- `--debug` selects debug player or server and debug Rust scripts. The debug player includes the developer console. Both profiles use packaged assets. Omit for optimized distribution.
- `--with-server` adds the dedicated server. `--server-only` emits a standalone headless layout and skips client Vulkan and acoustic baking. Navigation meshes are included. Choose at most one. Enable networking in the project before running a server.
- Both server options check each scene against two limits. The server loads at most 1,024 chunks across distinct terrain manifests. Each active, colliding placement counts separately toward the 4,096 [terrain body limit](../physics/terrain-collision.md). A player-only build streams chunks and does not apply these scene-wide server checks.
- `--compression` defaults to `zstd`. Use `lz4` for LZ4 blocks or `none` for uncompressed payloads. See [Archives](archives.md).
- `--vulkan-sdk DIR` selects the Vulkan SDK for macOS packaging. Supply a complete installation including the loader, MoltenVK and ICD manifest. An invalid explicit path fails. Without it the builder can use the bundled runtime, `VULKAN_SDK` or a Homebrew installation.
- `sdk` requires exactly one toolchain choice. `--rust-toolchain DIR` copies a Rust installation including Cargo and rustc. `--no-rust-toolchain` omits it. Rust projects still require a working toolchain.

### Exit status

Success returns 0. Operational failures such as a failed subprocess or file write return 1. Bad arguments or invalid project inputs return 2. Errors go to stderr prefixed `rve-build:`. Syntax errors also print usage. Set `RVE_BUILD_PROGRESS=1` for stderr lines such as `RVE_BUILD_STAGE:prepare`, followed by applicable stages `scripts`, `runtime`, `assets` and `package`. Compiler diagnostics and warnings may appear separately. `build`, `check` and `explain` print a stderr warning for every scene or prefab with [precise positions](../scenes/scene-files.md#precise-positions); it does not change the exit status, and archives keep the exact coordinates. For `run`, also handle [runtime exit codes](runtime.md).

## Examples

From the parent of the New Project folder `Orbit`, inspect and run the template.

```sh
rve-build check Orbit
rve-build explain Orbit /scenes/main.rvescene
rve-build scripts Orbit
rve-build run Orbit
rve-build build Orbit --output OrbitRelease
```

For a network-enabled copy called `Arena` retaining the template model, test a bounded run, then produce independent test, combined and server packages.

```sh
rve-build check Arena
rve-build explain Arena /models/cube.fbx
rve-build scripts Arena
rve-build run Arena -- --frames 120 --debug-view normals
rve-build build Arena --debug --compression none --output ArenaTest
rve-build build Arena --with-server --compression lz4 --output ArenaBundle
rve-build build Arena --server-only --output ArenaHost
```

SDK distributors with the required checkout can produce a lean SDK or bundle a prepared local toolchain and Vulkan SDK from sibling directories.

```sh
rve-build sdk --output LeanSDK --no-rust-toolchain
rve-build sdk --output FullSDK --rust-toolchain ../rust --vulkan-sdk ../VulkanSDK
```

## Pitfalls

Terrain manifests include foliage `texture` PNGs, `model` files (`.fbx`, `.gltf`, `.glb` or `.rvetree`) and per-part `materials` `.rvemat` files in their dependency graph. A `.rvetree` brings its own PNG textures. FBX and glTF models are converted to prebuilt models under their original paths. A [glTF model](../scenes/assets.md#gltf-20) adds its external PNG files to the release; its buffers and JPEG images go inside the prebuilt model, and changing any of them rebuilds the cached model. Generator settings (`.rveterraingen`), real-world areas (`.rvegeo`) and heightmaps used only for generation are editor-only and are not packed; a project builds without them. Material and model dependencies are included transitively and use the manifest owner archive. Missing files, invalid extensions, corrupt PNG, FBX, glTF or tree data and invalid material files fail `check` and `build` with project error exit code 2.

Do not repeat builder flags or forward a second project or script path. Pass arguments containing spaces as one quoted shell argument. A passed check cannot establish GPU compatibility or Rust ABI compatibility.

## See also

[Distribution](distribution.md) · [Project](../project/README.md)
