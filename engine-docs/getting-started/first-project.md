# First project

Use the SDK for your target OS. Keep its directory structure intact when extracting it.

## Concepts

The editor changes project files. Play starts a separate player. A build produces a directory you can copy to another machine without the editor.

## Reference

On Windows x64 install a Vulkan-capable graphics driver and launch `rve-editor.exe` beside `docs/`. On Apple Silicon open `RVE Editor.app`. Its tools live in `Contents/MacOS/` and documentation and Vulkan runtime in `Contents/Resources/`. Use the tool directory on your shell search path for these examples.

The SDK includes `rve-build`, player and server binaries (including debug variants), the development player, crash monitor, `rve-sdk.toml` marker and Rust guest crate `rve-sdk/`. A full SDK includes `toolchain/` for Rust scripts. Keep the companion binaries with the builder.

## Examples

### Play the starter scene

Choose **New Project…** in the editor, enter `Orbit` and choose a writable location for a fresh project. The parent directory must already exist and the new folder must be unused. Avoid reserved device names, control characters, trailing dots and any of `<>:"/\|?*`. Open the generated main scene if necessary. Start **Play**, try Space, then stop Play before editing. Save your scene before checking the on-disk project. From the parent of the generated `Orbit` folder run

```sh
rve-build check Orbit
rve-build run Orbit -- --frames 120
```

### Test a packaged game

With the same project saved, export to a fresh sibling folder. On Windows run

```sh
rve-build build Orbit --output OrbitTest
./OrbitTest/Orbit.exe --frames 120
```

On macOS use

```sh
rve-build build Orbit --output OrbitTest
./OrbitTest/Orbit.app/Contents/MacOS/Orbit --frames 120
```

## Pitfalls

The template includes Rust code. A successful check does not compile it. If Play fails, run `rve-build scripts Orbit` and inspect compiler diagnostics. Keep `Assets/` and the script crate in source control. Recreate generated build caches locally.

## See also

[Project](../project/README.md) · [Editor](../editor/README.md) · [Building and shipping](../build/README.md)
