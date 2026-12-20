# Builder commands

Run `rve-build` from a shell with the SDK tool directory on your search path. Supply project directories, never the manifest filename.

## Concepts

Check the saved project first. Run it against loose files to test scripts. Export into a new directory and test that copy too. A build targets the host platform.

## Reference

```text
rve-build -h | --help
rve-build check PROJECT
rve-build explain PROJECT VIRTUAL_PATH
rve-build scripts PROJECT
rve-build run PROJECT [-- PLAYER_ARGS...]
rve-build build PROJECT --output DIR [--debug] [--vulkan-sdk DIR] [--with-server | --server-only] [--compression none|lz4|zstd]
rve-build sdk --output DIR (--rust-toolchain DIR | --no-rust-toolchain) [--vulkan-sdk DIR]
```

| Command | Result |
|---|---|
| `-h`, `--help` | Print usage and exit successfully. |
| `check` | Validate project and reachable assets, print project, scene, asset and per-archive counts. No export, Rust compilation, player build or Vulkan test. Does not generally verify Windows DLLs. Acoustic probes require a valid Steam Audio library even for this check. |
| `explain` | Print archive, assignment reason and shortest reference chains to the supplied virtual path from build roots. An excluded path is an input error. |
| `scripts` | Build the project's Rust dynamic library in debug mode and check script uses. Prints the resulting path or a blank line without a Rust crate. |
| `run` | Prepare the project, build Rust scripts and launch the development player with `--project` and the resulting `--scripts` path when applicable. Pass extra player arguments after a separate `--`. Returns the player's exit status. |
| `build` | Package runtime files, compiled scripts and archives. Defaults to release player only. |
| `sdk` | SDK assembly for engine distributors. Requires an engine checkout with build tools. An installed SDK cannot rebuild itself. |

### Export options

- `--output DIR` is required by build and sdk. The destination must not already exist. Use a fresh name for each export.
- `--debug` selects debug player or server and debug Rust scripts. The debug player includes the developer console. Both profiles use packaged assets. Omit for optimized distribution.
- `--with-server` adds the dedicated server. `--server-only` emits a standalone headless layout and skips client Vulkan and acoustic baking. Choose at most one. Enable networking in the project before running a server.
- `--compression` defaults to `zstd`. Use `lz4` for LZ4 blocks or `none` for uncompressed payloads. See [Archives](archives.md).
- `--vulkan-sdk DIR` selects the Vulkan SDK for macOS packaging. Supply a complete installation including the loader, MoltenVK and ICD manifest. An invalid explicit path fails. Without it the builder can use the bundled runtime, `VULKAN_SDK` or a Homebrew installation.
- `sdk` requires exactly one toolchain choice. `--rust-toolchain DIR` copies a Rust installation including Cargo and rustc. `--no-rust-toolchain` omits it. Rust projects still require a working toolchain.

### Exit status

Success returns 0. Operational failures such as a failed subprocess or file write return 1. Bad arguments or invalid project inputs return 2. Errors go to stderr prefixed `rve-build:`. Syntax errors also print usage. Set `RVE_BUILD_PROGRESS=1` for stderr lines such as `RVE_BUILD_STAGE:prepare`, followed by applicable stages `scripts`, `runtime`, `assets` and `package`. Compiler diagnostics and warnings may appear separately. For `run`, also handle [runtime exit codes](runtime.md).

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

Do not repeat builder flags or forward a second project or script path. Pass arguments containing spaces as one quoted shell argument. A passed check cannot establish GPU compatibility or Rust ABI compatibility.

## See also

[Distribution](distribution.md) · [Project](../project/README.md)
