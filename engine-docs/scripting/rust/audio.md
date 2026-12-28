# Audio playback and mixing

Attach an audio source for object playback. Store voice IDs to stop independent clips and mix IDs to pop temporary mixes. Volume is capped at 4 and fades at 60 seconds.

`ClipOptions::default()` selects `AudioGroup::Effects`, volume 1, no looping and no spatial position.

## Concepts

An object identifies the sound source. Use its playback controls from a callback and distinguish the requested settings from what a listener hears.

## Precise emitters

`Context::play_clip64` accepts `ClipOptions64` with `position: Option<[f64; 3]>`. Use `abi::RveAudioPlayExParams64` with `play_clip_spatial64`, `play_clip_playback64` or `play_clip_with_params64` for spatial options, playback settings or event parameters. Set `has_position` to pass the XYZ point. `set_voice_position64(voice, [x, y, z])` pins a spatial voice and cancels tracking. A fixed position and `follow` are mutually exclusive. Stream, fade, volume and attenuation retain their existing behavior.

## Reference

### AudioError

```rust
pub enum AudioError {
    /// The host predates ABI v7 and provides no audio callbacks.
    Unavailable,
    /// The host refused the request; the reason is reported in the host's script events.
    Rejected,
    /// A volume or position is not finite, or a volume is outside `0.0..=MAX_AUDIO_VOLUME`.
    InvalidInput,
}
```

### AudioGroup

Mixer group for clips and group volume changes.

```rust
pub enum AudioGroup {
    Master,
    Music,
    Effects,
    Ambient,
}
```

### Spatializer

Spatial output mode for `Context::set_spatializer`. Needs ABI v30.

```rust
pub enum Spatializer {
    /// HRTF binaural output, intended for headphones.
    Hrtf,
    /// Speaker panning.
    Panning,
}
```

### AcousticGroupMode

Mode of an acoustic group for `Context::set_acoustic_group` and `Object::set_acoustic_group`. Needs ABI v30.

```rust
pub enum AcousticGroupMode {
    /// Detail while the listener is inside the group's bounds, otherwise proxy.
    Auto,
    Detail,
    Proxy,
    /// No shapes of the group are simulated.
    Off,
}
```

### ClipOptions

Options for `Context::play_clip`.

```rust
use rve_sdk::AudioGroup;

pub struct ClipOptions {
    pub group: AudioGroup,
    pub volume: f32,
    pub looping: bool,
    /// Makes the clip spatial around this point; `None` plays it without position.
    pub position: Option<[f32; 3]>,
}
```

### MAX_AUDIO_VOLUME


```rust
pub const MAX_AUDIO_VOLUME: f32 = 4.0;
```

### MAX_AUDIO_FADE


```rust
pub const MAX_AUDIO_FADE: f32 = 60.0;
```

### Object::play_sound

Starts this object's `audio_source` clip.

```rust
pub fn play_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::stop_sound

Stops this object's current `audio_source` voice.

```rust
pub fn stop_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |

### Object::stop_sound_fade

Stops this object's current `audio_source` voice, fading out over `seconds` (`0..=MAX_AUDIO_FADE`; zero is the short click-free stop). Needs ABI v26.

