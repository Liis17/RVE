# Audio

Control attached sources, independent voices, effects and mixes.

## Concepts

An attached source belongs to a scene object. A voice ID identifies one playback request, and a mix ID identifies a mixer override. Store each ID separately if another callback needs to stop it.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/audio.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

`object:get_audio_source() → table?`, `object:set_audio_source(fields) → boolean` inspect or patch `group`, `volume`, `looping`, `play_on_start`, `spatial_blend`, `min_distance`, `max_distance`, `rolloff` (inverse or linear), `pitch`, `force_mono`, `stream`, `fade_in`, `params`. `object:play_sound()`, `object:stop_sound(fade=0)`, `object:set_sound_volume(volume)`, `object:set_sound_param(name,value)` return success. A live object needs an audio source.

`rve.audio.play(path,options?) → voiceId` starts a clip or event. Options default to `group="effects"`, `volume=1`, `looping=false`, `stream=false`, `fade_in=0`, `force_mono=false`, `spatial_blend=1`, `min_distance=1`, `max_distance=30`. Supply `position` (vector) or `follow` (object) for spatial sound. `params` maps up to 64 names to finite numbers. Use `rve.audio.stop(voiceId,fade=0)`, `rve.audio.set_param(voiceId,name,value)`, `rve.audio.set_voice_position(voiceId,vector)` with the returned positive integer. Volumes are 0–4, fades 0–60 seconds. Invalid IDs, virtual paths or ranges raise errors.

`rve.audio.set_group_volume(group,volume)`, `rve.audio.set_group_effects(group,effects?)` control mixer groups. Playback groups are music, effects and ambient. Mixer volume also accepts master. Filters `lowpass`, `highpass` use 10–22000 Hz or 0 (default off). Optional `reverb` has 0–1 fields `room_size=0.5`, `damping=0.5`, `wet=0.3`. `rve.audio.push_mix(path) → mixId`, `rve.audio.pop_mix(mixId)` apply and remove a mix by positive integer ID.

`rve.audio.get_spatializer() → string`, `rve.audio.set_spatializer(mode)` use hrtf or panning. `rve.audio.set_acoustic_group(name,mode)`, `object:set_acoustic_group(name,mode)` select auto, detail, proxy or off globally or for an object.

For source patches, `pitch` is greater than zero and at most 4. Use a `spatial_blend` of 0 for non-spatial playback or 1 for full spatialization. Omitted source fields retain their current values.

| Playback field | Type | Default for play | Meaning and limits |
|---|---|---|---|
| group | string | effects | music, effects or ambient |
| volume | number | 1 | Gain from 0 to 4 |
| looping, stream, force_mono | boolean | false | Repeat, stream or downmix the clip |
| fade_in | number | 0 | Fade duration in seconds, 0–60 |
| position, follow | vector, object | Absent | Fixed origin or tracked scene object |
| spatial_blend | number | 1 | Spatial contribution, 0–1 |
| min_distance, max_distance | number | 1, 30 | For spatial playback require 0 < min_distance < max_distance |
| params | table | Empty | Up to 64 named finite event inputs |

## Precise emitters

`rve.audio.play64(path, {position = point})` takes an XYZ table in metres. `rve.audio.play(path, {position64 = point})` also accepts a precise point. Supply only one position field. `rve.audio.set_voice_position64(voice, point)` pins a spatial voice and cancels tracking. A fixed position and `follow` are mutually exclusive. Stream, fade, volume and attenuation retain their existing behavior.

## Reference

### object:get_audio_source

`self.object:get_audio_source()`

No parameters.

Returns a settings table or nil if absent. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  local a = self.object:get_audio_source()
  if a then rve.log(a.volume,a.pitch,a.rolloff,a.group,a.stream,a.fade_in) end
