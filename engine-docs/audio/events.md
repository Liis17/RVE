# Sound events and mix snapshots

A sound event chooses one or more clips when playback starts. A mix snapshot changes group gain and effects for its lifetime.

## Concepts

The root chooses clips at playback start. Use a switch for discrete choices and a curve for a value that changes while the voice plays. A snapshot affects every voice routed through its groups.

## Reference

### Sound event (.rvesound)

Use UTF-8 TOML. The event shares the [source](sources.md) defaults and limits for `group`, `looping`, `spatial_blend`, `min_distance`, `max_distance`, `rolloff`, `pitch`, `stream` and `force_mono`. Optional `reverb_send` ranges from 0 to 1 and defaults to 1 for spatial playback and 0 for 2D. Optional `mix` is a virtual `.rvemix` path activated for the lifetime of the event.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `group` | string | effects | music, effects or ambient |
| `looping` | boolean | false | Repeat selected clips |
| `spatial_blend` | number | 0 | 2D to positional, 0–1 |
| `reverb_send` | number | automatic | 0–1, amount sent to reverb |
| `min_distance` | number | 1 | Positive metres below max_distance |
| `max_distance` | number | 30 | Metres above min_distance |
| `rolloff` | string | inverse | inverse or linear attenuation |
| `pitch` | number | 1 | Speed multiplier in (0,4] |
| `stream` | boolean | false | Decode incrementally |
| `force_mono` | boolean | false | Downmix before positioning |
| `mix` | path | absent | Declared .rvemix |
| `parameters` | table | empty | Up to 64 named controls |
| `root` | node | required | One playback tree |

### Event parameter

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `min` | number | required | Finite lower bound |
| `max` | number | required | Finite upper bound greater than min |
| `default` | number | required | Initial value within inclusive bounds |

Define up to 64 `[parameters.name]` tables. Each needs a nonblank name and finite `min`, `max` and `default` with min < max and default inside the inclusive range. Omitted parameters use their defaults. Supply initial values to select branches and update live curves with [scripts](scripting.md).

### Playback tree

Required `root` holds one node, written as a table with exactly one kind. Use at most 256 nodes and 16 levels. Child lists must be nonempty.

| Kind | Required fields and behaviour |
|---|---|
| `clip` | `path` to a WAV or Ogg asset |
| `layer` | `children` array of nodes played together |
| `random` | `children` and matching `weights`. Each weight is finite and nonnegative with a positive finite sum. Optional `no_repeat` (false) avoids immediate repetition when possible |
| `switch` | Declared `param`, nonempty `cases` array of tables containing a unique finite `value` and a `node`, plus required fallback node `default` |

### Clip node

`[root.clip]` plays one asset.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `path` | path | required | Virtual WAV or Ogg clip path |

### Layer node

`[root.layer]` starts all children together.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `children` | node array | required | One or more simultaneous nodes |

### Random node

`[root.random]` chooses a child by weight.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `children` | node array | required | Nonempty list of alternatives |
| `weights` | number array | required | One nonnegative weight per child with positive finite total |
| `no_repeat` | boolean | false | Avoid the previous choice when possible |

### Switch node

`[root.switch]` selects a branch using the starting parameter value.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `param` | string | required | Declared control |
| `cases` | table array | required | Nonempty list of branches |
| `default` | node | required | Fallback when no case matches |

### Switch case

Each `[[root.switch.cases]]` associates a value with one node.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `value` | number | required | Unique finite match value |
| `node` | node | required | Playback subtree for this value |

### Node modifiers

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `volume_db_random` | number[2] | absent | Ordered gain bounds in −120 to +24 dB |
| `pitch_random` | number[2] | absent | Ordered speed bounds in (0,4] |
| `volume_by` | curve | absent | Parameter to linear gain |
| `pitch_by` | curve | absent | Parameter to speed |

Each node can add optional modifiers inside its kind table. Omission leaves gain and speed unchanged.

- `volume_db_random = [min,max]` picks a gain offset in −120 to +24 dB. `pitch_random = [min,max]` picks a multiplier in (0,4]. Use ordered finite endpoints.
- `volume_by` and `pitch_by` each take a declared `param` and `points` array of 2–32 pairs `[input,output]`. Inputs increase strictly within the parameter range. Gain outputs are linear 0–4 and pitch outputs are positive up to 4. Curves interpolate linearly and hold their endpoints outside the point range.

### Parameter curve

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `param` | string | required | Declared control name |
| `points` | number pairs | required | 2–32 ordered input and output pairs |

### Mix snapshot (.rvemix)

Use at most 64 KiB of TOML. Optional `fade_in` and `fade_out` default to 0 seconds (0–60). Add tables under `groups` for any of `master`, `music`, `effects`, `ambient`. Each accepts `volume_db` (−80 to +24, default 0), optional filter cutoffs and optional reverb as in [Mixer](sources.md#mixer). Active dB offsets add. Popping the returned mix ID or ending its owner releases the snapshot. Unknown keys and out-of-range values fail parsing.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `fade_in` | number | 0 | Attack in seconds, 0–60 |
| `fade_out` | number | 0 | Release in seconds, 0–60 |
| `groups` | table | empty | master, music, effects or ambient overrides |

### Snapshot group

Use one table per affected group, for example `[groups.music]`.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `volume_db` | number | 0 | Gain offset from −80 to +24 dB |
| `lowpass_hz` | number | absent | Low-pass cutoff 10–22000 Hz or 0 for off |
| `highpass_hz` | number | absent | High-pass cutoff 10–22000 Hz or 0 for off |
| `reverb` | table | absent | Optional room effect |

### Snapshot reverb

When present, `[groups.music.reverb]` and equivalent tables require all three fields.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `room_size` | number | required | Relative room size, 0–1 |
| `damping` | number | required | High-frequency damping, 0–1 |
| `wet` | number | required | Processed gain, 0–1 |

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

Save this as `Assets/scenes/impact.rvescene` with the three WAV files under `Assets/audio`.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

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

### Script control

Disable `play_on_start` on the impact source to let the script start the event and its snapshot. Attach one of these scripts to `impact` using the [script setup](scripting.md#examples).

```lua
local Impact = {}
function Impact:on_start()
  rve.find("impact"):play_sound()
end
return Impact
```

```rust
use rve_sdk::{Context, Params, Script};
struct Impact;
impl Script for Impact {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().play_sound(ctx);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Impact)) }
rve_sdk::export_scripts! { "Impact" => create, }
```

## Pitfalls

Changing a live parameter updates curves without selecting a new switch branch. Declare the event, its snapshot and every possible clip, including fallback clips.

## See also

[Audio zones](zones.md) · [Scripting audio](scripting.md)
