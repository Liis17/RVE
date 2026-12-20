# Audio

For a first sound, declare a WAV in a scene and enable playback on start. For a spatial sound, position its object and increase the spatial blend.

## Concepts

A source belongs to an object. Events choose clips, zones distribute them and the mixer combines them.

## Reference

- [Clips, sources and mixing](sources.md) covers supported files, streaming, virtual voices and mixer groups.
- [Sound events and mix snapshots](events.md) covers selection, layers, parameters, curves and temporary effects.
- [Spatial audio and acoustics](acoustics.md) covers project settings, Steam Audio, materials, probe volumes and release builds.
- [Audio zones](zones.md) covers ambient loops and scattered events.
- [Scripting audio](scripting.md) covers playback, control and complete Lua and Rust scripts.

## Examples

Save either scene as `Assets/scenes/sound.rvescene`. Supply `Assets/audio/bell.wav` for the first scene.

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

For a second scene supply `Assets/audio/wind.ogg` and listen as the camera approaches the source.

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

## Pitfalls

Use declared virtual paths. A missing clip prevents playback.

## See also

[Lua scripts](../scripting/lua/README.md) · [Rust scripts](../scripting/rust/README.md)
