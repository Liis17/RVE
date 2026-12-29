# Distribution

Ship the complete output directory. Runtime lookup is relative to the executable or the application bundle.

## Concepts

Preserve the executable, its resource root and every archive together. The following selected files illustrate a Rust game with one main scene and a bundled monitor.

## Reference

### Windows player

```text
OrbitTest/
  Orbit.exe
  rve-crash-monitor.exe
  Assets/
    base.rvepak
    scene-main.rvepak
  Engine/
    bootstrap.rves
    game_scripts.dll
```

### macOS player

```text
OrbitTest/
  Orbit.app/Contents/
    MacOS/
      Orbit
      rve-crash-monitor
    Resources/
      Assets/
        base.rvepak
        scene-main.rvepak
      Engine/
        bootstrap.rves
        libgame_scripts.dylib
        libvulkan.1.dylib
        libMoltenVK.dylib
        MoltenVK_icd.json
```

### Component locations

| Component | Windows x64 | macOS Apple Silicon |
|---|---|---|
| Player | Game name with unsafe filename characters sanitized, plus `.exe` | `Game.app/Contents/MacOS/Game` for a project named Game |
| Resource root | Directory beside player | `Game.app/Contents/Resources/` |
| Required data under resource root | `Engine/bootstrap.rves`, `Assets/base.rvepak` and remaining archives | Same |
| Rust scripts if configured | `Engine/game_scripts.dll` | `Engine/libgame_scripts.dylib` |
| Steam Audio if configured | `Engine/phonon.dll` | `Engine/libphonon.dylib` |
| Steamworks with Steam enabled | `steam_api64.dll` beside player | `libsteam_api.dylib` beside player |
| Crash monitor beside executable | `rve-crash-monitor.exe` | `rve-crash-monitor` |
| Optional dedicated server at output root | `rve-server.exe` | `rve-server` |

Windows players need a Vulkan driver. On macOS keep `Engine/libvulkan.1.dylib`, `Engine/libMoltenVK.dylib` and `Engine/MoltenVK_icd.json` together. With `--with-server` the macOS export can include a second crash monitor beside the server. With `--with-server` on macOS, the server searches its own directory first for Engine, then uses a single adjacent app containing the resources. With `--server-only`, Engine and Assets sit directly beside the server on both platforms.

### Optional libraries

- Windows FSR exports copy the configured loader by filename and its sibling `amd_fidelityfx_upscaler_vk.dll` into Engine. DLSS requires `nvngx_dlss.dll`, a DLSS-capable SDK and a project identity. Missing configured files fail packaging.
- With acoustic probes use the official Steam Audio 4.8.1 library for the build host. Check verifies the library. Build bakes missing, damaged or stale data, including files of earlier engine versions, and caches results under `.rve/acoustics-cache/`. Project files are not changed. Shapes without probes or a library can be ignored with a warning. Server-only builds omit this client data.
- Scenes with a `[navigation]` section get a [navigation mesh](../scenes/navigation.md) in every export, including server-only. Build bakes a missing or stale mesh and caches it under `.rve/nav-cache/`, limited to 1 GiB. No external library is needed. A failed bake stops the build with exit code 2.
- Steam-enabled player exports require the native Steamworks library in the SDK binary directory. The builder excludes `steam_appid.txt`.

## Examples

For a project named Orbit in `Orbit/` run from its parent on Windows

```sh
rve-build build Orbit --output WinGame
./WinGame/Orbit.exe --frames 60
```

For a network-enabled Orbit on macOS run these from the same parent. Keep the app beside the server when copying the package.

```sh
rve-build build Orbit --with-server --output MacGame
./MacGame/Orbit.app/Contents/MacOS/Orbit --frames 60
./MacGame/rve-server --bind 127.0.0.1:7777 --frames 120
```

## Pitfalls

Test a clean copy outside the SDK. Do not include development caches, signing keys, server identity files or room password files in the package.

## See also

[Builder commands](builder.md) · [Player and server](runtime.md) · [Project](../project/README.md)
