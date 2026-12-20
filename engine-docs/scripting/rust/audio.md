# Audio playback and mixing

Attach an audio source for object playback. Store voice IDs to stop independent clips and mix IDs to pop temporary mixes. Volume is capped at 4 and fades at 60 seconds.

`ClipOptions::default()` selects `AudioGroup::Effects`, volume 1, no looping and no spatial position.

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

### Object::stop_sound

Stops this object's current `audio_source` voice.

```rust
pub fn stop_sound(&self, ctx: &mut Context<'_>) -> Result<(), AudioError>;
```

### Object::stop_sound_fade

Stops this object's current `audio_source` voice, fading out over `seconds` (`0..=MAX_AUDIO_FADE`; zero is the short click-free stop). Needs ABI v26.

```rust
pub fn stop_sound_fade(&self, ctx: &mut Context<'_>, seconds: f32) -> Result<(), AudioError>;
```

### Object::set_sound_volume

Sets the volume of this object's current voice and of its next starts.

```rust
pub fn set_sound_volume(&self, ctx: &mut Context<'_>, volume: f32) -> Result<(), AudioError>;
```

### Context::play_clip

Starts a clip by virtual path (`.wav` or `.ogg`, declared in the scene's `[[assets]]`) and returns its voice id, which can later be passed to `Context::stop_voice`.

```rust
pub fn play_clip(&mut self, path: &str, options: ClipOptions) -> Result<u64, AudioError>;
```

### Context::stop_voice

Stops one voice returned by `Context::play_clip`. Unknown ids are ignored by the host.

```rust
pub fn stop_voice(&mut self, voice: u64) -> Result<(), AudioError>;
```

### Context::stop_voice_fade

Stops one voice, fading out over `seconds` (`0..=MAX_AUDIO_FADE`). Needs ABI v26.

```rust
pub fn stop_voice_fade(&mut self, voice: u64, seconds: f32) -> Result<(), AudioError>;
```

### Context::set_group_effects

Sets one group's low-pass, high-pass and reverb; `Master` processes the whole mix and `RveAudioGroupEffects::default()` turns every effect off. Needs ABI v26.

```rust
pub fn set_group_effects(&mut self, group: AudioGroup, effects: &abi::RveAudioGroupEffects) -> Result<(), AudioError>;
```

### Context::set_group_volume

Sets one mixer group's volume; `Master` multiplies every group.

```rust
pub fn set_group_volume(&mut self, group: AudioGroup, volume: f32) -> Result<(), AudioError>;
```

### Context::set_param

Sets one live parameter of a `.rvesound` voice. Unknown names and out-of-range values are reported asynchronously by the audio core. Needs ABI v29.

```rust
pub fn set_param(&mut self, voice: u64, name: &str, value: f32) -> Result<(), AudioError>;
```

### Context::push_mix

Pushes a `.rvemix` and returns the id used by `Context::pop_mix`. Needs ABI v29.

```rust
pub fn push_mix(&mut self, path: &str) -> Result<u64, AudioError>;
```

### Context::pop_mix

Pops a script-visible mix id. Unknown nonzero ids are ignored by the host. Needs ABI v29.

```rust
pub fn pop_mix(&mut self, mix: u64) -> Result<(), AudioError>;
```

### Context::set_spatializer

Selects HRTF or speaker panning for spatial voices. Needs ABI v30.

```rust
pub fn set_spatializer(&mut self, spatializer: Spatializer) -> Result<(), AudioError>;
```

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

### Context::play_clip_with_params

Starts a clip with playback options and initial `.rvesound` parameter values. Needs ABI v29.

```rust
pub fn play_clip_with_params(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback, event_params: &BTreeMap<String, f32>) -> Result<u64, AudioError>;
```

### Object::audio_source

Reads the audio source settings; `None` without an audio source component.

```rust
pub fn audio_source(&self, ctx: &Context<'_>) -> Option<abi::RveAudioSourceState>;
```

### Object::set_audio_source

Replaces the audio source settings; the clip and `[[assets]]` stay as the scene defines.

```rust
pub fn set_audio_source(&self, ctx: &mut Context<'_>, settings: &abi::RveAudioSourceState) -> Result<(), ComponentError>;
```

### Object::audio_source_params

Reads the audio source's initial sound-event parameters; `None` without a source or on a host before ABI v29.

```rust
pub fn audio_source_params(&self, ctx: &Context<'_>) -> Option<BTreeMap<String, f32>>;
```

### Object::set_audio_source_params

Replaces the audio source's initial sound-event parameters. Needs ABI v29.

```rust
pub fn set_audio_source_params(&self, ctx: &mut Context<'_>, params: &BTreeMap<String, f32>) -> Result<(), AudioError>;
```

### Object::set_sound_param

Sets a live parameter on this source's current `.rvesound` voice. Unknown names and out-of-range values are reported asynchronously by the audio core. Needs ABI v29.

```rust
pub fn set_sound_param(&self, ctx: &mut Context<'_>, name: &str, value: f32) -> Result<(), AudioError>;
```

### Object::set_acoustic_group

Sets the mode of acoustic group `name` inside this object's top-level prefab instance. The host rejects objects outside a prefab instance. Needs ABI v30.

```rust
pub fn set_acoustic_group(&self, ctx: &mut Context<'_>, name: &str, mode: AcousticGroupMode) -> Result<(), AudioError>;
```

### Object::audio_playback

Reads the audio source's streaming and fade-in settings; `None` without an audio source or on a host before ABI v26.

```rust
pub fn audio_playback(&self, ctx: &Context<'_>) -> Option<abi::RveAudioPlayback>;
```

### Object::set_audio_playback

Replaces the audio source's streaming and fade-in settings; they apply to its next start.

```rust
pub fn set_audio_playback(&self, ctx: &mut Context<'_>, playback: &abi::RveAudioPlayback) -> Result<(), ComponentError>;
```

### Context::play_clip_playback

Starts a clip like `Context::play_clip_spatial` with streaming and fade-in options. Needs ABI v26.

```rust
pub fn play_clip_playback(&mut self, path: &str, params: &abi::RveAudioPlayExParams, playback: &abi::RveAudioPlayback) -> Result<u64, AudioError>;
```

### Context::play_clip_spatial

Starts a clip with spatial options: follow object, distances, blend and mono.

```rust
pub fn play_clip_spatial(&mut self, path: &str, params: &abi::RveAudioPlayExParams) -> Result<u64, AudioError>;
```

### Context::set_voice_position

Pins a voice's emitter at `position` and stops following its object.

```rust
pub fn set_voice_position(&mut self, voice: u64, position: [f32; 3]) -> Result<(), AudioError>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let _ = ctx.object().play_sound(ctx);
    }
}
```

```rust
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

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
