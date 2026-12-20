# Spatial audio and acoustics

The active camera supplies the listener's position and orientation. Positional clips pan without an external library. To use binaural output or acoustic simulation, configure Steam Audio.

## Reference

### Project settings

All keys in `[audio]` in `project.rveproject` are optional.

| Key | Meaning |
|---|---|
| `mono_output` | Fold the final output to mono in Play and the player, default false |
| `spatializer` | `"hrtf"` (default) for headphone rendering or `"panning"` for speakers. Without Steam Audio the player uses built-in panning |
| `steam_audio_windows`, `steam_audio_macos` | Platform-specific paths relative to the project directory, unset by default. Absolute paths, parent traversal and links escaping the project are rejected |
| `acoustic_group_margin` | Expand group bounds by 0–1000 metres, default 2 |

Use the matching **Steam Audio 4.8.1** binary. The loader verifies SHA-256. Player builds copy the configured library for the build platform.

| Binary | SHA-256 | Release location |
|---|---|---|
| Windows x64 | `ca3dbc01dbc24492717011e80f6a51404ca143ae344ca660971d2c983f1e058d` | `Engine/phonon.dll` |
| macOS universal | `7cedf26c7e1fdb378971989236c52af6723246226381f14da855a028f142f92c` | `Contents/Resources/Engine/libphonon.dylib` in the app |

### Geometry and materials

Add `[objects.acoustic_shape]` for sound propagation. It is independent of contact physics. All measurements are local metres.

- `shape` defaults to `"box"` with `half_extents = [0.5,0.5,0.5]`. A `"sphere"` uses `radius` (0.5). A `"capsule"` also uses `height` (1). Active dimensions must be positive and at most 10000. Each `offset` coordinate defaults to 0 and ranges from −10000 to 10000.
- Optional `material` refers to a declared `.rveacoustic` TOML file of at most 64 KiB. Choose exactly one preset or supply all three coefficient fields. `preset` accepts `generic`, `brick`, `concrete`, `ceramic`, `gravel`, `carpet`, `glass`, `plaster`, `wood`, `metal`, `rock`. `absorption` and `transmission` each contain low, mid and high band values. `scattering` is a single number. All coefficients must be finite in [0,1].
- `group` defaults to an empty string, keeping the shape active. Only a named group accepts `role`, either `"detail"` (default) or `"proxy"`. Automatic selection uses detail inside the expanded bounds and proxy outside, with an extra 0.5 m before switching back on exit. Provide both representations for continuous coverage. [Scripts](scripting.md) can force either role, disable the group or restore automatic selection.

### Probe volumes and baked acoustics

An omitted shape material uses generic coefficients. The generated companion to `room.rvescene` is `room.rveacoustics`.

In `[objects.acoustic_probes]` supply all three fields. Box `half_extents` (three numbers) and `spacing` must be in (0,10000] metres. `height` above the floor must be in [0,10000]. The limit is 65536 probes per volume and eight geometry states per volume. Split a volume or reduce nearby groups if baking exceeds the state limit.

`rve-build check` verifies the library for scenes with probes without baking. Missing or mismatched libraries with probes fail project validation (exit 2). Shapes alone without a library produce a warning and are ignored. `rve-build build` reuses a matching scene sidecar or cached bake and generates missing or stale data. The generated `.rveacoustics` is an implicit scene dependency (binary version 1, up to 1 GiB and 65536 batches). Runtime reverb depends on matching bake inputs, group state and listener volume. Keep source materials and geometry in the project. Server-only builds (`--server-only`) skip acoustic assets, baking and the library.

## Examples

For built-in panning use this project section with the [wind example](sources.md#examples).

```toml
[audio]
spatializer = "panning"
```

For a room copy each supported binary into the project's `vendor` directory and configure its path.

```toml
[audio]
steam_audio_windows = "vendor/phonon.dll"
steam_audio_macos = "vendor/libphonon.dylib"
spatializer = "hrtf"
acoustic_group_margin = 3.0
```

Save `Assets/materials/floor.rveacoustic`.

```toml
preset = "concrete"
```

Save `Assets/materials/panel.rveacoustic`.

```toml
absorption = [0.1, 0.4, 0.7]
scattering = 0.3
transmission = [0.1, 0.05, 0.01]
```

Append to a scene containing the camera and a positional source. For a minimal bake use the floor and the first probe volume. The panel and second volume extend coverage.

```toml
[[assets]]
path = "/materials/floor.rveacoustic"
[[assets]]
path = "/materials/panel.rveacoustic"
[[objects]]
id = "floor"
[objects.acoustic_shape]
half_extents = [8.0, 0.1, 5.0]
material = "/materials/floor.rveacoustic"
[[objects]]
id = "west"
[objects.transform]
position = [-3.0, 1.0, 0.0]
[objects.acoustic_probes]
half_extents = [3.0, 2.0, 4.0]
spacing = 2.0
height = 1.0
[[objects]]
id = "panel"
[objects.acoustic_shape]
offset = [0.0, 1.5, 0.0]
half_extents = [0.1, 1.5, 2.0]
material = "/materials/panel.rveacoustic"
group = "divider"
role = "detail"
[[objects]]
id = "east"
[objects.transform]
position = [3.0, 1.0, 0.0]
[objects.acoustic_probes]
half_extents = [3.0, 2.0, 4.0]
spacing = 1.5
height = 1.2
```

Run these commands from the parent of a project called `Room`.

```sh
rve-build check Room
rve-build build Room --output RoomRelease
```

## See also

[Audio zones](zones.md) · [Sound events](events.md)
