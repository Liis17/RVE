# Scripting audio

Use an object source for a scene-owned emitter. For independent playback save the returned voice ID. A mix ID controls a separate snapshot lifetime.

## Concepts

Object methods address one attached emitter. Context calls control independent voices, the shared mixer and scene acoustics.

## Reference

### Lua

Use a colon on an object from `rve.find(id)`. Commands return no useful value. Getters need a live object with the corresponding component.

| Method | Behaviour |
|---|---|
| `get_audio_source()`, `set_audio_source(fields)` | Read or patch [source settings](sources.md). The scene owns `clip`, which cannot be changed at runtime |
| `play_sound()`, `stop_sound([seconds])` | Start the source or stop its voice with optional fade |
| `set_sound_volume(gain)`, `set_sound_param(name,value)` | Change source gain or an event parameter |
| `set_acoustic_group(name,mode)` | Control a group in this object's prefab instance |

Call these functions with a dot on `rve.audio`.

| Function | Behaviour |
|---|---|
| `play(path [, options])` | Play a declared clip or event and return a positive integer voice ID |
| `stop(voice [, seconds])` | Stop immediately or fade out over 0–60 seconds |
| `set_voice_position(voice, position)` | Pin the emitter to a finite world vector `{x=0,y=0,z=0}` and cancel following |
| `set_param(voice,name,value)` | Set a named live event parameter to a finite number |
| `set_group_volume(group,gain)` | Set linear gain 0–4 on music, effects, ambient or master |
| `set_group_effects(group [, effects])` | Replace [mixer effects](sources.md#mixer). Omit the table to clear |
| `push_mix(path)`, `pop_mix(id)` | Activate a declared snapshot and return its positive integer ID, or release that ID |
| `set_spatializer(mode)`, `get_spatializer()` | Select or read `"hrtf"` or `"panning"` |
| `set_acoustic_group(name,mode)` | Set a named scene group to `"auto"`, `"detail"`, `"proxy"` or `"off"` |

Playback options are `group`, `volume`, `looping`, `min_distance`, `max_distance`, `force_mono`, `stream`, `fade_in` and `params` with [source defaults and limits](sources.md). Supply at most 64 named finite values in `params`. Optional `position` is a world vector and `follow` a live object. Without either the clip is 2D. For a positioned clip `spatial_blend` defaults to 1. An inactive or deleted follow target can prevent playback. A sound event supplies its own playback settings.

Invalid arguments can raise Lua errors. An unknown acoustic group can produce a warning. Acceptance queues work and cannot guarantee audible playback. Fade durations default to zero. Stops shorter than 5 ms use the ordinary stop path.

Lua effect keys are `lowpass` and `highpass` in Hz, both off when omitted or zero. Inside `reverb`, omitted `room_size`, `damping` and `wet` default to 0.5, 0.5 and 0.3. Scripts can queue up to 256 audio requests per frame.

### Rust

- `ClipOptions` contains `group: AudioGroup` (Effects), `volume: f32` (1), `looping: bool` (false) and `position: Option<[f32;3]>` (None). Other groups are `Music`, `Ambient` and mixer-only `Master`.
- `abi::RveAudioPlayExParams` contains `group: u32`, `volume: f32`, `looping: bool`, `has_position: bool`, `position: [f32;3]`, `follow: u64` (zero disables following), `spatial_blend: f32`, `min_distance: f32`, `max_distance: f32` and `force_mono: bool`. Its derived default is zeroed. Set a source group, gain and valid distances explicitly.
- `abi::RveAudioSourceState` contains group, volume, looping, spatial blend, distances and force mono as above, plus `play_on_start: bool`, `rolloff: u32` and `pitch: f32`. Read before replacing. Group codes master/music/effects/ambient are 0/1/2/3 and rolloff codes inverse/linear are 0/1. Parameters are a separate string-to-float map. `abi::RveAudioPlayback` holds `stream: bool` and `fade_in: f32` (false and 0).
- `abi::RveAudioGroupEffects` has two f32 cutoffs `lowpass_hz`, `highpass_hz`, plus `has_reverb: bool` and `reverb: abi::RveAudioReverb` containing f32 `room_size`, `damping`, `wet`. Default clears all effects.
- `Spatializer::{Hrtf,Panning}` and `AcousticGroupMode::{Auto,Detail,Proxy,Off}` correspond to the Lua modes. Optional reads return None when unavailable. Errors include `Unavailable` for a missing callback and `Rejected` for host refusal. `AudioError::InvalidInput` covers locally rejected arguments.

### Lua `object:get_audio_source`

`object:get_audio_source()`

Read or patch [source settings](sources.md). The scene owns `clip`, which cannot be changed at runtime.

No explicit arguments.

Returns `source table`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_audio_source`

`object:set_audio_source(fields)`

Read or patch [source settings](sources.md). The scene owns `clip`, which cannot be changed at runtime.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `fields` | `table` | required | Source patch excluding clip |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:play_sound`

`object:play_sound()`

Start the source or stop its voice with optional fade.

No explicit arguments.

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:stop_sound`

`object:stop_sound([seconds])`

Start the source or stop its voice with optional fade.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `seconds` | `number` | 0 | Fade duration 0–60 |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_sound_volume`

`object:set_sound_volume(gain)`

Change source gain or an event parameter.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `gain` | `number` | required | Linear gain 0–4 |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_sound_param`

`object:set_sound_param(name,value)`

Change source gain or an event parameter.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `name` | `string` | required | Declared group or parameter name |
| `value` | `number` | required | Finite parameter value |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `object:set_acoustic_group`

`object:set_acoustic_group(name,mode)`

Control a group in this object's prefab instance.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `name` | `string` | required | Declared group or parameter name |
| `mode` | `string` | required | auto, detail, proxy or off |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.play`

`rve.audio.play(path [, options])`

Play a declared clip or event and return a positive integer voice ID.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `string` | required | Declared virtual asset path |
| `options` | `table` | empty | Playback options above |

Returns `positive voice ID`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.stop`

`rve.audio.stop(voice [, seconds])`

Stop immediately or fade out over 0–60 seconds.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `integer` | required | Positive playback ID |
| `seconds` | `number` | 0 | Fade duration 0–60 |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_voice_position`

`rve.audio.set_voice_position(voice, position)`

Pin the emitter to a finite world vector `{x=0,y=0,z=0}` and cancel following.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `integer` | required | Positive playback ID |
| `position` | `table` | required | Finite world point |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_param`

`rve.audio.set_param(voice,name,value)`

Set a named live event parameter to a finite number.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `integer` | required | Positive playback ID |
| `name` | `string` | required | Declared group or parameter name |
| `value` | `number` | required | Finite parameter value |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_group_volume`

`rve.audio.set_group_volume(group,gain)`

Set linear gain 0–4 on music, effects, ambient or master.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `group` | `string` | required | Music, effects, ambient or master |
| `gain` | `number` | required | Linear gain 0–4 |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_group_effects`

`rve.audio.set_group_effects(group [, effects])`

Replace [mixer effects](sources.md#mixer). Omit the table to clear.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `group` | `string` | required | Music, effects, ambient or master |
| `effects` | `table` | clear | Filter and reverb settings |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.push_mix`

`rve.audio.push_mix(path)`

Activate a declared snapshot and return its positive integer ID, or release that ID.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `string` | required | Declared virtual asset path |

Returns `positive snapshot ID`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.pop_mix`

`rve.audio.pop_mix(id)`

Activate a declared snapshot and return its positive integer ID, or release that ID.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `id` | `integer` | required | Active snapshot ID |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_spatializer`

`rve.audio.set_spatializer(mode)`

Select or read `"hrtf"` or `"panning"`.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `mode` | `string` | required | hrtf or panning |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.get_spatializer`

`rve.audio.get_spatializer()`

Select or read `"hrtf"` or `"panning"`.

No explicit arguments.

Returns `mode string`. Invalid arguments or rejected operations can raise a Lua error.

### Lua `rve.audio.set_acoustic_group`

`rve.audio.set_acoustic_group(name,mode)`

Set a named scene group to `"auto"`, `"detail"`, `"proxy"` or `"off"`.

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `name` | `string` | required | Declared group or parameter name |
| `mode` | `string` | required | auto, detail, proxy or off |

Returns no value. Invalid arguments or rejected operations can raise a Lua error.

### Rust `Object::play_sound`

Start the attached source using its current settings.

`Object::play_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::stop_sound`

Stop the attached source immediately.

`Object::stop_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::stop_sound_fade`

Release the attached source over the given duration.

`Object::stop_sound_fade(&self, ctx: &mut Context<'_>, seconds: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `seconds` | `f32` | required | Fade duration 0–60 |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_sound_volume`

Change the attached source’s linear gain.

`Object::set_sound_volume(&self, ctx: &mut Context<'_>, volume: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `volume` | `f32` | required | Linear gain 0–4 |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::audio_source`

Read the source settings without the clip path or parameter map.

`Object::audio_source(&self, ctx: &Context<'_>) -> Option<abi::RveAudioSourceState>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Option<abi::RveAudioSourceState>`. Unavailable reads return `None`.

### Rust `Object::set_audio_source`

Replace source settings while keeping the scene’s clip.

`Object::set_audio_source(&self, ctx: &mut Context<'_>, settings: &abi::RveAudioSourceState) -> Result<(), ComponentError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `settings` | `&abi::RveAudioSourceState` | required | Valid source settings |

Returns `Result<(), ComponentError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::audio_source_params`

Read the initial values used to start an event.

`Object::audio_source_params(&self, ctx: &Context<'_>) -> Option<BTreeMap<String, f32>>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Option<BTreeMap<String, f32>>`. Unavailable reads return `None`.

### Rust `Object::set_audio_source_params`

Replace the initial parameter map for subsequent starts.

`Object::set_audio_source_params(&self, ctx: &mut Context<'_>, params: &BTreeMap<String, f32>) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `params` | `&BTreeMap<String, f32>` | required | Source or event settings as specified above |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_sound_param`

Change a live event parameter on the attached source.

`Object::set_sound_param(&self, ctx: &mut Context<'_>, name: &str, value: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `name` | `&str` | required | Declared group or parameter name |
| `value` | `f32` | required | Finite parameter value |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::set_acoustic_group`

Override geometry selection in this prefab instance.

`Object::set_acoustic_group(&self, ctx: &mut Context<'_>, name: &str, mode: AcousticGroupMode) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `name` | `&str` | required | Declared group or parameter name |
| `mode` | `AcousticGroupMode` | required | auto, detail, proxy or off |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Object::audio_playback`

Read the streaming flag and fade-in duration.

`Object::audio_playback(&self, ctx: &Context<'_>) -> Option<abi::RveAudioPlayback>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&Context<'_>` | required | Current script context |

Returns `Option<abi::RveAudioPlayback>`. Unavailable reads return `None`.

### Rust `Object::set_audio_playback`

Replace the streaming flag and fade-in duration.

`Object::set_audio_playback(&self, ctx: &mut Context<'_>, playback: &abi::RveAudioPlayback) -> Result<(), ComponentError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `ctx` | `&mut Context<'_>` | required | Current script context |
| `playback` | `&abi::RveAudioPlayback` | required | Streaming flag and fade, 0–60 s |

Returns `Result<(), ComponentError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::play_clip`

Start independent playback and keep the returned voice ID for later control.

`Context::play_clip(&mut self, path: &str, options: ClipOptions) -> Result<u64, AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `&str` | required | Declared virtual asset path |
| `options` | `ClipOptions` | required | Playback options above |

Returns `Result<u64, AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::stop_voice`

Stop an independent voice immediately.

`Context::stop_voice(&mut self, voice: u64) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `u64` | required | Positive playback ID |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::stop_voice_fade`

Fade an independent voice to silence and stop it.

`Context::stop_voice_fade(&mut self, voice: u64, seconds: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `u64` | required | Positive playback ID |
| `seconds` | `f32` | required | Fade duration 0–60 |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::set_group_effects`

Replace the group effects. Pass the default settings to clear them.

`Context::set_group_effects(&mut self, group: AudioGroup, effects: &abi::RveAudioGroupEffects) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `group` | `AudioGroup` | required | Music, effects, ambient or master |
| `effects` | `&abi::RveAudioGroupEffects` | required | Filter and reverb settings |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::set_group_volume`

Change the linear gain of the selected group.

`Context::set_group_volume(&mut self, group: AudioGroup, volume: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `group` | `AudioGroup` | required | Music, effects, ambient or master |
| `volume` | `f32` | required | Linear gain 0–4 |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::set_param`

Update a live event curve by voice ID.

`Context::set_param(&mut self, voice: u64, name: &str, value: f32) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `u64` | required | Positive playback ID |
| `name` | `&str` | required | Declared group or parameter name |
| `value` | `f32` | required | Finite parameter value |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::push_mix`

Activate a snapshot and retain its ID for release.

`Context::push_mix(&mut self, path: &str) -> Result<u64, AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `&str` | required | Declared virtual asset path |

Returns `Result<u64, AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::pop_mix`

Release a snapshot using its configured fade-out.

`Context::pop_mix(&mut self, mix: u64) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `mix` | `u64` | required | Active snapshot ID |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::set_spatializer`

Select headphone rendering or panning.

`Context::set_spatializer(&mut self, spatializer: Spatializer) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `spatializer` | `Spatializer` | required | Hrtf or Panning |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::spatializer`

Read the spatializer mode.

`Context::spatializer(&mut self) -> Option<Spatializer>`

No explicit arguments.

Returns `Option<Spatializer>`. Unavailable reads return `None`.

### Rust `Context::set_acoustic_group`

Override geometry selection in the scene.

`Context::set_acoustic_group(&mut self, name: &str, mode: AcousticGroupMode) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `name` | `&str` | required | Declared group or parameter name |
| `mode` | `AcousticGroupMode` | required | auto, detail, proxy or off |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::play_clip_with_params`

Start an event with initial branch and curve values. Retain the voice ID.

`Context::play_clip_with_params(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback, event_params: &BTreeMap<String, f32>) -> Result<u64, AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `&str` | required | Declared virtual asset path |
| `params` | `&abi::RveAudioPlayExParams` | required | Source or event settings as specified above |
| `playback` | `&abi::RveAudioPlayback` | required | Streaming flag and fade, 0–60 s |
| `event_params` | `&BTreeMap<String, f32>` | required | Up to 64 finite parameter values |

Returns `Result<u64, AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::play_clip_playback`

Start a voice with explicit streaming and fade settings.

`Context::play_clip_playback(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback) -> Result<u64, AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `&str` | required | Declared virtual asset path |
| `params` | `&abi::RveAudioPlayExParams` | required | Source or event settings as specified above |
| `playback` | `&abi::RveAudioPlayback` | required | Streaming flag and fade, 0–60 s |

Returns `Result<u64, AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::play_clip_spatial`

Start an independent voice with extended positioning options.

`Context::play_clip_spatial(&mut self, path: &str, params: &abi::RveAudioPlayExParams) -> Result<u64, AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `path` | `&str` | required | Declared virtual asset path |
| `params` | `&abi::RveAudioPlayExParams` | required | Source or event settings as specified above |

Returns `Result<u64, AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

### Rust `Context::set_voice_position`

Move the voice to a fixed world position and stop following an object.

`Context::set_voice_position(&mut self, voice: u64, position: [f32; 3]) -> Result<(), AudioError>`

| Argument | Type | Default | Meaning and limits |
|---|---|---|---|
| `voice` | `u64` | required | Positive playback ID |
| `position` | `[f32; 3]` | required | Finite world point |

Returns `Result<(), AudioError>`. A missing callback returns `Unavailable`. Host refusal returns `Rejected`.

## Examples

Save one Lua example in `Assets/scripts/sound.lua`. Declare its path `/scripts/sound.lua` in `[[assets]]` and attach it with `[[objects.lite_scripts]]` and the same `path`. For Rust put the corresponding file in `HeavyScripts/src/lib.rs` and attach `[[objects.heavy_scripts]]` with the exported `name`. Use one implementation at a time.

### Ring once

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

### Restore the mix after an encounter

Attach to a trigger in the [impact scene](events.md#examples). Also declare `/audio/quiet.rvemix` from that page. The first player entry lowers music and plays the event at the origin. Exit releases the snapshot.

```lua
local Encounter = {}
function Encounter:on_trigger_enter(other)
  if other.id ~= "player" or self.mix then return end
  self.mix = rve.audio.push_mix("/audio/quiet.rvemix")
  local voice = rve.audio.play("/audio/impact.rvesound", {
    position={x=0,y=0,z=0}, params={impact=1.0}
  })
  rve.audio.set_param(voice, "impact", 0.8)
end
function Encounter:on_trigger_exit(other)
  if other.id == "player" and self.mix then
    rve.audio.pop_mix(self.mix)
    self.mix = nil
  end
end
return Encounter
```

```rust
use rve_sdk::{abi, Context, Object, Params, Script};
use std::collections::BTreeMap;

struct Encounter(Option<u64>);
impl Script for Encounter {
    fn on_trigger_enter(&mut self, ctx: &mut Context<'_>, other: Object) {
        if ctx.find("player") != Some(other) || self.0.is_some() { return }
        self.0 = ctx.push_mix("/audio/quiet.rvemix").ok();
        let options = abi::RveAudioPlayExParams {
            group: abi::RVE_AUDIO_GROUP_EFFECTS,
            volume: 1.0, has_position: true, spatial_blend: 1.0,
            min_distance: 1.0, max_distance: 30.0,
            ..Default::default()
        };
        let values = BTreeMap::from([(String::from("impact"), 1.0)]);
        if let Ok(id) = ctx.play_clip_with_params(
            "/audio/impact.rvesound", &options, &Default::default(), &values
        ) {
            let _ = ctx.set_param(id, "impact", 0.8);
        }
    }
    fn on_trigger_exit(&mut self, ctx: &mut Context<'_>, other: Object) {
        if ctx.find("player") == Some(other) {
            if let Some(id) = self.0.take() { let _ = ctx.pop_mix(id); }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Encounter(None)))
}
rve_sdk::export_scripts! { "Encounter" => create, }
```

### Configure a scene emitter

Use the impact source with automatic playback disabled. Add the named divider from [Acoustics](acoustics.md#examples). This example forces the detailed geometry and changes the mixer for the scene. The source's initial parameter and the live voice parameter are separate.

```lua
local Emitter = {}
function Emitter:on_start()
  local s = rve.find("impact")
  local a = s:get_audio_source()
  a.fade_in = 0.05
  a.params = {impact=1.0}
  s:set_audio_source(a)
  rve.audio.set_group_volume("effects", 0.75)
  rve.audio.set_group_effects("effects", {lowpass=6000})
  if rve.audio.get_spatializer() ~= "panning" then
    rve.audio.set_spatializer("panning")
  end
  rve.audio.set_acoustic_group("divider", "detail")
  s:play_sound()
  s:set_sound_volume(0.8)
  s:set_sound_param("impact", 0.7)
end
function Emitter:on_disable()
  rve.find("impact"):stop_sound(0.2)
  rve.audio.set_group_effects("effects")
  rve.audio.set_acoustic_group("divider", "auto")
end
return Emitter
```

```rust
use rve_sdk::{Context, Params, Script, abi, AudioGroup, Spatializer, AcousticGroupMode};
struct Emitter;
impl Script for Emitter {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let s = ctx.object();
        if let Some(mut state) = s.audio_source(ctx) {
            state.play_on_start = false;
            let _ = s.set_audio_source(ctx, &state);
        }
        if let Some(mut playback) = s.audio_playback(ctx) {
            playback.fade_in = 0.05;
            let _ = s.set_audio_playback(ctx, &playback);
        }
        let mut params = s.audio_source_params(ctx).unwrap_or_default();
        params.insert("impact".into(), 1.0);
        let _ = s.set_audio_source_params(ctx, &params);
        let _ = ctx.set_group_volume(AudioGroup::Effects, 0.75);
        let fx = abi::RveAudioGroupEffects { lowpass_hz: 6000.0, ..Default::default() };
        let _ = ctx.set_group_effects(AudioGroup::Effects, &fx);
        if ctx.spatializer() != Some(Spatializer::Panning) {
            let _ = ctx.set_spatializer(Spatializer::Panning);
        }
        let _ = ctx.set_acoustic_group("divider", AcousticGroupMode::Detail);
        let _ = s.play_sound(ctx);
        let _ = s.set_sound_volume(ctx, 0.8);
        let _ = s.set_sound_param(ctx, "impact", 0.7);
    }
    fn on_disable(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().stop_sound_fade(ctx, 0.2);
        let _ = ctx.set_group_effects(AudioGroup::Effects, &Default::default());
        let _ = ctx.set_acoustic_group("divider", AcousticGroupMode::Auto);
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Emitter))
}
rve_sdk::export_scripts! { "Emitter" => create, }
```

### Move a looping voice

Declare `/audio/wind.ogg` and attach to a moving object. Supply either `position` or `follow`. Supplying both is invalid. These scripts use explicit positions so updates can stop independently of the emitter.

```lua
local Wind = {}
function Wind:on_start()
  self.id = rve.audio.play("/audio/wind.ogg", {
    group="ambient", looping=true, position={x=0,y=0,z=0}
  })
end
function Wind:on_update()
  local p = self.object
  if p and self.id then rve.audio.set_voice_position(self.id, p:get_world_position()) end
end
function Wind:on_disable()
  if self.id then rve.audio.stop(self.id, 0.3) end
end
return Wind
```

```rust
use rve_sdk::{AudioGroup, ClipOptions, Context, Params, Script};
struct Wind(Option<u64>);
impl Script for Wind {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        self.0 = ctx.play_clip("/audio/wind.ogg", ClipOptions {
            group: AudioGroup::Ambient, looping: true,
            position: Some([0.0; 3]), volume: 1.0
        }).ok();
    }
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        if let (Some(id), Some(pos)) = (self.0, ctx.object().world_position(ctx)) {
            let _ = ctx.set_voice_position(id, pos);
        }
    }
    fn on_disable(&mut self, ctx: &mut Context<'_>) {
        if let Some(id) = self.0.take() { let _ = ctx.stop_voice_fade(id, 0.3); }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Wind(None))) }
rve_sdk::export_scripts! { "Wind" => create, }
```

### Switch a prefab's indoor ambience

In a prefab with an audio source and an acoustic group called `room`, attach this script to the source object and disable automatic playback. Declare the bell and wind assets used above. Entering the scene starts the loop and a bell. Disabling the script stops both voices and the source. Use the object form of group control to leave other prefab instances unchanged.

```lua
local Room = {}
function Room:on_start()
  local s = self.object
  s:set_acoustic_group("room", "detail")
  s:play_sound()
  local p = s:get_world_position()
  self.bell = rve.audio.play("/audio/bell.wav", {position=p})
  self.wind = rve.audio.play("/audio/wind.ogg", {
    position=p, looping=true, stream=true, fade_in=1.0
  })
end
function Room:on_disable()
  local s = self.object
  if s then
    s:stop_sound()
    s:set_acoustic_group("room", "auto")
  end
  if self.bell then rve.audio.stop(self.bell) end
  if self.wind then rve.audio.stop(self.wind) end
end
return Room
```

```rust
use rve_sdk::{abi, AcousticGroupMode, Context, Params, Script};
struct Room(Vec<u64>);
impl Script for Room {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let s = ctx.object();
        let _ = s.set_acoustic_group(ctx, "room", AcousticGroupMode::Detail);
        let _ = s.play_sound(ctx);
        let Some(position) = s.world_position(ctx) else { return };
        let mut opts = abi::RveAudioPlayExParams {
            group: abi::RVE_AUDIO_GROUP_EFFECTS, volume: 1.0,
            has_position: true, position, spatial_blend: 1.0,
            min_distance: 1.0, max_distance: 30.0,
            ..Default::default()
        };
        if let Ok(id) = ctx.play_clip_spatial("/audio/bell.wav", &opts) {
            self.0.push(id);
        }
        opts.looping = true;
        let stream = abi::RveAudioPlayback { stream: true, fade_in: 1.0 };
        if let Ok(id) = ctx.play_clip_playback("/audio/wind.ogg", &opts, &stream) {
            self.0.push(id);
        }
    }
    fn on_disable(&mut self, ctx: &mut Context<'_>) {
        let s = ctx.object();
        let _ = s.stop_sound(ctx);
        let _ = s.set_acoustic_group(ctx, "room", AcousticGroupMode::Auto);
        for id in self.0.drain(..) { let _ = ctx.stop_voice(id); }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> { Ok(Box::new(Room(Vec::new()))) }
rve_sdk::export_scripts! { "Room" => create, }
```

## Pitfalls

Keep voice IDs separate from snapshot IDs. A successful request can still be inaudible. Restore temporary mixer changes when their owner is disabled.

## See also

[Lua reference](../scripting/lua/README.md) · [Rust reference](../scripting/rust/README.md) · [Physics](../physics/README.md)
