# Audio zones

Use an audio zone for continuous ambience, scattered sound events or both. The active camera acts as listener.

## Concepts

A loop tracks the listener along a shape. Scatter rules instead schedule bursts at random locations. Use a line for a path and a box or sphere for an area.

## Reference

### Zone component

Add `[objects.audio_zone]` to a scene object. The object's transform places the local shape. The zone activates within `margin` metres of it (default 0, range 0–10000) and allows an extra 0.5 m on exit. A loop follows the nearest point of the zone.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `shape` | table | unit box | Local sampling region |
| `margin` | number | 0 | Activation distance in metres, 0–10000 |
| `loop` | path | absent | Declared looping sound |
| `rules` | table array | empty | Up to 32 independent schedules |

### Zone shape

Choose one shape in `[objects.audio_zone.shape]`.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `kind` | string | required | box, sphere or line |
| `half_extents` | number[3] | required for box | Half sizes in metres, each 0–10000 |
| `radius` | number | required for sphere | 0–10000 metres |
| `start` | number[3] | required for line | First endpoint, each coordinate within ±10000 |
| `end` | number[3] | required for line | Last endpoint, same bounds |

### Scatter rule

Repeat `[[objects.audio_zone.rules]]` for each event.

| Field | Type | Default | Limits and meaning |
|---|---|---|---|
| `event` | path | required | Declared .rvesound |
| `per_minute` | number | required | Mean occurrences per minute, 0–600 |
| `burst` | integer | required | Sounds per occurrence, 0–64 |
| `height` | number | required | Vertical offset, 0–10000 metres |

Zero rate or count disables that rule. Values must be finite. Invalid geometry, undeclared paths and invalid rules fail scene validation.

## Examples

The zone forces full spatial blend for event playback, loops the loop entry and plays scatter events as one-shots. It can start up to 512 zone voices per synchronization.

Save this as `Assets/scenes/clearing.rvescene`. Put a loop at `Assets/audio/wind.ogg`.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

[[assets]]
path = "/audio/wind.ogg"
[[objects]]
id = "clearing"
[objects.audio_zone]
shape = { kind = "sphere", radius = 8.0 }
loop = "/audio/wind.ogg"
```

For a path lined with bells use the [bell event](events.md#examples) with `spatial_blend = 1.0` above its root. Save the following as a separate scene. The two rules give frequent single strikes and occasional pairs.

```toml
[[objects]]
id = "camera"
[objects.camera]
active = true

[[assets]]
path = "/audio/bell.wav"
[[assets]]
path = "/audio/bell.rvesound"
[[objects]]
id = "path"
[objects.audio_zone]
shape = { kind = "line", start = [-10.0,0.0,0.0], end = [10.0,0.0,0.0] }
margin = 4.0
[[objects.audio_zone.rules]]
event = "/audio/bell.rvesound"
per_minute = 8.0
burst = 1
height = 1.5
[[objects.audio_zone.rules]]
event = "/audio/bell.rvesound"
per_minute = 1.0
burst = 2
height = 2.0
```

## Pitfalls

A listener just outside the activation margin can still hear an active zone because of the exit allowance. Set both a positive burst and a positive rate to enable scattering.

## See also

[Spatial audio](acoustics.md) · [Clips and sources](sources.md)
