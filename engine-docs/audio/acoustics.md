# Spatial audio and acoustics

The active camera supplies the listener's position and orientation. Positional clips pan without an external library. To use binaural output or acoustic simulation, configure Steam Audio.

## Concepts

The listener hears direct sound from emitters. Acoustic shapes describe intervening surfaces. Probe volumes define where to sample baked reflections.

## Reference

### Project settings

All keys in `[audio]` in `project.rveproject` are optional.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `mono_output` | boolean | false | Fold Play and player output to mono |
| `spatializer` | string | hrtf | hrtf for headphones or panning for speakers |
| `steam_audio_windows` | path | unset | Project-relative Windows library |
| `steam_audio_macos` | path | unset | Project-relative macOS library |
| `acoustic_group_margin` | number | 2 | Group bounds expansion, 0–1000 metres |

Absolute paths, parent traversal and links escaping the project are rejected. Without Steam Audio the player uses built-in panning.

Use the matching **Steam Audio 4.8.1** binary. The loader verifies SHA-256. Player builds copy the configured library for the build platform.

| Binary | SHA-256 | Release location |
|---|---|---|
| Windows x64 | `ca3dbc01dbc24492717011e80f6a51404ca143ae344ca660971d2c983f1e058d` | `Engine/phonon.dll` |
| macOS universal | `7cedf26c7e1fdb378971989236c52af6723246226381f14da855a028f142f92c` | `Contents/Resources/Engine/libphonon.dylib` in the app |

### Geometry and materials

Add `[objects.acoustic_shape]` for sound propagation. It is independent of contact physics. All measurements are local metres.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | string | box | box, sphere or capsule |
| `half_extents` | number[3] | [0.5,0.5,0.5] | Box half sizes in (0,10000] |
| `radius` | number | 0.5 | Sphere or capsule radius in (0,10000] |
| `height` | number | 1 | Capsule height in (0,10000] |
| `offset` | number[3] | [0,0,0] | Local centre coordinates within ±10000 |
| `material` | path | generic | Declared .rveacoustic |
| `group` | string | empty | Empty keeps geometry active |
| `role` | string | detail | detail or proxy for a named group |

`group` defaults to an empty string, keeping the shape active. Only a named group accepts `role`, either `"detail"` (default) or `"proxy"`. Automatic selection uses detail inside the expanded bounds and proxy outside, with an extra 0.5 m before switching back on exit. Provide both representations for continuous coverage. [Scripts](scripting.md) can force either role, disable the group or restore automatic selection.

### Acoustic material (.rveacoustic)

Use at most 64 KiB of TOML. Supply either a preset or all three coefficient fields. Mixed or incomplete definitions and nonfinite coefficients fail validation.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `preset` | string | absent | generic, brick, concrete, ceramic, gravel, carpet, glass, plaster, wood, metal or rock |
| `absorption` | number[3] | custom required | Low, mid and high absorption, each 0–1 |
| `transmission` | number[3] | custom required | Low, mid and high transmission, each 0–1 |
| `scattering` | number | custom required | Diffuse fraction, 0–1 |

### Probe volumes and baked acoustics

An omitted shape material uses generic coefficients. The generated companion to `room.rvescene` is `room.rveacoustics`.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `half_extents` | number[3] | required | Volume half sizes in metres, each (0,10000] |
| `spacing` | number | required | Sample interval in metres, (0,10000] |
| `height` | number | required | Metres above floor, 0–10000 |

In `[objects.acoustic_probes]` supply all three fields. Box `half_extents` (three numbers) and `spacing` must be in (0,10000] metres. `height` above the floor must be in [0,10000]. The limit is 65536 probes per volume and eight geometry states per volume. Split a volume or reduce nearby groups if baking exceeds the state limit.

`rve-build check` verifies the library for scenes with probes without baking. Missing or mismatched libraries with probes fail project validation (exit 2). Shapes alone without a library produce a warning and are ignored. `rve-build build` reuses a matching scene sidecar or cached bake and generates missing or stale data. The generated `.rveacoustics` is an implicit scene dependency (binary version 2, up to 1 GiB and 65536 batches). Files of version 1 are stale: bake them again in the editor or let `rve-build build` do it. Runtime reverb depends on matching bake inputs, group state and listener volume. Keep source materials and geometry in the project. Server-only builds (`--server-only`) skip acoustic assets, baking and the library.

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

Save this minimal bake scene as `Assets/scenes/room.rvescene`.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true
[[objects]]
id = "floor"
[objects.acoustic_shape]
half_extents = [3.0, 0.1, 3.0]
[[objects]]
id = "room"
[objects.acoustic_probes]
half_extents = [2.0, 2.0, 2.0]
spacing = 1.0
height = 1.0
```

For two listening areas replace the scene with this version. Add a [positional source](sources.md#examples) to audition the bake.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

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

### Script control

Force the detailed divider to remain active even when the listener leaves the group bounds. Attach one of these scripts to `panel` using the [script setup](scripting.md#examples).

```lua
local Divider = {}
function Divider:on_start()
  rve.audio.set_acoustic_group("divider", "detail")
end
return Divider
```

```rust
use rve_sdk::{Context, Params, Script};
struct Divider;
impl Script for Divider {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.set_acoustic_group("divider", rve_sdk::AcousticGroupMode::Detail);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Divider)) }
rve_sdk::export_scripts! { "Divider" => create, }
```

## Pitfalls

Directions, distances, zones, obstacles and probe volumes use exact positions, so sound works the same 10,000 km from the origin. Positions given by scripts are 32-bit numbers and are rounded there to about 1 metre. To place a sound exactly, attach it to an object.

If the baked file cannot be read, reverb is computed in real time and reading is repeated in the background.

A detail-only group loses its geometry outside the selection bounds. Supply a proxy for distant listeners or leave the group name empty for permanent geometry.

## See also

[Audio zones](zones.md) · [Sound events](events.md)