end
return S
```

### object:set_audio_source

`self.object:set_audio_source(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Partial update using the fields above |

Returns true after staging a source patch. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_audio_source({volume=0.7,pitch=1,play_on_start=false,force_mono=true,spatial_blend=1,min_distance=1,max_distance=30,rolloff="inverse"})
end
return S
```

### object:play_sound

`self.object:play_sound()`

No parameters.

Starts the attached source and returns true. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:play_sound()
end
return S
```

### object:stop_sound

`self.object:stop_sound(fade)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fade | number | 0 | 0–60 seconds |

Requests a stop and returns true. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:stop_sound(0.3)
end
return S
```

### object:set_sound_volume

`self.object:set_sound_volume(volume)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| volume | number | Required | 0–4 |

Returns true after requesting a gain change. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_sound_volume(0.5)
end
return S
```

### object:set_sound_param

`self.object:set_sound_param(name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured nonempty name |
| value | number | Required | Finite |

Returns true after staging an event input. Dead objects return false for writes. Missing sources or invalid settings can raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_sound_param("gain",0.5)
end
return S
```

### object:set_acoustic_group

`self.object:set_acoustic_group(name, mode)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured name |
| mode | string | Required | auto, detail, proxy, off |

Returns true after staging an object override. A dead object returns false. Invalid group names or modes raise errors.

```lua
local S = {}
function S:on_start()
  self.object:set_acoustic_group("hall","off")
end
return S
```

### rve.audio.play

`rve.audio.play(path, options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| path | string | Required | Clip or sound event path |
| options | table | Playback defaults above | Playback fields listed above |

Returns a positive voice ID. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  self.voice = rve.audio.play("/audio/hum.wav",{group="ambient",looping=true,position={x=1,y=2,z=3}})
end
return S
```

### rve.audio.stop

`rve.audio.stop(voiceId, fade)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| voiceId | integer | Required | Positive ID from play |
| fade | number | 0 | 0–60 seconds |

Stops a voice with an optional fade and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  local id = rve.audio.play("/audio/hum.wav")
  rve.timer.after(2,function() rve.audio.stop(id,0.2) end)
end
return S
```

### rve.audio.set_param

`rve.audio.set_param(voiceId, name, value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| voiceId | integer | Required | Positive ID from play |
| name | string | Required | Configured name |
| value | number | Required | Finite |

Queues a parameter change and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  local id = rve.audio.play("/audio/event.rvesound",{params={gain=0.7}})
  rve.audio.set_param(id,"gain",0.375)
end
return S
```

### rve.audio.set_voice_position

`rve.audio.set_voice_position(voiceId, position)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| voiceId | integer | Required | Positive ID from play |
| position | vector | Required | Finite x, y, z |

Moves a spatial voice and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  local id = rve.audio.play("/audio/hum.wav",{position={x=1,y=0,z=0}})
  rve.audio.set_voice_position(id,{x=2,y=0,z=0})
end
return S
```

### rve.audio.set_group_volume

`rve.audio.set_group_volume(group, volume)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| group | string | Required | master, music, ambient, effects |
| volume | number | Required | 0–4 |

Updates mixer gain and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  rve.audio.set_group_volume("music",0.4)
end
return S
```

### rve.audio.set_group_effects

`rve.audio.set_group_effects(group, effects)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| group | string | Required | master, music, ambient, effects |
| effects | table | Effects off | Filter and reverb fields above |

Replaces the group effects and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  rve.audio.set_group_effects("music",{lowpass=800,highpass=60,reverb={room_size=0.8,wet=0.4}})
end
return S
```

### rve.audio.push_mix

`rve.audio.push_mix(mix)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| mix | string | Required | .rvemix path |

Returns a positive mix ID. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  self.mix = rve.audio.push_mix("/audio/theme.rvemix")
end
return S
```

### rve.audio.pop_mix

`rve.audio.pop_mix(mixId)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| mixId | integer | Required | Positive ID from push_mix |

Removes a mixer override and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  local id = rve.audio.push_mix("/audio/theme.rvemix")
  rve.timer.after(2,function() rve.audio.pop_mix(id) end)
end
return S
```

### rve.audio.set_spatializer

`rve.audio.set_spatializer(spatializer)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| spatializer | string | Required | hrtf or panning |

Requests spatial processing mode and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  rve.audio.set_spatializer("panning")
end
return S
```

### rve.audio.set_acoustic_group

`rve.audio.set_acoustic_group(name, mode)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| name | string | Required | Configured name |
| mode | string | Required | auto, detail, proxy, off |

Requests a global acoustic override and returns nothing. Invalid paths, settings or identifiers raise errors.

```lua
local S = {}
function S:on_start()
  rve.audio.set_acoustic_group("lobby","proxy")
end
return S
```

### rve.audio.get_spatializer

`rve.audio.get_spatializer()`

No parameters.

Returns hrtf or panning. No source is required.

```lua
local S = {}
function S:on_start()
  rve.log(rve.audio.get_spatializer())
end
return S
```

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

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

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

## Pitfalls

Use a sound event with a gain parameter for the parameter examples. A queued request does not guarantee audible playback. The asset must exist and the appropriate mixer group must be audible.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
