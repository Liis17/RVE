# Clips, sources and mixing

A scene audio source attaches playback to an object. A script can also play a clip directly and retain its voice ID.

## Concepts

Use mono or stereo WAV (integer PCM 8, 16, 24 or 32 bits, or 32-bit IEEE float) or Ogg Vorbis. Put files under `Assets`. Paths such as `/audio/wind.ogg` are relative to that directory. Declare referenced assets in the scene.

A player build can prepare audio automatically. Prepared audio uses the original virtual path and a versioned `RVEAUDIO` header (version 1, PCM16, float32 or indexed Vorbis). Keep the original files in the project. Whole clips are limited to 256 MiB of source data and 67,108,864 decoded samples across channels. Larger sources can remain in their original format. Enable streaming for long files to decode incrementally. Corrupt or unsupported data fails playback.

The mixer favours louder voices. There are 1024 logical voice slots, 64 mixer slots and a separate limit of 2048 event child voices. A virtual voice advances in time until audible again. A one-shot may finish while virtual. A loop continues until stopped. Exhausting logical slots can reject playback. With no output device, logical time can still advance.

## Reference

### Scene source

Add `[objects.audio_source]` to a scene or prefab. Numeric fields must be finite. Invalid ranges fail validation.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `clip` | path | required | Declared WAV, Ogg or `.rvesound` path |
| `group` | string | `"effects"` | Route to `music`, `effects` or `ambient` |
| `volume` | number | 1 | Linear gain 0–4 |
| `looping` | boolean | false | Repeat the clip |
| `play_on_start` | boolean | false | Start automatically |
| `spatial_blend` | number | 0 | 0 for 2D, 1 for full positional audio, intermediate values blend both |
| `spatial` | boolean | omitted | Legacy boolean alternative for blend 0 or 1. Supplying both fails |
| `min_distance`, `max_distance` | number | 1, 30 | Attenuation distances in metres, 0 < min < max |
| `rolloff` | string | `"inverse"` | Inverse attenuation or `"linear"` |
| `pitch` | number | 1 | Speed ratio greater than 0 and at most 4 |
| `force_mono` | boolean | false | Downmix the source before playback |
| `stream` | boolean | false | Decode in chunks |
| `fade_in` | number | 0 | Seconds to full gain, 0–60 |
| `params` | table | empty table | Named initial numeric parameters for sound events only |

For an event, set child playback properties in the event file. The source supplies gain, initial parameters and emitter placement. Set the event's own blend for spatial playback.

### Mixer

The three source groups feed `master`. Group volumes are linear (0–4, unity 1). Use `master` to adjust the entire mix. Group effects accept `lowpass_hz` and `highpass_hz` (10–22000 Hz or 0 for off) and optional `reverb` with `room_size`, `damping` and `wet` each 0–1. Wet adds the processed signal while retaining dry sound. Effects start disabled. Use [snapshots](events.md) for temporary dB changes.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `volume` | number | 1 | Linear group gain, 0–4 |
| `lowpass_hz` | number | 0 | Suppress highs above 10–22000 Hz, 0 disables |
| `highpass_hz` | number | 0 | Suppress lows below 10–22000 Hz, 0 disables |
| `reverb` | table | absent | Room size, damping and wet gain, each 0–1 |

Use [script controls](scripting.md) for linear gain and effects. A snapshot uses decibels for its gain.

## Examples

Save either block as `Assets/scenes/sound.rvescene`. Save a short bell at `Assets/audio/bell.wav` for the first example.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

[[assets]]
path = "/audio/bell.wav"
[[objects]]
id = "bell"
[objects.audio_source]
clip = "/audio/bell.wav"
play_on_start = true
```

For a looping wind emitter save `Assets/audio/wind.ogg`. Move the camera toward the emitter to hear the attenuation change.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

[[assets]]
path = "/audio/wind.ogg"
[[objects]]
id = "wind"
[objects.transform]
position = [6.0, 1.0, 0.0]
[objects.audio_source]
clip = "/audio/wind.ogg"
group = "ambient"
looping = true
play_on_start = true
volume = 0.4
stream = true
fade_in = 2.0
force_mono = true
spatial_blend = 1.0
min_distance = 2.0
max_distance = 20.0
rolloff = "linear"
```

### Ring once from a script

Save one Lua example in `Assets/scripts/sound.lua`. Declare its path `/scripts/sound.lua` in `[[assets]]` and attach it with `[[objects.lite_scripts]]` and the same `path`. For Rust put the corresponding file in `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with the exported `name`. Use one implementation at a time.


Use the [bell source](sources.md#examples) with `play_on_start = false`. Attach to `bell`.

```lua
local Ring = {}
function Ring:on_start()
  rve.find("bell"):play_sound()
end
return Ring
```

```rust
use rve_sdk::{Context, Params, Script};
struct Ring;
impl Script for Ring {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().play_sound(ctx);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Ring))
}
rve_sdk::export_scripts! { "Ring" => create, }
```

## Pitfalls

A voice ID confirms a playback request. Silence can also mean that the voice is virtual, its group is muted or there is no output device. Check the group and master gain before increasing the source volume.

## See also

[Spatial audio](acoustics.md) · [Scripting audio](scripting.md)
