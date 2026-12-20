# Audio

Control attached sources, independent voices, effects and mixes.

## Reference

`object:get_audio_source() → table?`, `object:set_audio_source(fields) → boolean` inspect or patch `group`, `volume`, `looping`, `play_on_start`, `spatial_blend`, `min_distance`, `max_distance`, `rolloff` (inverse or linear), `pitch`, `force_mono`, `stream`, `fade_in`, `params`. `object:play_sound()`, `object:stop_sound(fade=0)`, `object:set_sound_volume(volume)`, `object:set_sound_param(name,value)` return success. A live object needs an audio source.

`rve.audio.play(path,options?) → voiceId` starts a clip or event. Options default to `group="effects"`, `volume=1`, `looping=false`, `stream=false`, `fade_in=0`, `force_mono=false`, `spatial_blend=1`, `min_distance=1`, `max_distance=30`. Supply `position` (vector) or `follow` (object) for spatial sound. `params` maps up to 64 names to finite numbers. Use `rve.audio.stop(voiceId,fade=0)`, `rve.audio.set_param(voiceId,name,value)`, `rve.audio.set_voice_position(voiceId,vector)` with the returned positive integer. Volumes are 0–4, fades 0–60 seconds. Invalid IDs, virtual paths or ranges raise errors.

`rve.audio.set_group_volume(group,volume)`, `rve.audio.set_group_effects(group,effects?)` control mixer groups. Playback groups are music, effects and ambient. Mixer volume also accepts master. Filters `lowpass`, `highpass` use 10–22000 Hz or 0 (default off). Optional `reverb` has 0–1 fields `room_size=0.5`, `damping=0.5`, `wet=0.3`. `rve.audio.push_mix(path) → mixId`, `rve.audio.pop_mix(mixId)` apply and remove a mix by positive integer ID.

`rve.audio.get_spatializer() → string`, `rve.audio.set_spatializer(mode)` use hrtf or panning. `rve.audio.set_acoustic_group(name,mode)`, `object:set_acoustic_group(name,mode)` select auto, detail, proxy or off globally or for an object.

## Examples

Save as `Assets/scripts/audio1.lua` and attach [as a lite script](lifecycle.md). Attach to an audio source.

```lua
local S = {}
function S:on_start()
  self.object:play_sound()
end
return S
```

Save as `Assets/scripts/audio2.lua` and attach [as a lite script](lifecycle.md). Fade an attached source after two seconds.

```lua
local S = {}
function S:on_start()
  local o = self.object
  if o:get_audio_source() then
    o:set_sound_volume(0.6)
    o:play_sound()
    rve.timer.after(2,function() o:stop_sound(0.4) end)
  end
end
return S
```

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
