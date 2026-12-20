# Audio zones

Use an audio zone for continuous ambience, scattered sound events or both. The active camera acts as listener.

## Reference

Add `[objects.audio_zone]` to a scene object. The object's transform places the local shape. The zone activates within `margin` metres of it (default 0, range 0–10000) and allows an extra 0.5 m on exit. A loop follows the nearest point of the zone.

| Key | Accepted values |
|---|---|
| `shape` | Tagged table with `kind = "box"` and three `half_extents` (default shape with 0.5 each), `kind = "sphere"` and `radius`, or `kind = "line"` and three-coordinate `start` and `end` |
| `loop` | Optional declared clip path |
| `rules` | Array of up to 32 scatter rules, empty by default |

Box extents and radius range from 0 to 10000. Line coordinates range from −10000 to 10000. Each rule requires a declared `.rvesound` path in `event`, average random occurrence rate `per_minute` (0–600), integer count per occurrence `burst` (0–64) and upward offset `height` (0–10000 metres). Zero rate or count disables that rule. Values must be finite. Invalid geometry, undeclared paths and invalid rules fail scene validation.

## Examples

The zone forces full spatial blend for event playback, loops the loop entry and plays scatter events as one-shots. It can start up to 512 zone voices per synchronization.

Append this block to an existing scene with a camera. Put a loop at `Assets/audio/wind.ogg`.

```toml
[[assets]]
path = "/audio/wind.ogg"
[[objects]]
id = "clearing"
[objects.audio_zone]
shape = { kind = "sphere", radius = 8.0 }
loop = "/audio/wind.ogg"
```

For a path lined with bells use the [bell event](events.md#examples) with `spatial_blend = 1.0` above its root. Append the following to a separate scene. The two rules give frequent single strikes and occasional pairs.

```toml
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

## See also

[Spatial audio](acoustics.md) · [Clips and sources](sources.md)