```rust
pub fn stop_sound_fade(&self, ctx: &mut Context<'_>, seconds: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `seconds` | `f32` | Required |

### Object::set_sound_volume

Sets the volume of this object's current voice and of its next starts.

```rust
pub fn set_sound_volume(&self, ctx: &mut Context<'_>, volume: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `volume` | `f32` | Required |

### Context::play_clip

Starts a clip by virtual path (`.wav` or `.ogg`, declared in the scene's `[[assets]]`) and returns its voice id, which can later be passed to `Context::stop_voice`.

```rust
pub fn play_clip(&mut self, path: &str, options: ClipOptions) -> Result<u64, AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |
| `options` | `ClipOptions` | Required |

### Context::stop_voice

Stops one voice returned by `Context::play_clip`. Unknown ids are ignored by the host.

```rust
pub fn stop_voice(&mut self, voice: u64) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `voice` | `u64` | Required |

### Context::stop_voice_fade

Stops one voice, fading out over `seconds` (`0..=MAX_AUDIO_FADE`). Needs ABI v26.

```rust
pub fn stop_voice_fade(&mut self, voice: u64, seconds: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `voice` | `u64` | Required |
| `seconds` | `f32` | Required |

### Context::set_group_effects

Sets one group's low-pass, high-pass and reverb; `Master` processes the whole mix and `RveAudioGroupEffects::default()` turns every effect off. Needs ABI v26.

```rust
pub fn set_group_effects(&mut self, group: AudioGroup, effects: &abi::RveAudioGroupEffects) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `group` | `AudioGroup` | Required |
| `effects` | `&abi::RveAudioGroupEffects` | Required |

### Context::set_group_volume

Sets one mixer group's volume; `Master` multiplies every group.

```rust
pub fn set_group_volume(&mut self, group: AudioGroup, volume: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `group` | `AudioGroup` | Required |
| `volume` | `f32` | Required |

### Context::set_param

Sets one live parameter of a `.rvesound` voice. Unknown names and out-of-range values are reported asynchronously by the audio core. Needs ABI v29.

```rust
pub fn set_param(&mut self, voice: u64, name: &str, value: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `voice` | `u64` | Required |
| `name` | `&str` | Required |
| `value` | `f32` | Required |

### Context::push_mix

Pushes a `.rvemix` and returns the id used by `Context::pop_mix`. Needs ABI v29.

```rust
pub fn push_mix(&mut self, path: &str) -> Result<u64, AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Context::pop_mix

Pops a script-visible mix id. Unknown nonzero ids are ignored by the host. Needs ABI v29.

```rust
pub fn pop_mix(&mut self, mix: u64) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `mix` | `u64` | Required |

### Context::set_spatializer

Selects HRTF or speaker panning for spatial voices. Needs ABI v30.

```rust
pub fn set_spatializer(&mut self, spatializer: Spatializer) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `spatializer` | `Spatializer` | Required |

### Context::spatializer

Spatializer visible to this call, including a change made earlier in it. Needs ABI v30.

```rust
pub fn spatializer(&mut self) -> Option<Spatializer>;
```

### Context::set_acoustic_group

Sets the mode of the scene acoustic group `name`. A group without shapes in the scene gets a one-time host warning; the mode still applies to shapes added later. Needs ABI v30.

```rust
pub fn set_acoustic_group(&mut self, name: &str, mode: AcousticGroupMode) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `&str` | Required |
| `mode` | `AcousticGroupMode` | Required |

### Context::play_clip_with_params

Starts a clip with playback options and initial `.rvesound` parameter values. Needs ABI v29.

```rust
pub fn play_clip_with_params(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback, event_params: &BTreeMap<String, f32>) -> Result<u64, AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |
| `params` | `&abi::RveAudioPlayExParams` | Required |
| `playback` | `&abi::RveAudioPlayback` | Required |
| `event_params` | `&BTreeMap<String` | Required |

### Object::audio_source

Reads the audio source settings; `None` without an audio source component.

```rust
pub fn audio_source(&self, ctx: &Context<'_>) -> Option<abi::RveAudioSourceState>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_audio_source

Replaces the audio source settings; the clip and `[[assets]]` stay as the scene defines.

```rust
pub fn set_audio_source(&self, ctx: &mut Context<'_>, settings: &abi::RveAudioSourceState) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `settings` | `&abi::RveAudioSourceState` | Required |

### Object::audio_source_params

Reads the audio source's initial sound-event parameters; `None` without a source or on a host before ABI v29.

```rust
pub fn audio_source_params(&self, ctx: &Context<'_>) -> Option<BTreeMap<String, f32>>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_audio_source_params

Replaces the audio source's initial sound-event parameters. Needs ABI v29.

```rust
pub fn set_audio_source_params(&self, ctx: &mut Context<'_>, params: &BTreeMap<String, f32>) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `params` | `&BTreeMap<String` | Required |

### Object::set_sound_param

Sets a live parameter on this source's current `.rvesound` voice. Unknown names and out-of-range values are reported asynchronously by the audio core. Needs ABI v29.

```rust
pub fn set_sound_param(&self, ctx: &mut Context<'_>, name: &str, value: f32) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `value` | `f32` | Required |

### Object::set_acoustic_group

Sets the mode of acoustic group `name` inside this object's top-level prefab instance. The host rejects objects outside a prefab instance. Needs ABI v30.

```rust
pub fn set_acoustic_group(&self, ctx: &mut Context<'_>, name: &str, mode: AcousticGroupMode) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `name` | `&str` | Required |
| `mode` | `AcousticGroupMode` | Required |

### Object::audio_playback

Reads the audio source's streaming and fade-in settings; `None` without an audio source or on a host before ABI v26.

```rust
pub fn audio_playback(&self, ctx: &Context<'_>) -> Option<abi::RveAudioPlayback>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&Context<'_>` | Current callback only |

### Object::set_audio_playback

Replaces the audio source's streaming and fade-in settings; they apply to its next start.

```rust
pub fn set_audio_playback(&self, ctx: &mut Context<'_>, playback: &abi::RveAudioPlayback) -> Result<(), ComponentError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `ctx` | `&mut Context<'_>` | Current callback only |
| `playback` | `&abi::RveAudioPlayback` | Required |

### Context::play_clip_playback

Starts a clip like `Context::play_clip_spatial` with streaming and fade-in options. Needs ABI v26.

```rust
pub fn play_clip_playback(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback) -> Result<u64, AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |
| `params` | `&abi::RveAudioPlayExParams` | Required |
| `playback` | `&abi::RveAudioPlayback` | Required |

### Context::play_clip_spatial

Starts a clip with spatial options: follow object, distances, blend and mono.

```rust
pub fn play_clip_spatial(&mut self, path: &str, params: &abi::RveAudioPlayExParams) -> Result<u64, AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |
| `params` | `&abi::RveAudioPlayExParams` | Required |

### Context::set_voice_position

Pins a voice's emitter at `position` and stops following its object.

```rust
pub fn set_voice_position(&mut self, voice: u64, position: [f32; 3]) -> Result<(), AudioError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `voice` | `u64` | Required |
| `position` | `[f32; 3]` | Required |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().play_sound(ctx);
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let obj = ctx.object();
        if let Err(e) = obj
            .set_sound_volume(ctx, 0.5)
            .and_then(|_| obj.play_sound(ctx))
        {
            ctx.log_warn(e.to_string());
        }
    }
}
```

On an object with a sound source, hold Space to play. Release it for a short fade or disable the attachment to stop immediately.

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let source = ctx.object();
        let result = if ctx.input().key_pressed(Key::Space) {
            source.play_sound(ctx)
        } else if ctx.input().key_released(Key::Space) {
            source.stop_sound_fade(ctx, 0.2)
        } else { return };
        if let Err(e) = result { ctx.log_warn(e.to_string()); }
    }
    fn on_disable(&mut self, ctx: &mut Context<'_>) {
        if let Err(e) = ctx.object().stop_sound(ctx) { ctx.log_warn(e.to_string()); }
    }
}
```

## Pitfalls

Check each result before chaining playback after a settings change. A dedicated server has no audio output, so playback cannot serve as a gameplay clock.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
