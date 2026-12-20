# Sound events and mix snapshots

A sound event chooses one or more clips when playback starts. A mix snapshot changes group gain and effects for its lifetime.

## Reference

### Sound event (.rvesound)

Use UTF-8 TOML. The event shares the [source](sources.md) defaults and limits for `group`, `looping`, `spatial_blend`, `min_distance`, `max_distance`, `rolloff`, `pitch`, `stream` and `force_mono`. Optional `reverb_send` ranges from 0 to 1 and defaults to 1 for spatial playback and 0 for 2D. Optional `mix` is a virtual `.rvemix` path activated for the lifetime of the event.

Define up to 64 `[parameters.name]` tables. Each needs a nonblank name and finite `min`, `max` and `default` with min < max and default inside the inclusive range. Omitted parameters use their defaults. Supply initial values to select branches and update live curves with [scripts](scripting.md).

Required `root` holds one node, written as a table with exactly one kind. Use at most 256 nodes and 16 levels. Child lists must be nonempty.

| Kind | Required fields and behaviour |
|---|---|
| `clip` | `path` to a WAV or Ogg asset |
| `layer` | `children` array of nodes played together |
| `random` | `children` and matching `weights`. Each weight is finite and nonnegative with a positive finite sum. Optional `no_repeat` (false) avoids immediate repetition when possible |
| `switch` | Declared `param`, nonempty `cases` array of tables containing a unique finite `value` and a `node`, plus required fallback node `default` |

Each node can add optional modifiers inside its kind table. Omission leaves gain and speed unchanged.

- `volume_db_random = [min,max]` picks a gain offset in −120 to +24 dB. `pitch_random = [min,max]` picks a multiplier in (0,4]. Use ordered finite endpoints.
- `volume_by` and `pitch_by` each take a declared `param` and `points` array of 2–32 pairs `[input,output]`. Inputs increase strictly within the parameter range. Gain outputs are linear 0–4 and pitch outputs are positive up to 4. Curves interpolate linearly and hold their endpoints outside the point range.

### Mix snapshot (.rvemix)

Use at most 64 KiB of TOML. Optional `fade_in` and `fade_out` default to 0 seconds (0–60). Add tables under `groups` for any of `master`, `music`, `effects`, `ambient`. Each accepts `volume_db` (−80 to +24, default 0), optional filter cutoffs and optional reverb as in [Mixer](sources.md#mixer). Active dB offsets add. Popping the returned mix ID or ending its owner releases the snapshot. Unknown keys and out-of-range values fail parsing.

## Examples

Save this minimal `Assets/audio/bell.rvesound` and play it as the source clip in [the bell scene](sources.md#examples). Declare the event alongside its WAV.

```toml
root = { clip = { path = "/audio/bell.wav" } }
```

For a simple temporary reduction save `Assets/audio/quiet.rvemix`, declare it and call `rve.audio.push_mix("/audio/quiet.rvemix")` as in [Scripting](scripting.md).

```toml
[groups.music]
volume_db = -6.0
```

For a layered impact save `Assets/audio/impact.rvesound`. The first layer chooses a take. The second adds a bell when the initial impact parameter is 1. Set `params = { impact = 1.0 }` on the source to hear both.

```toml
group = "effects"
mix = "/audio/impact.rvemix"
spatial_blend = 1.0
[parameters.impact]
min = 0.0
max = 1.0
default = 0.5
[root.layer]
volume_by = { param = "impact", points = [[0.0,0.2],[1.0,1.0]] }
[[root.layer.children]]
[root.layer.children.random]
weights = [1.0, 2.0]
no_repeat = true
pitch_random = [0.95, 1.05]
children = [
  { clip = { path = "/audio/a.wav" } },
  { clip = { path = "/audio/b.wav" } }
]
[[root.layer.children]]
[root.layer.children.switch]
param = "impact"
cases = [{ value = 1.0, node = { clip = { path = "/audio/bell.wav" } } }]
default = { clip = { path = "/audio/a.wav", volume_db_random = [-24.0,-18.0] } }
```

Save the matching `Assets/audio/impact.rvemix`.

```toml
fade_in = 0.05
fade_out = 0.4
[groups.music]
volume_db = -8.0
lowpass_hz = 1800.0
[groups.effects.reverb]
room_size = 0.6
damping = 0.3
wet = 0.2
```

Add this block to a scene with a camera and the three WAV files under `Assets/audio`.

```toml
[[assets]]
path = "/audio/impact.rvesound"
[[assets]]
path = "/audio/impact.rvemix"
[[assets]]
path = "/audio/a.wav"
[[assets]]
path = "/audio/b.wav"
[[assets]]
path = "/audio/bell.wav"
[[objects]]
id = "impact"
[objects.audio_source]
clip = "/audio/impact.rvesound"
params = { impact = 1.0 }
play_on_start = true
```

## See also

[Audio zones](zones.md) · [Scripting audio](scripting.md)
